#!/usr/bin/env python3
"""Probe pointer constraints during scene changes and committed region updates."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from capture_protocol import Wire, integers, string, words
from input_protocol import point


def exercise(display, command):
    wire = Wire(display)
    descriptors = []
    try:
        assert not command("windows"), "Constraint probe needs a private empty compositor"
        command("theme", "minimal")
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        decorations = wire.bind("zxdg_decoration_manager_v1", 1)
        seat = wire.bind("wl_seat", 5)
        constraints = wire.bind("zwp_pointer_constraints_v1", 1)
        pointer = wire.new()
        wire.request(seat, 0, words(pointer))
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        buffer, descriptor = wire.shm_buffer(shm, 240, 160, 960, 0)
        descriptors.append(descriptor)
        os.pwrite(descriptor, bytes((0x70, 0x50, 0x30, 0xff)) * 240 * 160, 0)
        surface, xdg, top, decoration = (wire.new() for _ in range(4))
        configured = False
        focus = {"surface": None, "point": None}
        trace = []

        def pointer_event(opcode, payload):
            if opcode == 0:
                focus["surface"] = integers(payload[:8])[1]
                focus["point"] = point(payload, 8)
            elif opcode == 1:
                focus["surface"] = None
            elif opcode == 2:
                focus["point"] = point(payload, 4)
                trace.append("motion")

        def configure(opcode, payload):
            nonlocal configured
            if opcode == 0:
                wire.request(xdg, 4, payload)
                if not configured:
                    wire.request(surface, 1, words(buffer, 0, 0))
                    wire.request(surface, 2, words(0, 0, 240, 160))
                    configured = True
                wire.request(surface, 6)

        wire.handlers[pointer] = pointer_event
        wire.handlers[xdg] = configure
        wire.request(compositor, 0, words(surface))
        wire.request(shell, 2, words(xdg, surface))
        wire.request(xdg, 1, words(top))
        wire.request(top, 3, string("flacy-constraints-regression"))
        wire.request(decorations, 1, words(decoration, top))
        wire.request(decoration, 1, words(2))
        wire.request(surface, 6)
        wire.until(lambda: configured and len(command("windows")) == 1)
        window = command("windows")[0]
        assert window["geometry"]["height"] == 192, window
        command("focus", window["id"])
        command("input", "move", 900, 500)
        command("zoom", 1)
        camera = command("status")["camera"]
        command("pan", -camera["x"], -camera["y"])
        node = command("scene")["windows"][str(window["id"])]
        command("move", 100 - node["x"], 100 - node["y"])

        def client_position(x, y):
            node = command("scene")["windows"][str(window["id"])]
            camera = command("status")["camera"]
            zoom = camera["zoom"]
            return ((node["x"] - camera["x"] + x) * zoom,
                    (node["y"] - camera["y"] + 32 + y) * zoom)

        def move_client(x, y):
            command("input", "move", *client_position(x, y))
            wire.roundtrip()

        # Decorations belong to the compositor. A persistent client lock must
        # remain inactive there, then activate on entry into the actual client.
        move_client(24, -16)
        assert focus["surface"] is None, focus
        locked = wire.new()
        wire.handlers[locked] = lambda op, _: trace.append("locked" if op == 0 else "unlocked")
        wire.request(constraints, 1, words(locked, surface, pointer, 0, 2))
        wire.roundtrip()
        assert not wire.has(locked, 0), "Client locked the compositor titlebar"
        move_client(24, -8)
        assert not wire.has(locked, 0), "Persistent lock activated within decoration"
        move_client(60, 60)
        wire.until(lambda: wire.has(locked, 0))
        assert focus["surface"] == surface, focus

        # A camera pan can dirty the projection without changing pointer target.
        # Such refreshes must not send wl_pointer.motion while the lock is active.
        trace.clear()
        command("pan", 1, 0)
        wire.roundtrip()
        assert trace == [], ("Camera refresh broke active lock", trace)
        command("input", "relative", 5, -3)
        wire.roundtrip()
        assert trace == [], ("Pointer motion escaped active lock", trace)
        command("input", "button", "left", "down")
        command("pan", 500, 0)
        command("input", "relative", 5, 0)
        wire.roundtrip()
        assert trace == [], ("Implicit grab bypassed the locked client's constraint", trace)
        command("input", "button", "left", "up")
        wire.roundtrip()
        wire.request(locked, 0)
        wire.roundtrip()
        command("pan", -500, 0)
        print("Compositor decorations and camera refresh preserve pointer-lock semantics", flush=True)

        region, disjoint = wire.new(), wire.new()
        for resource, rectangle in ((region, (40, 40, 60, 60)), (disjoint, (0, 0, 10, 10))):
            wire.request(compositor, 1, words(resource))
            wire.request(resource, 1, words(*rectangle))
        wire.roundtrip()

        for opcode, activated, released in ((2, "confined", "unconfined"), (1, "locked", "unlocked")):
            move_client(60, 60)
            resource = wire.new()
            wire.handlers[resource] = lambda op, _, active=activated, release=released: trace.append(
                active if op == 0 else release)
            wire.request(constraints, opcode, words(resource, surface, pointer, region, 2))
            wire.until(lambda: wire.has(resource, 0))
            trace.clear()
            wire.request(resource, 1 if opcode == 2 else 2, words(disjoint))
            wire.request(surface, 6)
            wire.roundtrip()
            command("input", "relative", 1, 0)
            wire.roundtrip()
            assert wire.has(resource, 1), ("Committed disjoint region stayed active", released, trace)
            assert "motion" in trace, ("Released pointer did not resume motion", trace)
            assert trace.index(released) < trace.index("motion"), ("Pointer moved before release", trace)
            wire.request(resource, 0)
            wire.roundtrip()
        print("Disjoint committed constraint regions explicitly release before free motion", flush=True)

        # Changing zoom replaces the scaled focus target. It may release/relock,
        # but every generated absolute motion must occur while unlocked.
        move_client(60, 60)
        locked = wire.new()
        wire.handlers[locked] = lambda op, _: trace.append("locked" if op == 0 else "unlocked")
        wire.request(constraints, 1, words(locked, surface, pointer, 0, 2))
        wire.until(lambda: wire.has(locked, 0))
        trace.clear()
        command("zoom", 2)
        wire.roundtrip()
        active = True
        for event in trace:
            if event == "unlocked":
                active = False
            elif event == "locked":
                active = True
            elif event == "motion":
                assert not active, ("Zoom sent motion during lock", trace)
        wire.request(locked, 0)
        wire.request(region, 0)
        wire.request(disjoint, 0)
        wire.roundtrip()
        print("Scaled focus replacement releases locks before absolute motion", flush=True)
    finally:
        wire.close()
        for descriptor in descriptors:
            os.close(descriptor)


def main():
    root = Path(__file__).resolve().parents[1]
    sys.path.insert(0, str(root / "macros"))
    from flacy_macro import Desktop

    binary = Path(os.environ.get("FLACY_BINARY", root / "target/debug/flacy")).resolve()
    with tempfile.TemporaryDirectory(prefix="flacy-constraints-") as temporary:
        directory = Path(temporary)
        runtime = directory / "runtime"
        runtime.mkdir(mode=0o700)
        config = directory / "config.toml"
        config.write_text("startup = []\n")
        socket = runtime / "flacy-constraints.sock"
        environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
        environment.pop("WAYLAND_SOCKET", None)
        with (directory / "log").open("w+") as log:
            process = subprocess.Popen([str(binary), "--config", str(config), "--socket", str(socket),
                                        "run", "--backend", "headless", "--isolated"],
                                       env=environment, stdout=log, stderr=log)
            try:
                deadline = time.monotonic() + 20
                while not socket.exists():
                    if process.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError("Constraint test compositor did not start")
                    time.sleep(.02)
                desktop = Desktop(socket)
                status = desktop.command("status")
                exercise(status["wayland_socket"], desktop.command)
                desktop.command("quit")
                assert process.wait(timeout=10) == 0
            except BaseException:
                log.flush()
                log.seek(0)
                print(log.read())
                raise
            finally:
                if process.poll() is None:
                    process.terminate()
                    process.wait(timeout=10)


if __name__ == "__main__":
    main()
