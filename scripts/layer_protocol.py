"""Probe layer ordering and decorated output membership on a private compositor."""
import contextlib
import os
import struct

from capture_protocol import Wire, integers, string, words


class LayerClient:
    def __init__(self, display):
        self.wire = Wire(display)
        self.compositor = self.wire.bind("wl_compositor", 4)
        self.shm = self.wire.bind("wl_shm", 1)
        self.output = self.wire.bind("wl_output", 3)
        self.manager = self.wire.bind("zwlr_layer_shell_v1", 4)
        self.seat = self.wire.bind("wl_seat", 5)
        self.pointer, self.keyboard = self.wire.new(), self.wire.new()
        self.wire.request(self.seat, 0, words(self.pointer))
        self.wire.request(self.seat, 1, words(self.keyboard))
        self.buffers = []
        self.descriptors = []
        self.layers = []

    def paint(self, surface, width, height, color):
        buffer, descriptor = self.wire.shm_buffer(self.shm, width, height, width * 4, 0)
        self.buffers.append(buffer)
        self.descriptors.append(descriptor)
        os.pwrite(descriptor, bytes(color) * width * height, 0)
        self.wire.request(surface, 1, words(buffer, 0, 0))
        self.wire.request(surface, 2, words(0, 0, width, height))
        callback = self.wire.new()
        self.wire.request(surface, 3, words(callback))
        self.wire.request(surface, 6)
        return callback

    def create_layer(self, size=(96, 72), layer=3, keyboard=0,
                     color=(0x10, 0x20, 0xe0, 0xff)):
        surface, role = self.wire.new(), self.wire.new()
        state = {"callback": None, "configures": 0}

        def event(opcode, payload):
            if opcode == 0:
                serial, width, height = integers(payload)
                self.wire.request(role, 6, words(serial))
                state["callback"] = self.paint(surface, width, height, color)
                state["configures"] += 1

        self.wire.handlers[role] = event
        self.wire.request(self.compositor, 0, words(surface))
        self.wire.request(self.manager, 0,
                          words(role, surface, self.output, layer) + string("flacy-layer-regression"))
        self.wire.request(role, 0, words(*size))
        self.wire.request(role, 1, words(1 | 4))  # anchor top-left
        self.wire.request(role, 2, words(0))
        self.wire.request(role, 4, words(keyboard))
        self.wire.request(surface, 6)
        self.layers.append((surface, role))
        self.wire.until(lambda: state["callback"] is not None
                        and self.wire.has(state["callback"], 0))
        return surface, role

    def destroy_layer(self, surface, role):
        self.wire.handlers.pop(role, None)
        self.wire.request(role, 7)
        self.wire.request(surface, 0)
        self.layers.remove((surface, role))
        self.wire.roundtrip()

    def close(self):
        with contextlib.suppress(OSError, AssertionError):
            for surface, role in self.layers[:]:
                self.destroy_layer(surface, role)
            for buffer in self.buffers:
                self.wire.request(buffer, 0)
            self.wire.roundtrip()
        self.wire.close()
        for descriptor in self.descriptors:
            os.close(descriptor)


