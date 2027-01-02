#!/usr/bin/env python3
"""Exercise the actual tray protocol on a private bus with a dry-run daemon."""
import json
import os
import shutil
from pathlib import Path
import subprocess
import sys
import tempfile
import time

if sys.argv[1:] != ["--private-bus"]:
    os.execvp("dbus-run-session", ["dbus-run-session", "--", sys.executable, __file__, "--private-bus"])

root = Path(__file__).resolve().parents[1]

def wait_for(check):
    for _ in range(100):
        try:
            if result := check():
                return result
        except (subprocess.CalledProcessError, StopIteration, FileNotFoundError):
            pass
        time.sleep(0.1)
    raise AssertionError("tray condition did not become true")

with tempfile.TemporaryDirectory(prefix="vigil-tray-") as directory:
    path = Path(directory)
    socket = path / "control.sock"
    config = path / "config.kdl"
    config.write_text('''general {
    command "noop" "true"
    locker "noop"
}
screen-off at="15m" { run "noop"; resume "noop"; }
suspend at="30m" { run "noop"; }
''')
    args = [str(root / "target/debug/vigild"), "--dry-run", "--socket", str(socket), "--config", str(config)]
    ctl = [str(root / "target/debug/vigilctl"), "--socket", str(socket)]
    tray_executable = path / "vigilctl"
    shutil.copy2(ctl[0], tray_executable)
    daemon = subprocess.Popen(args)
    tray = None
    def status():
        return json.loads(subprocess.check_output(ctl + ["status", "--json"], text=True))
    def names():
        return subprocess.check_output(["busctl", "--user", "--no-legend", "--no-pager", "list"], text=True)
    def bus(*args):
        out = subprocess.check_output(["busctl", "--user", "--json=short", "--", *args], text=True)
        return json.loads(out) if out.strip() else None
    try:
        tray = subprocess.Popen([str(tray_executable), *ctl[1:], "tray"])
        name = wait_for(lambda: next(line.split()[0] for line in names().splitlines() if line.startswith("org.kde.StatusNotifierItem-")))
        duplicate = subprocess.run(
            ctl + ["tray"], capture_output=True, text=True, timeout=5,
        )
        assert duplicate.returncode == 75 and "already running" in duplicate.stderr
        assert [line.split()[0] for line in names().splitlines()
                if line.startswith("org.kde.StatusNotifierItem-")] == [name]
        def title():
            return bus("get-property", name, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "Title")["data"]
        def check_tooltip(heading):
            def tooltip_title():
                return bus("get-property", name, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "ToolTip")["data"][2]

            wait_for(lambda: tooltip_title() == heading)

        def activate():
            bus("call", name, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "Activate", "ii", "0", "0")

        automatic = "Vigil — Automatic (dry-run)"
        paused = "Vigil — Paused manually (dry-run)"
        assert bus("get-property", name, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "ItemIsMenu")["data"] is False
        wait_for(lambda: title() == automatic)
        check_tooltip(automatic)
        menu_path = bus("get-property", name, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "Menu")["data"]
        layout = bus("call", name, menu_path, "com.canonical.dbusmenu", "GetLayout", "iias", "0", "-1", "0")["data"][1]
        assert not layout[2], "Vigil should export no context menu entries"
        right_click = subprocess.run(
            ["busctl", "--user", "call", name, "/StatusNotifierItem",
             "org.kde.StatusNotifierItem", "ContextMenu", "ii", "0", "0"],
            capture_output=True, check=False,
        )
        assert right_click.returncode != 0
        assert title() == automatic and status()["pause"] is None

        activate()
        wait_for(lambda: title() == paused)
        assert status()["pause"]["remaining_seconds"] is None
        check_tooltip(paused)

        activate()
        wait_for(lambda: title() == automatic)
        assert status()["pause"] is None
        check_tooltip(automatic)

        subprocess.check_call(ctl + ["pause", "1h"])
        timed = "Vigil — Paused manually (60 min remaining) (dry-run)"
        wait_for(lambda: title() == timed)
        check_tooltip(timed)

        activate()
        wait_for(lambda: title() == automatic)
        assert status()["pause"] is None
        daemon.terminate()
        daemon.wait(timeout=5)
        wait_for(lambda: "Unavailable" in title())
        check_tooltip("Vigil — Unavailable")
        daemon = subprocess.Popen(args)
        wait_for(lambda: "Unavailable" not in title())
        assert status()["pause"] is None
        assert tray.poll() is None
        # Simulate an atomic executable replacement without touching installed files.
        replacement = path / "vigilctl.new"
        shutil.copy2(ctl[0], replacement)
        os.replace(replacement, tray_executable)
        assert tray.wait(timeout=10) == 0
        tray = subprocess.Popen([str(tray_executable), *ctl[1:], "tray"])
        wait_for(lambda: any(
            line.startswith(f"org.kde.StatusNotifierItem-{tray.pid}-")
            for line in names().splitlines()
        ))
    finally:
        if tray is not None and tray.poll() is None:
            tray.terminate()
            tray.wait(timeout=5)
        if daemon.poll() is None:
            daemon.terminate()
            daemon.wait(timeout=5)
print("Tray integration passed: activation, hover status, no context menu, shared pause state, disconnect/reconnect, exclusive session ownership, executable replacement.")
