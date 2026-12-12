#!/usr/bin/env python3
"""Check one-shot activation tokens against a private compositor and real clients."""
import contextlib
import os
from pathlib import Path
import signal
import struct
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
    windows = []
    try:
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        seat = wire.bind("wl_seat", 5)
        activation = wire.bind("xdg_activation_v1", 1)
        keyboard = wire.new()
        wire.request(seat, 1, words(keyboard))
        wire.handlers[shell] = lambda opcode, payload: (
            wire.request(shell, 3, payload) if opcode == 0 else None
        )

        def window(app_id):
            surface, xdg, top = wire.new(), wire.new(), wire.new()
            buffer, descriptor = wire.shm_buffer(shm, 160, 100, 640, 0)
            descriptors.append(descriptor)
            os.pwrite(descriptor, bytes((0x40, 0x60, 0xa0, 0xff)) * 160 * 100, 0)
            attached = False

            def configure(opcode, payload):
                nonlocal attached
                if opcode == 0:
                    wire.request(xdg, 4, payload)
                    if not attached:
                        wire.request(surface, 1, words(buffer, 0, 0))
                        wire.request(surface, 2, words(0, 0, 160, 100))
                        attached = True
                    wire.request(surface, 6)

            wire.handlers[xdg] = configure
            wire.request(compositor, 0, words(surface))
            wire.request(shell, 2, words(xdg, surface))
            wire.request(xdg, 1, words(top))
            wire.request(top, 3, string(app_id))
            wire.request(surface, 6)
            windows.append((surface, xdg, top, buffer))
            wire.until(lambda: any(item["app_id"] == app_id for item in command("windows")))
            return surface, next(item["id"] for item in command("windows")
                                 if item["app_id"] == app_id)

        first_surface, first = window("flacy-activation-first")
        second_surface, second = window("flacy-activation-second")

        def token():
            command("focus", first)
            wire.roundtrip()
            serial = next(integers(payload[:4])[0]
                          for opcode, payload in reversed(wire.events[keyboard])
                          if opcode == 1 and integers(payload[:8])[1] == first_surface)
            resource = wire.new()
            wire.request(activation, 1, words(resource))
            wire.request(resource, 0, words(serial, seat))
            wire.request(resource, 2, words(first_surface))
            wire.request(resource, 3)
            wire.until(lambda: wire.has(resource, 0))
            payload = next(payload for opcode, payload in wire.events[resource] if opcode == 0)
            length = struct.unpack_from("=I", payload)[0]
            value = payload[4:4 + length - 1].decode()
            wire.request(resource, 4)
            return value

        value = token()
        wire.request(activation, 2, string(value) + words(second_surface))
        wire.roundtrip()
        assert command("status")["focused"] == second, "Fresh activation token was ignored"

        command("focus", first)
        wire.request(activation, 2, string(value) + words(second_surface))
        wire.roundtrip()
        assert command("status")["focused"] == first, "Consumed activation token was replayed"

        value = token()
        # A token is consumed even if its first target cannot be activated.
        unmapped = wire.new()
        wire.request(compositor, 0, words(unmapped))
        wire.request(activation, 2, string(value) + words(unmapped))
        wire.request(activation, 2, string(value) + words(second_surface))
        wire.roundtrip()
        assert command("status")["focused"] == first, "Unsuccessful request left its token reusable"
        wire.request(unmapped, 0)

        value = token()
        deadline = time.monotonic() + 10.1
        while time.monotonic() < deadline:
            wire.pump(min(.1, deadline - time.monotonic()))
        wire.request(activation, 2, string(value) + words(second_surface))
        wire.roundtrip()
        assert command("status")["focused"] == first, "Expired activation token changed focus"
        print("Activation tokens are one-shot, consumed on failure, and expire", flush=True)
    finally:
        for surface, xdg, top, buffer in reversed(windows):
            with contextlib.suppress(Exception):
                wire.request(top, 0)
                wire.request(xdg, 0)
                wire.request(surface, 0)
                wire.request(buffer, 0)
        wire.close()
        for descriptor in descriptors:
            os.close(descriptor)


def main():
    binary = Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy")).resolve()
    with tempfile.TemporaryDirectory(prefix="flacy-state-test-") as temporary:
        directory = Path(temporary)
        runtime = directory / "runtime"
        runtime.mkdir(mode=0o700)
        config = directory / "config.toml"
        config.write_text("startup = []\n[headless]\nwidth = 480\nheight = 320\n")
        socket = runtime / "flacy-state-test.sock"
        environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
        for variable in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "FLACY_SOCKET",
                         "DBUS_SESSION_BUS_ADDRESS", "FLACY_SESSION_MANAGED"):
            environment.pop(variable, None)
        with (directory / "compositor.log").open("w+") as log:
            process = subprocess.Popen([
                str(binary), "--config", str(config), "--name", "state-test",
                "run", "--backend", "headless", "--isolated",
            ], env=environment, stdout=log, stderr=log, start_new_session=True)
            previous_runtime = os.environ.get("XDG_RUNTIME_DIR")
            try:
                deadline = time.monotonic() + 20
                while not socket.exists():
                    assert process.poll() is None, "Compositor failed before opening IPC"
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
                if previous_runtime is None:
                    os.environ.pop("XDG_RUNTIME_DIR", None)
                else:
                    os.environ["XDG_RUNTIME_DIR"] = previous_runtime
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=5)


if __name__ == "__main__":
    main()
