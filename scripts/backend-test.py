#!/usr/bin/env python3
"""Check nested startup failures and, with --nested, real isolated relative input."""
import argparse
import contextlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time

from capture_protocol import Wire, string, words

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "macros"))
from flacy_macro import Desktop

BINARY = Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy")).resolve()


def wait(predicate, process, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        if process.poll() is not None:
            raise RuntimeError(f"Nested compositor stopped: {process.returncode}")
        time.sleep(.02)
    raise TimeoutError("Nested backend regression timed out")


def startup_failure(directory):
    environment = dict(os.environ, XDG_RUNTIME_DIR=str(directory))
    for variable in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "FLACY_SOCKET"):
        environment.pop(variable, None)
    config = directory / "failure.toml"
    config.write_text("startup = []\n")
    failed = subprocess.run(
        [str(BINARY), "--config", str(config), "run", "--backend", "nested", "--isolated"],
        env=environment, capture_output=True, text=True, timeout=20,
    )
    assert failed.returncode != 0, "Nested startup without a host reported success"
    assert "initialize nested Winit backend" in failed.stderr, failed.stderr
    print("Nested startup without a host reports a nonzero exit status", flush=True)


def relative_input(display, desktop):
    """Bind the protocol advertised to a real isolated nested Wayland client."""
    wire = Wire(display)
    descriptor = None
    try:
        assert "zwp_relative_pointer_manager_v1" in wire.globals, \
            "Isolated nested output omitted relative-pointer support for IPC input"
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        seat = wire.bind("wl_seat", 5)
        constraints = wire.bind("zwp_pointer_constraints_v1", 1)
        relative_manager = wire.bind("zwp_relative_pointer_manager_v1", 1)
        pointer, relative = wire.new(), wire.new()
        wire.request(seat, 0, words(pointer))
        wire.request(relative_manager, 1, words(relative, pointer))
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        buffer, descriptor = wire.shm_buffer(shm, 200, 120, 800, 0)
        os.pwrite(descriptor, bytes((0x80, 0x40, 0x20, 0xff)) * 200 * 120, 0)
        surface, xdg, top = wire.new(), wire.new(), wire.new()
        attached = False

        def configure(opcode, payload):
            nonlocal attached
            if opcode == 0:
                wire.request(xdg, 4, payload)
                if not attached:
                    wire.request(surface, 1, words(buffer, 0, 0))
                    wire.request(surface, 2, words(0, 0, 200, 120))
                    attached = True
                wire.request(surface, 6)

        wire.handlers[xdg] = configure
        wire.request(compositor, 0, words(surface))
        wire.request(shell, 2, words(xdg, surface))
        wire.request(xdg, 1, words(top))
        wire.request(top, 3, string("flacy-nested-relative-test"))
        wire.request(surface, 6)
        wire.until(lambda: attached and bool(desktop.command("windows")))
        node = next(window for window in desktop.command("windows")
                    if window["app_id"] == "flacy-nested-relative-test")
        desktop.command("focus", node["id"])
        camera = desktop.command("status")["camera"]
        geometry = desktop.command("scene")["windows"][str(node["id"])]
        desktop.command("input", "move", geometry["x"] - camera["x"] + 80,
                        geometry["y"] - camera["y"] + 60)
        wire.roundtrip()
        assert wire.has(pointer, 0), "Client did not receive pointer enter"
        locked = wire.new()
        wire.request(constraints, 1, words(locked, surface, pointer, 0, 2))
        wire.until(lambda: wire.has(locked, 0))
        motions = sum(op == 2 for op, _ in wire.events[pointer])
        desktop.command("input", "relative", 12, -5)
        wire.roundtrip()
        deltas = [tuple(value / 256 for value in struct.unpack_from("=ii", payload, 8))
                  for op, payload in wire.events[relative] if op == 0]
        assert deltas[-1] == (12, -5), deltas
        assert sum(op == 2 for op, _ in wire.events[pointer]) == motions, \
            "Nested locked pointer received absolute motion"
        wire.request(locked, 0)
        wire.roundtrip()
        print("Isolated nested client receives locked relative IPC input", flush=True)
    finally:
        wire.close()
        if descriptor is not None:
            os.close(descriptor)


def nested(directory, close_from_host):
    config = directory / "nested.toml"
    config.write_text("startup = []\n")
    ipc = directory / "nested.sock"
    with (directory / "nested.log").open("w+") as log:
        process = subprocess.Popen(
            [str(BINARY), "--config", str(config), "--socket", str(ipc),
             "run", "--backend", "nested", "--isolated"], stdout=log, stderr=log,
        )
        try:
            wait(ipc.exists, process)
            desktop = Desktop(ipc)
            relative_input(desktop.command("status")["wayland_socket"], desktop)
            if close_from_host:
                windows = json.loads(subprocess.check_output(
                    ["niri", "msg", "--json", "windows"], text=True, timeout=5))
                own = [window for window in windows if window.get("pid") == process.pid]
                assert len(own) == 1, "Cannot identify this process's host window"
                subprocess.run(["niri", "msg", "action", "close-window", "--id", str(own[0]["id"])],
                               check=True, timeout=5)
            else:
                desktop.command("quit")
            assert process.wait(timeout=10) == 0
            print("Nested normal shutdown exits successfully", flush=True)
        except BaseException:
            log.flush()
            log.seek(0)
            print(log.read())
            raise
        finally:
            if process.poll() is None:
                process.terminate()
                with contextlib.suppress(subprocess.TimeoutExpired):
                    process.wait(timeout=10)
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=5)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nested", action="store_true", help="open a private window in the current desktop")
    parser.add_argument("--close-from-host", action="store_true", help="close this test window through niri")
    arguments = parser.parse_args()
    if arguments.close_from_host and not arguments.nested:
        parser.error("--close-from-host requires --nested")
    with tempfile.TemporaryDirectory(prefix="flacy-backend-test-") as temporary:
        directory = Path(temporary)
        startup_failure(directory)
        if arguments.nested:
            nested(directory, arguments.close_from_host)
