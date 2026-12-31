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
    args = [str(root / "target/debug/vigild"), "--dry-run", "--socket", str(socket), "--config", str(root / "config.example.kdl")]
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
        def title():
            return bus("get-property", name, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "Title")["data"]
        def layout():
            return bus("call", name, "/MenuBar", "com.canonical.dbusmenu", "GetLayout", "iias", "0", "-1", "0")["data"][1]
        def check_menu(heading):
            def status_rows():
                rows = [child["data"] for child in layout()[2]]
                return rows if rows and rows[0][1]["label"]["data"] == heading else None

            rows = wait_for(status_rows)
            for _, properties, children in rows:
                assert properties["enabled"]["data"] is False
                assert "toggle-type" not in properties
                assert not children, "menu must stay flat"

        def activate():
            bus("call", name, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "Activate", "ii", "0", "0")

        automatic = "Vigil — Automatic (dry-run)"
        disabled = "Vigil — Disabled — Keep awake (dry-run)"
        assert bus("get-property", name, "/StatusNotifierItem", "org.kde.StatusNotifierItem", "ItemIsMenu")["data"] is False
        wait_for(lambda: title() == automatic)
        check_menu(automatic)

        activate()
        wait_for(lambda: title() == disabled)
        assert status()["caffeine"]["remaining_seconds"] is None
        check_menu(disabled)

        activate()
        wait_for(lambda: title() == automatic)
        assert status()["caffeine"] is None
        check_menu(automatic)

        subprocess.check_call(ctl + ["keep-awake", "1h"])
        timed = "Vigil — Disabled — Keep awake (60 min remaining) (dry-run)"
        wait_for(lambda: title() == timed)
        check_menu(timed)

        activate()
        wait_for(lambda: title() == automatic)
        assert status()["caffeine"] is None
        daemon.terminate()
        daemon.wait(timeout=5)
        wait_for(lambda: "Unavailable" in title())
        check_menu("Vigil — Unavailable")
        daemon = subprocess.Popen(args)
        wait_for(lambda: "Unavailable" not in title())
        assert status()["caffeine"] is None
        assert tray.poll() is None
        # Simulate an atomic executable replacement without touching installed files.
        replacement = path / "vigilctl.new"
        shutil.copy2(ctl[0], replacement)
        os.replace(replacement, tray_executable)
        assert tray.wait(timeout=10) == 0
    finally:
        if tray is not None and tray.poll() is None:
            tray.terminate()
            tray.wait(timeout=5)
        if daemon.poll() is None:
            daemon.terminate()
            daemon.wait(timeout=5)
print("Tray integration passed: activation, read-only menu, shared caffeine state, disconnect/reconnect, executable replacement.")
