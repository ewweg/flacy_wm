#!/usr/bin/env python3
"""Exercise real Wayland/X11 clients on a virtual GPU output. Run in nix develop."""
import json
import os
from pathlib import Path
import socket
import shlex
import subprocess
import tempfile
import time

from PIL import Image, ImageChops

ROOT = Path(__file__).resolve().parents[1]
BINARY = Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy"))
NAME = f"smoke-{os.getpid()}"
SOCKET = Path(os.environ["XDG_RUNTIME_DIR"]) / f"flacy-{NAME}.sock"


def command(*args):
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(10)
        connection.connect(str(SOCKET))
        connection.sendall(json.dumps([str(a) for a in args]).encode() + b"\n")
        response = json.loads(connection.makefile("rb").readline())
    if not response["ok"]:
        raise RuntimeError(response["error"])
    return response["result"]


def wait(predicate, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.05)
    raise AssertionError("Timed out waiting for compositor state")


with tempfile.TemporaryDirectory(prefix="flacy-smoke-") as temporary:
    temporary = Path(temporary)
    log = (temporary / "compositor.log").open("w+")
    config = temporary / "config.toml"
    config.write_text("startup = []\n")
    process = subprocess.Popen([str(BINARY), "--config", str(config), "--name", NAME, "run", "--backend", "headless",
                                "--isolated", "--command", "foot --app-id=flacy-smoke-one sh"],
                               stdout=log, stderr=log)
    try:
        wait(SOCKET.exists)
        wait(lambda: len(command("windows")) == 1)
        first = command("windows")[0]["id"]
        marker = temporary / "input-received"
        command("input", "text", f"printf ok > {marker}")
        command("input", "key", "Return", "down")
        command("input", "key", "Return", "up")
        wait(marker.exists)
        assert marker.read_text() == "ok"
        long_marker = temporary / "long-input"
        payload = "abc123" * 65 + "Приветмир" * 5
        command("input", "text", f"printf %s {shlex.quote(payload)} > {long_marker}")
        command("input", "key", "Return", "down")
        command("input", "key", "Return", "up")
        wait(long_marker.exists)
        assert long_marker.read_text() == payload
        print("Independent keyboard input, long text and Unicode passed", flush=True)

        command("spawn", "foot", "--app-id=flacy-smoke-two", "sh")
        wait(lambda: len(command("windows")) == 2)
        second = next(w["id"] for w in command("windows") if w["id"] != first)
        command("focus", second)
        command("attach", "left", first)
        nodes = command("scene")["windows"]
        assert nodes[str(second)]["x"] == nodes[str(first)]["x"] + nodes[str(first)]["width"] + 8
        command("move", 150, -30)
        after = command("scene")["windows"]
        assert after[str(first)]["x"] == nodes[str(first)]["x"] + 150
        config.write_text("startup = []\n[desktop]\ngap = 20.0\n")
        command("reload")
        resized = command("scene")["windows"]
        assert resized[str(second)]["x"] == resized[str(first)]["x"] + resized[str(first)]["width"] + 20
        config.write_text("startup = []\n[desktop]\nmin_zoom = -1.0\n")
        try:
            command("reload")
            raise AssertionError("Invalid configuration was accepted")
        except RuntimeError:
            pass
        assert command("scene")["windows"] == resized
        config.write_text("startup = []\n")
        command("reload")
        command("ribbon", "prev")
        assert command("status")["focused"] == first
        command("zoom", "0.5")
        command("input", "move", 0, 0)
        assert command("status")["camera"]["zoom"] == 1.0
        command("input", "move", 200, 200)
        command("zoom", "0.5")
        command("input", "relative", 12, -5)
        command("bookmark", "save", "work")
        command("pan", 400, 200)
        command("bookmark", "go", "work")
        camera = command("status")["camera"]
        for name in ("NaN", "inf", "1e308"):
            try:
                command("bookmark", "go", name)
            except RuntimeError:
                pass
            # An invalid numeric bookmark must never poison camera coordinates.
            assert all(isinstance(v, (int, float)) and abs(v) < float("inf")
                       for v in command("status")["camera"].values())
        command("bookmark", "go", "work")
        assert command("status")["camera"] == camera
        print("Groups, camera, ribbon, hot corner and atomic config reload passed", flush=True)

        environment = dict(os.environ, WAYLAND_DISPLAY=command("status")["wayland_display"])
        def capture(name):
            path = temporary / f"{name}.png"
            subprocess.run(["grim", str(path)], env=environment, check=True, timeout=10)
            return Image.open(path).convert("RGB")

        command("theme", "minimal")
        time.sleep(0.4)
        plain = capture("minimal")
        assert plain.size == (1280,720)
        for theme in ("glass", "neon"):
            command("theme", theme)
            time.sleep(0.5)
            styled = capture(theme)
            assert command("status")["shader_error"] is None
            assert ImageChops.difference(plain, styled).getbbox() is not None
        command("theme", "glass")
        for zoom in (0.05, 0.5, 2, 8):
            command("zoom", zoom)
            command("center")
            time.sleep(0.1)
            capture(f"glass-zoom-{zoom}")
            assert command("status")["shader_error"] is None
        command("zoom", 1)
        print("SHM capture, all shader presets and glass zoom 0.05–8 passed", flush=True)

        command("focus", first)
        command("fullscreen")
        time.sleep(0.4)
        capture("fullscreen")
        command("fullscreen")
        command("detach")
        assert len(next(w for w in command("windows") if w["id"] == first)["group"]) == 1
        command("spawn", "xterm", "-fa", "monospace", "-title", "Flacy-X11-smoke", "-e", "sh")
        wait(lambda: any(w["title"] == "Flacy-X11-smoke" for w in command("windows")))
        print("Fullscreen and XWayland client passed", flush=True)

        for window in command("windows"):
            command("focus", window["id"])
            command("close")
        wait(lambda: not command("windows"))
        command("theme", "minimal")
        time.sleep(0.4)
        from capture_protocol import exercise as capture_protocol
        capture_protocol(environment["WAYLAND_DISPLAY"], command)
        command("theme", "minimal")
        from input_protocol import exercise as input_protocol
        input_protocol(environment["WAYLAND_DISPLAY"], command)
        wait(lambda: not command("windows"))
        from fullscreen_protocol import exercise as fullscreen_protocol
        fullscreen_protocol(environment["WAYLAND_DISPLAY"], command)
        wait(lambda: not command("windows"))
        from fullscreen_protocol import exercise_x11
        exercise_x11(environment["WAYLAND_DISPLAY"], command)

        wait(lambda: not command("windows"))
        from xdg_lifecycle_protocol import exercise as xdg_lifecycle_protocol
        xdg_lifecycle_protocol(environment["WAYLAND_DISPLAY"], command)

        from constraints_protocol import exercise as constraints_protocol
        from popup_protocol import exercise as popup_protocol
        from layer_protocol import exercise as layer_protocol
        from layer_lifecycle_protocol import exercise as layer_lifecycle_protocol
        from state_protocol import exercise as state_protocol
        from viewporter_protocol import exercise as viewporter_protocol
        for protocol in (constraints_protocol, popup_protocol, layer_protocol,
                         layer_lifecycle_protocol, state_protocol, viewporter_protocol):
            wait(lambda: not command("windows"))
            command("input", "release")
            command("zoom", 1)
            camera = command("status")["camera"]
            command("pan", -camera["x"], -camera["y"])
            protocol(environment["WAYLAND_DISPLAY"], command)

        wait(lambda: not command("windows"))
        command("input", "release")
        command("quit")
        assert process.wait(timeout=10) == 0
        print("Smoke test passed", flush=True)
    except BaseException:
        log.flush()
        log.seek(0)
        print(log.read())
        raise
    finally:
        if process.poll() is None:
            try:
                command("quit")
                process.wait(timeout=5)
            except Exception:
                process.kill()
                process.wait(timeout=5)
