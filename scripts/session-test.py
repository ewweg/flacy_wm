#!/usr/bin/env python3
"""Check native-session readiness without contacting systemd or D-Bus."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
READY = ROOT / "scripts/flacy-session-ready"
BASH = shutil.which("bash")


def exercise(directory):
    mock_bin = directory / "bin"
    mock_bin.mkdir()
    log = directory / "calls.jsonl"
    activation = directory / "activation.json"
    marker = directory / "active"
    mock_source = f"""#!{sys.executable}
import json
import os
from pathlib import Path
import sys

program = Path(sys.argv[0]).name
with open(os.environ["MOCK_LOG"], "a") as output:
    output.write(json.dumps([program, sys.argv[1:]]) + "\\n")
if program == os.environ.get("MOCK_FAIL_COMMAND"):
    sys.exit(23)
if program == "dbus-update-activation-environment":
    path = Path(os.environ["MOCK_ACTIVATION"])
    activation = json.loads(path.read_text())
    for name in sys.argv[1:]:
        if not name.startswith("-"):
            activation[name] = os.environ.get(name, "")
    path.write_text(json.dumps(activation))
elif sys.argv[1:] == ["--user", "start", "flacy-session.target"]:
    if os.environ.get("MOCK_REMOVE_MARKER") == "1":
        Path(os.environ["FLACY_SESSION_MARKER"]).unlink()
"""
    for program in ("systemctl", "dbus-update-activation-environment"):
        mock = mock_bin / program
        mock.write_text(mock_source)
        mock.chmod(0o755)

    def run(*, display=None, managed=True, marker_exists=True, failure=None,
            remove_marker=False):
        log.write_text("")
        activation.write_text(json.dumps({"DISPLAY": ":old-session"}))
        marker.unlink(missing_ok=True)
        if marker_exists:
            marker.touch()
        environment = dict(os.environ, PATH=str(mock_bin) + os.pathsep + os.environ["PATH"],
                           MOCK_LOG=str(log), MOCK_ACTIVATION=str(activation),
                           FLACY_SESSION_MARKER=str(marker),
                           FLACY_SESSION_MANAGED="1" if managed else "0",
                           WAYLAND_DISPLAY="wayland-flacy-test",
                           XDG_CURRENT_DESKTOP="flacy", XDG_SESSION_DESKTOP="flacy",
                           XDG_SESSION_TYPE="wayland")
        for name in ("DISPLAY", "MOCK_FAIL_COMMAND", "MOCK_REMOVE_MARKER"):
            environment.pop(name, None)
        if display is not None:
            environment["DISPLAY"] = display
        if failure:
            environment["MOCK_FAIL_COMMAND"] = failure
        if remove_marker:
            environment["MOCK_REMOVE_MARKER"] = "1"
        completed = subprocess.run([BASH, str(READY)], env=environment,
                                   capture_output=True, text=True, timeout=10)
        calls = [json.loads(line) for line in log.read_text().splitlines()]
        return completed, calls, json.loads(activation.read_text())

    for display in (None, "", ":42"):
        result, calls, activated = run(display=display)
        assert result.returncode == 0, result.stderr
        assert activated["DISPLAY"] == (display or ""), activated
        assert activated["WAYLAND_DISPLAY"] == "wayland-flacy-test"
        assert calls == [
            ["dbus-update-activation-environment", ["--systemd", "WAYLAND_DISPLAY", "DISPLAY",
                                                   "XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP",
                                                   "XDG_SESSION_TYPE"]],
            ["systemctl", ["--user", "start", "flacy-session.target"]],
        ], calls
    print("Activation DISPLAY is cleared or replaced before session start", flush=True)

    for options in ({"managed": False}, {"marker_exists": False}):
        result, calls, activated = run(**options)
        assert result.returncode == 0, result.stderr
        assert not calls, calls
        assert activated["DISPLAY"] == ":old-session"

    result, calls, _ = run(failure="dbus-update-activation-environment")
    assert result.returncode == 23, result.stderr
    assert [call[0] for call in calls] == ["dbus-update-activation-environment"], calls
    result, calls, _ = run(failure="systemctl")
    assert result.returncode == 23, result.stderr
    assert len(calls) == 2, calls
    print("Inactive helpers do nothing; activation and start failures propagate", flush=True)

    result, calls, _ = run(remove_marker=True)
    assert result.returncode == 0, result.stderr
    assert calls[-2:] == [
        ["systemctl", ["--user", "start", "flacy-session.target"]],
        ["systemctl", ["--user", "stop", "flacy-session.target"]],
    ], calls
    print("Exit during readiness stops the session target", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="flacy-session-test-") as temporary:
        exercise(Path(temporary))
    print("Session readiness test passed", flush=True)
