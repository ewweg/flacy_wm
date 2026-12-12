#!/usr/bin/env python3
"""Check built-in masks on real cropped/rotated SHM surfaces and wide borders.

Can be imported by other protocol tests or run in nix develop after cargo build.
The standalone runner creates a private virtual output and no physical devices.
"""
import contextlib
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

from PIL import Image

from capture_protocol import Wire, integers, string, words


def exercise(display, command):
    wire = Wire(display)
    descriptors = []
    buffers = []
    try:
        assert not command("windows"), "Viewport regression requires an empty compositor"
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        viewporter = wire.bind("wp_viewporter", 1)
        output = wire.bind("wl_output", 3)
        capture_manager = wire.bind("zwlr_screencopy_manager_v1", 3)
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        command("input", "move", 900, 500)
        command("zoom", 1)
        camera = command("status")["camera"]
        command("pan", -camera["x"], -camera["y"])

        def capture():
            frame = wire.new()
            wire.request(capture_manager, 0, words(frame, 0, output))
            wire.until(lambda: wire.has(frame, 6) or wire.has(frame, 3))
            assert not wire.has(frame, 3), "screencopy rejected"
            fmt, width, height, stride = next(integers(p) for op, p in wire.events[frame] if op == 0)
            buffer, descriptor = wire.shm_buffer(shm, width, height, stride, fmt)
            descriptors.append(descriptor)
            buffers.append(buffer)
            wire.request(frame, 0, words(buffer))
            wire.until(lambda: wire.has(frame, 2) or wire.has(frame, 3))
            assert wire.has(frame, 2), "screencopy failed"
            image = Image.frombytes("RGB", (width, height), os.pread(descriptor, stride * height, 0),
                                    "raw", "BGRX", stride)
            if any(integers(p)[0] & 1 for op, p in wire.events[frame] if op == 1):
                image = image.transpose(Image.Transpose.FLIP_TOP_BOTTOM)
            wire.request(frame, 1)
            return image

        def window(kind):
            width, height = (512, 256) if kind == "crop" else (128, 256) if kind == "rotate" else (256, 128)
            buffer, descriptor = wire.shm_buffer(shm, width, height, width * 4, 0)
            descriptors.append(descriptor)
            buffers.append(buffer)
            # Distinct rows prove that UV sampling survives the mask correction.
            pixels = bytearray()
            for y in range(height):
                color = bytes((0x20, 0x30, 0xd0, 0xff)) if y < height // 2 else bytes((0x30, 0xd0, 0x20, 0xff))
                pixels.extend(color * width)
            os.pwrite(descriptor, pixels, 0)
            configured = False

            def configure(opcode, payload):
                nonlocal configured
                if opcode == 0:
                    wire.request(xdg, 4, payload)
                    if not configured:
                        wire.request(surface, 1, words(buffer, 0, 0))
                        wire.request(surface, 2, words(0, 0, 256, 128))
                        wire.request(surface, 6)
                        configured = True

            surface = wire.new()
            wire.request(compositor, 0, words(surface))
            viewport = wire.new()
            wire.request(viewporter, 1, words(viewport, surface))
            if kind == "crop":
                wire.request(viewport, 1, words(128 * 256, 64 * 256, 256 * 256, 128 * 256))
                wire.request(viewport, 2, words(256, 128))
            if kind == "rotate":
                wire.request(surface, 7, words(1))  # wl_output.transform.90
            xdg = wire.new()
            wire.handlers[xdg] = configure
            wire.request(shell, 2, words(xdg, surface))
            top = wire.new()
            wire.request(xdg, 1, words(top))
            wire.request(top, 3, string("flacy-viewport-regression"))
            wire.request(surface, 6)
            wire.until(lambda: configured and any(
                item["app_id"] == "flacy-viewport-regression" for item in command("windows")))
            node = next(item for item in command("windows") if item["app_id"] == "flacy-viewport-regression")
            command("focus", node["id"])
            geometry = command("scene")["windows"][str(node["id"])]
            command("move", 100 - geometry["x"], 100 - geometry["y"])
            camera = command("status")["camera"]
            command("pan", -camera["x"], -camera["y"])
            wire.until(lambda: command("scene")["windows"][str(node["id"])]["width"] == 256)
            return surface, xdg, top, viewport

        with tempfile.TemporaryDirectory(prefix="flacy-viewport-themes-") as temporary:
            theme = Path(temporary) / "theme.toml"

            def visual(radius, shader=None, border=0):
                theme.write_text(
                    "background = [0.02, 0.03, 0.04, 1.0]\n"
                    "border = [0.9, 0.1, 0.8, 1.0]\n"
                    f"border_width = {border}\nopacity = 1.0\nradius = {radius}.0\nanimated = false\n"
                    + (f'shader = "{shader}"\n' if shader else ""))
                command("theme", str(theme))

            for shader in (None, "builtin:neon"):
                for kind in ("normal", "crop", "rotate"):
                    visual(0)
                    surface, xdg, top, viewport = window(kind)
                    reference = capture()
                    visual(24, shader)
                    image = capture()
                    assert command("status")["shader_error"] is None
                    background = image.getpixel((10, 10))
                    for x, y in ((101, 101), (354, 101), (101, 226), (354, 226)):
                        assert image.getpixel((x, y)) == background, (
                            "Rounded mask followed buffer UVs instead of the surface", shader, kind,
                            (x, y), image.getpixel((x, y)), background)
                        assert reference.getpixel((x, y)) != background, (kind, "missing test surface")
                    for x, y in ((132, 132), (320, 132), (132, 196), (320, 196)):
                        actual, expected = image.getpixel((x, y)), reference.getpixel((x, y))
                        assert max(abs(a - b) for a, b in zip(actual, expected)) < 16, (
                            "Mask changed client texture sampling", shader, kind, actual, expected)
                    wire.request(viewport, 0)
                    wire.request(top, 0)
                    wire.request(xdg, 0)
                    wire.request(surface, 0)
                    wire.roundtrip()
                    wire.until(lambda: not command("windows"))
            print("Rounded/neon masks preserve crop, rotation and texture sampling", flush=True)

            visual(0)
            surface, xdg, top, viewport = window("normal")
            visual(0, border=2147483647)
            image = capture()
            assert command("status")["windows"] == 1
            assert image.getpixel((200, 160)) != image.getpixel((10, 10))
            wire.request(viewport, 0)
            wire.request(top, 0)
            wire.request(xdg, 0)
            wire.request(surface, 0)
            wire.roundtrip()
            wire.until(lambda: not command("windows"))
            print("Maximum configured border renders without integer overflow", flush=True)
        command("theme", "minimal")
    finally:
        wire.close()
        for descriptor in descriptors:
            os.close(descriptor)


