#!/usr/bin/env python3
"""Exercise keyboard focus after focused layer unmap and destruction."""
import contextlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from capture_protocol import Wire, integers, string, words

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "macros"))
from flacy_macro import Desktop


def exercise(display, command):
    wire = Wire(display)
    descriptors = []
    try:
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        layer_shell = wire.bind("zwlr_layer_shell_v1", 4)
        output = wire.bind("wl_output", 3)
        seat = wire.bind("wl_seat", 5)
        keyboard = wire.new()
        wire.request(seat, 1, words(keyboard))
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        focus = {"surface": None, "keys": []}

        def keyboard_event(opcode, payload):
            if opcode == 1:
                focus["surface"] = integers(payload[:8])[1]
            elif opcode == 2:
                focus["surface"] = None
            elif opcode == 3:
                focus["keys"].append((focus["surface"], integers(payload)[2:]))

        wire.handlers[keyboard] = keyboard_event

        def buffer():
            obj, descriptor = wire.shm_buffer(shm, 200, 120, 800, 0)
            descriptors.append(descriptor)
            os.pwrite(descriptor, bytes((0x40, 0x80, 0x20, 0xff)) * 200 * 120, 0)
            return obj

        def paint(surface, image):
            wire.request(surface, 1, words(image, 0, 0))
            wire.request(surface, 2, words(0, 0, 200, 120))
            wire.request(surface, 6)

        def window(app_id):
            image = buffer()
            surface, xdg, top = wire.new(), wire.new(), wire.new()
            configured = False

            def configure(opcode, payload):
                nonlocal configured
                if opcode == 0:
                    wire.request(xdg, 4, payload)
                    if not configured:
                        configured = True
                        paint(surface, image)

            wire.handlers[xdg] = configure
            wire.request(compositor, 0, words(surface))
            wire.request(shell, 2, words(xdg, surface))
            wire.request(xdg, 1, words(top))
            wire.request(top, 3, string(app_id))
            wire.request(surface, 6)
            wire.until(lambda: any(w["app_id"] == app_id for w in command("windows")))
            window_id = next(w["id"] for w in command("windows") if w["app_id"] == app_id)
            return surface, window_id

        def layer(name):
            image = buffer()
            surface, role = wire.new(), wire.new()
            configured = False

            def configure(opcode, payload):
                nonlocal configured
                if opcode == 0:
                    wire.request(role, 6, payload[:4])
                    if not configured:
                        configured = True
                        paint(surface, image)

            wire.handlers[role] = configure
            wire.request(compositor, 0, words(surface))
            wire.request(layer_shell, 0, words(role, surface, output, 3) + string(name))
            wire.request(role, 0, words(200, 120))
            wire.request(role, 1, words(1 | 4))  # anchor top-left
            wire.request(role, 4, words(1))  # exclusive keyboard interactivity
            wire.request(surface, 6)
            wire.until(lambda: configured)
            wire.roundtrip()
            command("input", "move", 20, 20)
            command("input", "button", "left", "down")
            command("input", "button", "left", "up")
            wire.until(lambda: focus["surface"] == surface)
            return surface, role

        def tap(expected_surface):
            start = len(focus["keys"])
            command("input", "key", "Return", "down")
            command("input", "key", "Return", "up")
            wire.roundtrip()
            assert focus["keys"][start:] == [
                (expected_surface, (28, 1)), (expected_surface, (28, 0))
            ], (focus, expected_surface)

        first_surface, first = window("flacy-layer-focus-first")
        window("flacy-layer-focus-second")
        command("focus", first)
        wire.until(lambda: focus["surface"] == first_surface)
        tap(first_surface)

        unmapped_surface, unmapped_role = layer("flacy-layer-null-buffer")
        tap(unmapped_surface)
        wire.request(unmapped_surface, 1, words(0, 0, 0))
        wire.request(unmapped_surface, 6)
        wire.until(lambda: focus["surface"] == first_surface)
        tap(first_surface)
        wire.request(unmapped_role, 7)
        wire.request(unmapped_surface, 0)
        wire.roundtrip()
        assert focus["surface"] == first_surface, "Unrelated layer destruction stole focus"

        lower_surface, lower_role = layer("flacy-layer-lower")
        tap(lower_surface)
        upper_surface, upper_role = layer("flacy-layer-upper")
        tap(upper_surface)
        wire.request(lower_role, 7)
        wire.request(lower_surface, 0)
        wire.roundtrip()
        assert focus["surface"] == upper_surface, "Destroying another layer changed focus"
        tap(upper_surface)
        wire.request(upper_role, 7)
        wire.request(upper_surface, 0)
        wire.until(lambda: focus["surface"] == first_surface)
        tap(first_surface)

        # Removing the focused layer can also expose an older exclusive layer.
        lower_surface, lower_role = layer("flacy-layer-return-lower")
        tap(lower_surface)
        upper_surface, upper_role = layer("flacy-layer-return-upper")
        tap(upper_surface)
        wire.request(upper_role, 7)
        wire.request(upper_surface, 0)
        wire.until(lambda: focus["surface"] == lower_surface)
        tap(lower_surface)
        wire.request(lower_role, 7)
        wire.request(lower_surface, 0)
        wire.until(lambda: focus["surface"] == first_surface)
        tap(first_surface)
        print("Focused layer unmap/destroy restores a mapped window or exclusive layer; unrelated removal keeps focus", flush=True)
    finally:
        wire.close()
        for descriptor in descriptors:
            os.close(descriptor)


def main():
    binary = Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy")).resolve()
    with tempfile.TemporaryDirectory(prefix="flacy-layer-lifecycle-") as temporary:
        directory = Path(temporary)
        runtime = directory / "runtime"
        runtime.mkdir(mode=0o700)
        ipc = directory / "control.sock"
        config = directory / "config.toml"
        config.write_text("startup = []\n")
        environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
        environment.pop("WAYLAND_SOCKET", None)
        with (directory / "log").open("w+") as log:
            process = subprocess.Popen([
                str(binary), "--config", str(config), "--socket", str(ipc),
                "run", "--backend", "headless", "--isolated"
            ], env=environment, stdout=log, stderr=log)
            try:
                deadline = time.monotonic() + 20
                while not ipc.exists():
                    if process.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError("Layer lifecycle compositor did not start")
                    time.sleep(.02)
                desktop = Desktop(ipc)
                status = desktop.command("status")
                exercise(status["wayland_socket"], desktop.command)
                desktop.command("quit")
                assert process.wait(timeout=10) == 0
            except BaseException:
                log.seek(0)
                print(log.read())
                raise
            finally:
                if process.poll() is None:
                    with contextlib.suppress(Exception):
                        process.terminate()
                        process.wait(timeout=10)


if __name__ == "__main__":
    main()
