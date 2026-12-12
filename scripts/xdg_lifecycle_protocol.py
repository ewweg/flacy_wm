"""Exercise xdg null-buffer unmapping, remapping, and server decorations."""
import contextlib
import os
import struct

from capture_protocol import Wire, integers, string, words


def exercise(display, command):
    wire = Wire(display)
    descriptors = []
    buffers = []
    surface = xdg = top = decoration = None
    try:
        wire.until(lambda: not command("windows"))
        command("theme", "minimal")
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        output = wire.bind("wl_output", 3)
        capture_manager = wire.bind("zwlr_screencopy_manager_v1", 3)
        decoration_manager = wire.bind("zxdg_decoration_manager_v1", 1)
        seat = wire.bind("wl_seat", 5)
        pointer = wire.new()
        wire.request(seat, 0, words(pointer))
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None

        def capture():
            frame = wire.new()
            wire.request(capture_manager, 0, words(frame, 0, output))
            wire.until(lambda: wire.has(frame, 6) or wire.has(frame, 3))
            assert not wire.has(frame, 3), "screencopy rejected"
            fmt, width, height, stride = next(integers(payload) for op, payload in wire.events[frame] if op == 0)
            buffer, descriptor = wire.shm_buffer(shm, width, height, stride, fmt)
            descriptors.append(descriptor)
            buffers.append(buffer)
            wire.request(frame, 0, words(buffer))
            wire.until(lambda: wire.has(frame, 2) or wire.has(frame, 3))
            assert wire.has(frame, 2), "screencopy failed"
            pixels = os.pread(descriptor, stride * height, 0)
            wire.request(frame, 1)
            return pixels

        before = capture()
        surface, xdg, top, decoration = wire.new(), wire.new(), wire.new(), wire.new()
        state = {"width": 200, "height": 120, "fullscreen": False, "maximized": False,
                 "configures": 0, "paint": False, "close": 0}

        def paint():
            width, height = state["width"], state["height"]
            buffer, descriptor = wire.shm_buffer(shm, width, height, width * 4, 0)
            descriptors.append(descriptor)
            buffers.append(buffer)
            os.pwrite(descriptor, bytes((0x20, 0x60, 0x90, 0xff)) * width * height, 0)
            wire.request(surface, 1, words(buffer, 0, 0))
            wire.request(surface, 2, words(0, 0, width, height))
            callback = wire.new()
            wire.request(surface, 3, words(callback))
            wire.request(surface, 6)
            return callback

        def toplevel_event(opcode, payload):
            if opcode == 0:
                width, height, length = struct.unpack_from("=iiI", payload)
                states = integers(payload[12:12 + length])
                state.update(width=width or 200, height=height or 120,
                             fullscreen=2 in states, maximized=1 in states)
            elif opcode == 1:
                state["close"] += 1

        def surface_event(opcode, payload):
            if opcode == 0:
                wire.request(xdg, 4, payload)
                state["configures"] += 1
                if state["paint"]:
                    paint()

        wire.handlers[top] = toplevel_event
        wire.handlers[xdg] = surface_event
        wire.request(compositor, 0, words(surface))
        wire.request(shell, 2, words(xdg, surface))
        wire.request(xdg, 1, words(top))
        wire.request(top, 2, string("Flacy xdg lifecycle regression"))
        wire.request(top, 3, string("flacy-lifecycle-regression"))
        wire.request(decoration_manager, 1, words(decoration, top))
        wire.request(decoration, 1, words(2))  # request server-side decorations
        wire.request(surface, 6)
        wire.until(lambda: state["configures"] > 0)
        assert not command("windows"), "Unmapped initial toplevel appeared in the scene"
        assert capture() == before, "Unmapped initial toplevel left a decoration on screen"

        state["paint"] = True
        callback = paint()
        wire.until(lambda: wire.has(callback, 0) and len(command("windows")) == 1)
        window = command("windows")[0]
        command("focus", window["id"])
        command("zoom", 1)
        wire.until(lambda: command("windows")[0]["geometry"]["height"] == 152)
        node = command("windows")[0]["geometry"]
        camera = command("status")["camera"]
        header_x = node["x"] - camera["x"]
        header_y = node["y"] - camera["y"]
        command("input", "move", header_x + 200 - 48, header_y + 16)
        command("input", "button", "right", "down")
        command("input", "button", "right", "up")
        wire.roundtrip()
        assert not state["maximized"], "Right-click activated the maximize button"
        command("input", "button", "left", "down")
        wire.until(lambda: state["maximized"])
        command("input", "button", "left", "up")
        wire.roundtrip()
        command("status")  # maximizing an SSD must not reborrow its RefCell and panic
        wire.request(top, 10)  # unset_maximized
        wire.until(lambda: not state["maximized"] and state["width"] == 200)

        for zoom, expected in ((0.5, (2560, 1408)), (2.0, (640, 328))):
            command("zoom", zoom)
            prior_configures = state["configures"]
            wire.request(top, 9)  # set_maximized
            wire.until(lambda: state["maximized"] and state["configures"] > prior_configures)
            assert (state["width"], state["height"]) == expected, (zoom, state)
            wire.until(lambda: command("windows")[0]["geometry"]["width"] == expected[0])
            geometry = command("windows")[0]["geometry"]
            assert (geometry["width"] * zoom, geometry["height"] * zoom) == (1280, 720), geometry
            wire.request(top, 10)
            wire.until(lambda: not state["maximized"] and state["width"] == 200)
        command("zoom", 1)
        wire.request(top, 11, words(output))
        wire.until(lambda: state["fullscreen"])
        assert capture() != before, "Fullscreen client did not appear"
        state["paint"] = False
        prior_configures = state["configures"]
        wire.request(surface, 1, words(0, 0, 0))
        wire.request(surface, 6)
        wire.until(lambda: not command("windows"))
        assert command("status")["focused"] is None, "Unmapped client retained keyboard focus"
        assert capture() == before, "Unmapped live xdg window still owns the fullscreen output"

        # The same toplevel remaps after a new initial configure. Its old resource
        # remains alive while it is absent from the compositor's public scene.
        # xdg-shell discards the title/app_id as part of unmapping the toplevel.
        wire.request(top, 2, string("Flacy xdg lifecycle regression"))
        wire.request(top, 3, string("flacy-lifecycle-regression"))
        wire.request(surface, 6)
        wire.until(lambda: state["configures"] > prior_configures)
        assert not state["fullscreen"], "Remapping retained the old fullscreen state"
        state["paint"] = True
        callback = paint()
        wire.until(lambda: wire.has(callback, 0) and len(command("windows")) == 1)
        assert capture() != before, "Remapped xdg window remained invisible"
        assert command("windows")[0]["app_id"] == "flacy-lifecycle-regression"

        # Commit the resized buffer only after button release. The final configure
        # must still anchor the opposite corner using the new, zoomed geometry.
        remapped = command("windows")[0]
        command("focus", remapped["id"])
        command("zoom", 0.5)
        node = command("windows")[0]["geometry"]
        camera = command("status")["camera"]
        x = (node["x"] - camera["x"] + node["width"] / 2) * 0.5
        y = (node["y"] - camera["y"] + node["height"] / 2) * 0.5
        opposite = (node["x"] + node["width"], node["y"] + node["height"])
        command("input", "move", x, y)
        wire.events[pointer].clear()
        command("input", "button", "left", "down")
        wire.until(lambda: wire.has(pointer, 3))
        serial = next(integers(payload)[0] for op, payload in wire.events[pointer] if op == 3)
        wire.request(top, 6, words(seat, serial, 5))  # top-left resize
        wire.roundtrip()
        state["paint"] = False
        prior_configures = state["configures"]
        command("input", "move", x - 30, y - 20)
        wire.until(lambda: state["configures"] > prior_configures)
        prior_configures = state["configures"]
        command("input", "button", "left", "up")
        wire.until(lambda: state["configures"] > prior_configures)
        expected_size = (state["width"], state["height"])
        assert expected_size == (260, 160), expected_size
        state["paint"] = True
        callback = paint()
        wire.until(lambda: wire.has(callback, 0) and command("windows")[0]["geometry"]["width"] == 260)
        resized = command("windows")[0]["geometry"]
        assert (resized["x"] + resized["width"], resized["y"] + resized["height"]) == opposite, \
            ("Late final resize commit moved the opposite corner", node, resized)
        print("Xdg visibility, SSD buttons, scaled maximize, fullscreen remap and delayed resize commit passed", flush=True)
    finally:
        with contextlib.suppress(OSError, AssertionError):
            if decoration is not None:
                wire.request(decoration, 0)
            if top is not None:
                wire.request(top, 0)
                wire.request(xdg, 0)
                wire.request(surface, 0)
            for buffer in buffers:
                wire.request(buffer, 0)
            wire.roundtrip()
        wire.close()
        for descriptor in descriptors:
            os.close(descriptor)