def exercise(display, command):
    client = LayerClient(display)
    wire = client.wire
    top = xdg = surface = decoration = None
    try:
        wire.until(lambda: not command("windows"))
        command("theme", "minimal")
        command("input", "move", 400, 400)
        shell = wire.bind("xdg_wm_base", 1)
        decoration_manager = wire.bind("zxdg_decoration_manager_v1", 1)
        capture_manager = wire.bind("zwlr_screencopy_manager_v1", 3)
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        surface, xdg, top, decoration = wire.new(), wire.new(), wire.new(), wire.new()
        state = {"width": 200, "height": 120, "fullscreen": False, "callback": None}

        def toplevel_event(opcode, payload):
            if opcode == 0:
                width, height, length = struct.unpack_from("=iiI", payload)
                state.update(width=width or 200, height=height or 120,
                             fullscreen=2 in integers(payload[12:12 + length]))

        def surface_event(opcode, payload):
            if opcode == 0:
                wire.request(xdg, 4, payload)
                state["callback"] = client.paint(surface, state["width"], state["height"],
                                                  (0x20, 0x60, 0x90, 0xff))

        wire.handlers[top] = toplevel_event
        wire.handlers[xdg] = surface_event
        wire.request(client.compositor, 0, words(surface))
        wire.request(shell, 2, words(xdg, surface))
        wire.request(xdg, 1, words(top))
        wire.request(top, 3, string("flacy-layer-order-regression"))
        wire.request(decoration_manager, 1, words(decoration, top))
        wire.request(decoration, 1, words(2))
        wire.request(surface, 6)
        wire.until(lambda: any(window["app_id"] == "flacy-layer-order-regression"
                               and window["geometry"]["height"] == 152
                               for window in command("windows")))
        window_id = next(window["id"] for window in command("windows")
                         if window["app_id"] == "flacy-layer-order-regression")

        wire.until(lambda: wire.has(surface, 0))  # wl_surface.enter
        for zoom in (1, 0.5):
            command("focus", window_id)
            command("zoom", zoom)
            wire.roundtrip()
            wire.events[surface].clear()
            node = command("scene")["windows"][str(window_id)]
            camera = command("status")["camera"]
            # Only the last 22 native client rows remain visible. The header is
            # entirely offscreen, so its height must not shift client overlap.
            command("move", camera["x"] + 50 / zoom - node["x"],
                    camera["y"] - 130 - node["y"])
            wire.roundtrip()
            for _ in range(4):
                wire.pump(.03)
            assert not wire.has(surface, 1), \
                f"Visible decorated client received wl_surface.leave at zoom={zoom}"

        command("focus", window_id)
        command("zoom", 1)
        wire.request(top, 11, words(client.output))
        wire.until(lambda: state["fullscreen"] and state["callback"] is not None
                   and wire.has(state["callback"], 0))
        overlay, overlay_role = client.create_layer(keyboard=2)
        command("input", "move", 20, 20)
        wire.until(lambda: any(op == 0 and integers(payload)[1] == overlay
                               for op, payload in wire.events[client.pointer]))
        wire.events[client.pointer].clear()
        command("input", "button", "left", "down")
        command("input", "button", "left", "up")
        wire.until(lambda: len([1 for op, _ in wire.events[client.pointer] if op == 3]) >= 2)
        wire.until(lambda: any(op == 1 and integers(payload[:8])[1] == overlay
                               for op, payload in wire.events[client.keyboard]))

        frame = wire.new()
        wire.request(capture_manager, 0, words(frame, 0, client.output))
        wire.until(lambda: wire.has(frame, 6) or wire.has(frame, 3))
        assert not wire.has(frame, 3), "Layer screenshot rejected"
        fmt, width, height, stride = next(integers(payload) for op, payload in wire.events[frame] if op == 0)
        buffer, descriptor = wire.shm_buffer(client.shm, width, height, stride, fmt)
        client.buffers.append(buffer)
        client.descriptors.append(descriptor)
        wire.request(frame, 0, words(buffer))
        wire.until(lambda: wire.has(frame, 2) or wire.has(frame, 3))
        assert wire.has(frame, 2), "Layer screenshot failed"
        flags = next(integers(payload)[0] for op, payload in wire.events[frame] if op == 1)

        def pixel(x, y):
            if flags & 1:
                y = height - y - 1
            return tuple(os.pread(descriptor, 3, y * stride + x * 4))

        assert pixel(20, 20) == (0x10, 0x20, 0xe0), "Overlay missing above fullscreen"
        assert pixel(200, 200) == (0x20, 0x60, 0x90), "Fullscreen content missing outside overlay"
        wire.request(frame, 1)
        client.destroy_layer(overlay, overlay_role)
        print("Decorated output membership and fullscreen overlay pixels/pointer/keyboard passed", flush=True)
    finally:
        with contextlib.suppress(OSError, AssertionError):
            if decoration is not None:
                wire.request(decoration, 0)
            if top is not None:
                wire.request(top, 0)
                wire.request(xdg, 0)
                wire.request(surface, 0)
            wire.roundtrip()
        client.close()


if __name__ == "__main__":
    from pathlib import Path
    import subprocess
    import sys
    import tempfile
    import time

    root = Path(__file__).resolve().parents[1]
    sys.path.insert(0, str(root / "macros"))
    from flacy_macro import Desktop

    binary = os.environ.get("FLACY_BINARY", str(root / "target/debug/flacy"))
    name = f"layer-regression-{os.getpid()}"
    socket = Path(os.environ["XDG_RUNTIME_DIR"]) / f"flacy-{name}.sock"
    with tempfile.TemporaryDirectory(prefix="flacy-layer-regression-") as temporary:
        directory = Path(temporary)
        config = directory / "config.toml"
        config.write_text("startup = []\n")
        with (directory / "log").open("w+") as log:
            process = subprocess.Popen([binary, "--config", str(config), "--name", name,
                                        "run", "--backend", "headless", "--isolated"],
                                       stdout=log, stderr=log)
            try:
                deadline = time.monotonic() + 20
                while not socket.exists():
                    if process.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError("Layer regression compositor failed startup")
                    time.sleep(.02)
                desktop = Desktop(socket)
                exercise(desktop.command("status")["wayland_display"], desktop.command)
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
