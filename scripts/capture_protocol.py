"""Real Wayland protocol regression probes; no client bindings required.

Invoked by smoke-test.py on its private compositor. The tiny wire client only
implements the requests needed by these probes; protocol errors fail the test.
"""
import array
import contextlib
import os
from pathlib import Path
import select
import socket
import struct
import time


def words(*values):
    return struct.pack("=" + "I" * len(values), *(v & 0xffffffff for v in values))


def string(value):
    encoded = value.encode() + b"\0"
    return words(len(encoded)) + encoded + bytes(-len(encoded) % 4)


def integers(payload):
    return struct.unpack("=" + "I" * (len(payload) // 4), payload)


class Wire:
    def __init__(self, display):
        self.connection = socket.socket(socket.AF_UNIX)
        self.connection.settimeout(5)
        self.connection.connect(str(Path(os.environ["XDG_RUNTIME_DIR"]) / display))
        self.pending = bytearray()
        self.next_id = 2
        self.events = {}
        self.handlers = {}
        self.globals = {}
        self.registry = self.new()
        self.handlers[self.registry] = self.registry_event
        self.request(1, 1, words(self.registry))
        self.roundtrip()

    def new(self):
        result = self.next_id
        self.next_id += 1
        self.events[result] = []
        return result

    def request(self, target, opcode, payload=b"", fds=()):
        message = words(target, ((8 + len(payload)) << 16) | opcode) + payload
        if fds:
            ancillary = [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", fds))]
            sent = self.connection.sendmsg([message], ancillary)
            if sent < len(message):
                self.connection.sendall(message[sent:])
        else:
            self.connection.sendall(message)

    def registry_event(self, opcode, payload):
        if opcode == 0:
            name, length = integers(payload[:8])
            interface = payload[8:8 + length - 1].decode()
            version = integers(payload[8 + ((length + 3) & ~3):])[0]
            self.globals.setdefault(interface, []).append((name, version))

    def bind(self, interface, version):
        name, advertised = self.globals[interface][0]
        assert advertised >= version, (interface, advertised, version)
        obj = self.new()
        self.request(self.registry, 0, words(name) + string(interface) + words(version, obj))
        return obj

    def pump(self, timeout=0.1):
        if not select.select([self.connection], [], [], max(0, timeout))[0]:
            return
        data, ancillary, flags, _ = self.connection.recvmsg(65536, socket.CMSG_SPACE(16 * 4))
        for level, kind, contents in ancillary:
            if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                descriptors = array.array("i")
                descriptors.frombytes(contents[:len(contents) - len(contents) % descriptors.itemsize])
                for descriptor in descriptors:
                    os.close(descriptor)
        assert not flags & socket.MSG_CTRUNC, "truncated Wayland ancillary data"
        assert data, "Wayland server disconnected"
        self.pending.extend(data)
        while len(self.pending) >= 8:
            target, header = integers(self.pending[:8])
            size, opcode = header >> 16, header & 0xffff
            assert size >= 8 and size % 4 == 0
            if len(self.pending) < size:
                break
            payload = bytes(self.pending[8:size])
            del self.pending[:size]
            if target == 1 and opcode == 0:
                raise AssertionError(f"Wayland protocol error: {payload!r}")
            self.events.setdefault(target, []).append((opcode, payload))
            if target in self.handlers:
                self.handlers[target](opcode, payload)

    def until(self, predicate, timeout=5):
        deadline = time.monotonic() + timeout
        while not predicate():
            assert time.monotonic() < deadline, "Timed out waiting for Wayland event"
            self.pump(min(0.1, deadline - time.monotonic()))

    def roundtrip(self):
        callback = self.new()
        self.request(1, 0, words(callback))
        self.until(lambda: bool(self.events[callback]))

    def has(self, obj, opcode):
        return any(event == opcode for event, _ in self.events[obj])

    def shm_buffer(self, shm, width, height, stride, fmt):
        fd = os.memfd_create("flacy-protocol-test", os.MFD_CLOEXEC)
        os.ftruncate(fd, stride * height)
        pool, buffer = self.new(), self.new()
        self.request(shm, 0, words(pool, stride * height), (fd,))
        self.request(pool, 0, words(buffer, 0, width, height, stride, fmt))
        self.request(pool, 1)
        return buffer, fd

    def close(self):
        self.connection.close()


def exercise(display, command):
    wire = Wire(display)
    fds = []
    try:
        output = wire.bind("wl_output", 3)
        shm = wire.bind("wl_shm", 1)
        manager = wire.bind("zwlr_screencopy_manager_v1", 3)
        wire.roundtrip()

        def frame(region=None):
            obj = wire.new()
            if region is None:
                wire.request(manager, 0, words(obj, 0, output))
            else:
                wire.request(manager, 1, words(obj, 0, output, *region))
            wire.until(lambda: wire.has(obj, 6) or wire.has(obj, 3))
            assert not wire.has(obj, 3), "screencopy frame rejected"
            fmt, width, height, stride = next(integers(p) for op, p in wire.events[obj] if op == 0)
            buffer, fd = wire.shm_buffer(shm, width, height, stride, fmt)
            fds.append(fd)
            return obj, buffer, fd, (width, height)

        first, buffer, fd, size = frame()
        assert size == (1280, 720)
        wire.request(first, 0, words(buffer))
        wire.until(lambda: wire.has(first, 2) or wire.has(first, 3))
        assert wire.has(first, 2) and wire.has(first, 1), "Copy missing flags/ready"
        assert not wire.has(first, 4), "Copy must not send damage events"
        initial = os.pread(fd, 4, 0)
        wire.request(first, 1)
        wire.request(buffer, 0)

        pending, buffer, fd, _ = frame()
        wire.request(pending, 2, words(buffer))
        deadline = time.monotonic() + 0.25
        while time.monotonic() < deadline:
            wire.pump(deadline - time.monotonic())
        assert not wire.has(pending, 2), "CopyWithDamage should wait on a static output"
        assert not wire.has(pending, 3), "CopyWithDamage failed"
        command("theme", "neon")
        wire.until(lambda: wire.has(pending, 2) or wire.has(pending, 3))
        assert wire.has(pending, 2) and wire.has(pending, 4), "changed frame missing damage/ready"
        assert os.pread(fd, 4, 0) != initial, "captured pixels did not change after theme switch"
        wire.request(pending, 1)
        wire.request(buffer, 0)

        clipped, buffer, _, size = frame((-20, -10, 50, 40))
        assert size == (30, 30), size
        wire.request(clipped, 0, words(buffer))
        wire.until(lambda: wire.has(clipped, 2) or wire.has(clipped, 3))
        assert wire.has(clipped, 2), "clipped capture failed"
        wire.request(clipped, 1)
        wire.request(buffer, 0)

        for region in ((0, 0, -1, 20), (0, 0, 20, 0), (2147483647, 0, 2147483647, 20)):
            invalid = wire.new()
            wire.request(manager, 1, words(invalid, 0, output, *region))
            wire.until(lambda: wire.has(invalid, 3))
            wire.request(invalid, 1)
        wire.roundtrip()
        command("status")  # malformed capture regions must not crash the compositor

        cancelled, buffer, _, _ = frame()
        wire.request(cancelled, 2, words(buffer))
        wire.request(cancelled, 1)
        wire.request(buffer, 0)
        wire.roundtrip()

        # Exercise the modern ext-image-copy-capture path separately.
        source_manager = wire.bind("ext_output_image_capture_source_manager_v1", 1)
        capture_manager = wire.bind("ext_image_copy_capture_manager_v1", 1)
        source, session = wire.new(), wire.new()
        wire.request(source_manager, 0, words(source, output))
        wire.request(capture_manager, 0, words(session, source, 0))
        wire.until(lambda: wire.has(session, 4) or wire.has(session, 5))
        assert not wire.has(session, 5), "ext capture session stopped"
        width, height = next(integers(p) for op, p in wire.events[session] if op == 0)
        fmt = next(integers(p)[0] for op, p in wire.events[session] if op == 1)
        buffer, fd = wire.shm_buffer(shm, width, height, width * 4, fmt)
        fds.append(fd)
        ext_frame = wire.new()
        wire.request(session, 0, words(ext_frame))
        wire.request(ext_frame, 1, words(buffer))
        wire.request(ext_frame, 2, words(0, 0, width, height))
        wire.request(ext_frame, 3)
        wire.until(lambda: wire.has(ext_frame, 3) or wire.has(ext_frame, 4))
        assert wire.has(ext_frame, 3), "ext capture frame failed"
        assert all(wire.has(ext_frame, op) for op in (0, 1, 2)), "missing ext frame metadata"
        wire.request(ext_frame, 0)
        wire.request(buffer, 0)
        wire.request(session, 1)
        wire.request(source, 0)
        wire.roundtrip()
        print("Screencopy damage/wait/clipping/cancel and ext image capture passed", flush=True)
    finally:
        for fd in fds:
            os.close(fd)
        wire.close()
    exercise_dnd_capture(display, command)


def exercise_dnd_capture(display, command):
    """A real data-device drag stays visible in captures with either cursor flag."""
    wire = Wire(display)
    descriptors = []
    buffers = []
    surface = xdg = top = icon = None
    try:
        command("theme", "minimal")
        command("zoom", 1)
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        output = wire.bind("wl_output", 3)
        seat = wire.bind("wl_seat", 5)
        pointer = wire.new()
        wire.request(seat, 0, words(pointer))
        manager = wire.bind("zwlr_screencopy_manager_v1", 3)
        data_manager = wire.bind("wl_data_device_manager", 3)
        device = wire.new()
        wire.request(data_manager, 1, words(device, seat))
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None

        def buffer(width, height, color):
            obj, fd = wire.shm_buffer(shm, width, height, width * 4, 0)
            descriptors.append(fd)
            buffers.append(obj)
            os.pwrite(fd, color * width * height, 0)
            return obj

        def capture(overlay_cursor):
            frame = wire.new()
            wire.request(manager, 0, words(frame, overlay_cursor, output))
            wire.until(lambda: wire.has(frame, 6) or wire.has(frame, 3))
            assert not wire.has(frame, 3), "drag screencopy rejected"
            fmt, width, height, stride = next(integers(p) for op, p in wire.events[frame] if op == 0)
            obj, fd = wire.shm_buffer(shm, width, height, stride, fmt)
            descriptors.append(fd)
            buffers.append(obj)
            wire.request(frame, 0, words(obj))
            wire.until(lambda: wire.has(frame, 2) or wire.has(frame, 3))
            assert wire.has(frame, 2), "drag screencopy failed"
            pixels = os.pread(fd, stride * height, 0)
            wire.request(frame, 1)
            return lambda x, y: pixels[y * stride + x * 4:y * stride + x * 4 + 3]

        surface, xdg, top, icon = (wire.new() for _ in range(4))
        wire.request(compositor, 0, words(surface))
        wire.request(shell, 2, words(xdg, surface))
        wire.request(xdg, 1, words(top))
        wire.request(compositor, 0, words(icon))
        content = buffer(200, 120, bytes((0x20, 0x40, 0x60, 0xff)))
        mapped = False

        def configure(opcode, payload):
            nonlocal mapped
            if opcode == 0:
                wire.request(xdg, 4, payload)
                if not mapped:
                    wire.request(surface, 1, words(content, 0, 0))
                    wire.request(surface, 2, words(0, 0, 200, 120))
                    wire.request(surface, 6)
                    mapped = True

        wire.handlers[xdg] = configure
        wire.request(top, 3, string("flacy-dnd-capture-regression"))
        wire.request(surface, 6)
        wire.until(lambda: mapped and any(
            w["app_id"] == "flacy-dnd-capture-regression" for w in command("windows")))
        window = next(w for w in command("windows") if w["app_id"] == "flacy-dnd-capture-regression")
        command("focus", window["id"])
        camera = command("status")["camera"]
        x = round(window["geometry"]["x"] - camera["x"] + 40)
        y = round(window["geometry"]["y"] - camera["y"] + 40)
        command("input", "move", x, y)
        wire.roundtrip()
        enter = next(p for op, p in reversed(wire.events[pointer]) if op == 0)
        assert integers(enter[:8])[1] == surface, "drag origin not under the pointer"
        # Hide the normal cursor so both capture modes can inspect the icon.
        wire.request(pointer, 0, words(integers(enter[:4])[0], 0, 0, 0))
        wire.roundtrip()
        magenta = bytes((0xff, 0, 0xff))
        assert capture(0)(x + 10, y + 10) != magenta
        command("input", "button", "left", "down")
        wire.until(lambda: wire.has(pointer, 3))
        serial = next(integers(p)[0] for op, p in reversed(wire.events[pointer])
                      if op == 3 and integers(p)[3] == 1)
        # A null source creates an internal, same-client drag using origin.
        wire.request(device, 0, words(0, surface, icon, serial))
        image = buffer(24, 24, magenta + b"\xff")
        wire.request(icon, 1, words(image, 0, 0))
        wire.request(icon, 2, words(0, 0, 24, 24))
        wire.request(icon, 6)
        wire.roundtrip()
        for overlay_cursor in (0, 1):
            assert capture(overlay_cursor)(x + 10, y + 10) == magenta, \
                ("drag icon missing from capture", overlay_cursor)
        command("input", "relative", 32, 16)
        wire.roundtrip()
        pixels = capture(0)
        assert pixels(x + 10, y + 10) != magenta, "drag icon left stale capture pixels"
        assert pixels(x + 42, y + 26) == magenta, "captured drag icon did not follow pointer"
        command("input", "button", "left", "up")
        wire.roundtrip()
        assert capture(0)(x + 42, y + 26) != magenta, "dropped drag icon remains in capture"
        print("Drag icon capture, cursor-independent visibility, movement and drop cleanup passed", flush=True)
    finally:
        with contextlib.suppress(OSError, AssertionError, RuntimeError):
            command("input", "button", "left", "up")
            if top is not None:
                wire.request(top, 0)
                wire.request(xdg, 0)
                wire.request(surface, 0)
            if icon is not None:
                wire.request(icon, 0)
            for obj in buffers:
                wire.request(obj, 0)
            wire.roundtrip()
        wire.close()
        for fd in descriptors:
            os.close(fd)