def main():
    root = Path(__file__).resolve().parents[1]
    sys.path.insert(0, str(root / "macros"))
    from flacy_macro import Desktop
    binary = Path(os.environ.get("FLACY_BINARY", root / "target/debug/flacy")).resolve()
    with tempfile.TemporaryDirectory(prefix="flacy-viewport-test-") as temporary:
        directory = Path(temporary)
        runtime = directory / "runtime"
        runtime.mkdir(mode=0o700)
        config = directory / "config.toml"
        config.write_text("startup = []\n")
        environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
        for name in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "FLACY_SOCKET",
                     "DBUS_SESSION_BUS_ADDRESS", "FLACY_SESSION_MANAGED"):
            environment.pop(name, None)
        with (directory / "compositor.log").open("w+") as log:
            process = subprocess.Popen([
                str(binary), "--name", "viewport-test", "--config", str(config),
                "run", "--backend", "headless", "--isolated"],
                env=environment, stdout=log, stderr=log, start_new_session=True)
            try:
                socket = runtime / "flacy-viewport-test.sock"
                deadline = time.monotonic() + 15
                while not socket.exists():
                    assert process.poll() is None, f"Compositor stopped: {process.returncode}"
                    assert time.monotonic() < deadline, "Compositor startup timed out"
                    time.sleep(.02)
                desktop = Desktop(socket)
                os.environ["XDG_RUNTIME_DIR"] = str(runtime)
                exercise(desktop.command("status")["wayland_display"], desktop.command)
                desktop.command("quit")
                assert process.wait(timeout=10) == 0
            except BaseException:
                log.flush()
                log.seek(0)
                print(log.read(), file=sys.stderr)
                raise
            finally:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=5)


if __name__ == "__main__":
    main()
