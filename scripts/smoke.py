#!/usr/bin/env python3
"""Exercise a separate dry-run instance against the current desktop session."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

root = Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory(prefix="vigil-smoke-", dir=os.environ["XDG_RUNTIME_DIR"]) as directory:
    socket = Path(directory) / "control.sock"
    example = (root / "config.example.kdl").read_text()
    # Resolve config paths in child processes without mutating the desktop environment.
    home = Path(directory) / "home"
    custom = Path(directory) / "custom-config"
    for config_home in (None, "", str(custom)):
        env = dict(os.environ, HOME=str(home))
        env.pop("XDG_CONFIG_HOME", None)
        if config_home is not None:
            env["XDG_CONFIG_HOME"] = config_home
        expected = (Path(config_home) if config_home else home / ".config") / "vigil/config.kdl"
        expected.parent.mkdir(parents=True, exist_ok=True)
        expected.write_text(example)
        result = subprocess.check_output([str(root / "target/debug/vigild"), "--check-config"], env=env, text=True)
        assert str(expected) in result

    vigild = str(root / "target/debug/vigild")
    fresh_config_home = Path(directory) / "fresh-config"
    env = dict(os.environ, XDG_CONFIG_HOME=str(fresh_config_home))
    config = fresh_config_home / "vigil/config.kdl"
    result = subprocess.run([vigild, "--check-config"], env=env, capture_output=True, text=True)
    assert result.returncode != 0 and str(config) in result.stderr
    result = subprocess.run([vigild, "--dry-run", "--socket", str(socket)], env=env, capture_output=True, timeout=5)
    assert result.returncode != 0 and not socket.exists()
    assert subprocess.run([vigild, "--check-config", "--config", str(config)], env=env, capture_output=True).returncode != 0
    config.parent.mkdir(parents=True)
    config.symlink_to(config.parent / "missing.kdl")
    assert subprocess.run([vigild, "--check-config"], env=env, capture_output=True).returncode != 0
    config.unlink()
    for line, message in (
        ('    locker "waytumbler-lock"\n', "locker"),
        ('    run "sleep"\n', "suspend"),
    ):
        assert line in example
        config.write_text(example.replace(line, "", 1))
        result = subprocess.run([vigild, "--check-config"], env=env, capture_output=True, text=True)
        assert result.returncode != 0 and message in result.stderr
    config.write_text(example.replace('screen-off at="15m"', 'screen-off at="15m" { run "sleep"; }'))
    result = subprocess.run([vigild, "--check-config"], env=env, capture_output=True, text=True)
    assert result.returncode != 0 and "must set both" in result.stderr
    config.write_text(example)
    daemon = subprocess.Popen([vigild, "--dry-run", "--socket", str(socket)], env=env)
    ctl = [str(root / "target/debug/vigilctl"), "--socket", str(socket)]
    def call(*args):
        return subprocess.check_output(ctl + list(args), text=True)
    def status():
        return json.loads(call("status", "--json"))
    try:
        for _ in range(100):
            if socket.exists():
                break
            if daemon.poll() is not None:
                raise RuntimeError("dry-run daemon exited")
            time.sleep(0.05)
        assert status()["dry_run"]
        assert "Suspend:" in call("explain", "suspend")
        call("pause", "1h")
        call("pause", "2s")
        assert 0 < status()["pause"]["remaining_seconds"] <= 2
        time.sleep(3)
        assert status()["pause"] is None
        call("toggle")
        assert status()["pause"]["remaining_seconds"] is None
        call("toggle")
        assert status()["pause"] is None
        # Every concurrent toggle is serialized by the daemon.
        toggles = [subprocess.Popen(ctl + ["toggle"], stdout=subprocess.DEVNULL) for _ in range(10)]
        assert all(p.wait(timeout=10) == 0 for p in toggles)
        assert status()["pause"] is None
        clients = [subprocess.Popen(ctl + ["pause", "1h"], stdout=subprocess.DEVNULL) for _ in range(10)]
        assert all(p.wait(timeout=10) == 0 for p in clients)
        assert 3500 < status()["pause"]["remaining_seconds"] <= 3600
        config.write_text(example.replace('lock at="20m"', 'lock at="off"', 1))
        call("reload")
        current = status()
        assert current["pause"] is not None
        assert not next(t for t in current["timers"] if t["action"] == "lock")["enabled"]
        config.write_text("typo #true\n")
        assert subprocess.run(ctl + ["reload"], capture_output=True).returncode != 0
        assert not next(t for t in status()["timers"] if t["action"] == "lock")["enabled"]
        config.unlink()
        assert subprocess.run(ctl + ["reload"], capture_output=True).returncode != 0
        assert not next(t for t in status()["timers"] if t["action"] == "lock")["enabled"]
        assert status()["pause"] is not None
        config.write_text(example)
        call("reload")
        assert next(t for t in status()["timers"] if t["action"] == "lock")["enabled"]
        assert status()["pause"] is not None
        call("automatic")
        assert status()["pause"] is None
        for command in ("lock", "suspend"):
            call(command)
            assert status()["last_action"] == f"dry-run: would Action({command.title()})"
        help_text = subprocess.check_output([ctl[0], "--help"], text=True)
        assert {"tray", "pause [DURATION]", "See man vigilctl for details."} <= set(help_text.splitlines())
        assert "keep-awake" not in help_text
        assert "waybar" not in help_text
        for args in [("waybar",), ("waybar", "--watch"), ("keep-awake",)]:
            result = subprocess.run(ctl + list(args), capture_output=True, text=True, timeout=5)
            assert result.returncode != 0 and "unsupported command" in result.stderr
        for args in [("unknown",), ("explain",), ("explain", "invalid"), ("release",), ("pause", "--reason"), ("pause", "--reason", "bad\nlabel"), ("pause", "0"), ("pause", "1h", "--scope", "bad")]:
            assert subprocess.run(ctl + list(args), capture_output=True).returncode != 0
        duplicate = subprocess.run(daemon.args, env=env, capture_output=True, text=True, timeout=5)
        assert duplicate.returncode != 0 and "already owns" in duplicate.stderr
    finally:
        daemon.terminate()
        daemon.wait(timeout=10)
    assert not socket.exists(), "socket must be cleaned on shutdown"
print("Dry-run integration passed: control, pause replacement/expiry, actions, errors, exclusive socket and shutdown.")
