"""Check xdg popup bounds in native parent coordinates at different camera scales."""
import contextlib
import os
import struct

from capture_protocol import Wire, integers, string, words


def exercise(display, command):
    wire = Wire(display)
    descriptors, buffers, popups = [], [], []
    surface = xdg = top = decoration = None
    try:
        wire.until(lambda: not command("windows"))
        command("theme", "minimal")
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        output = wire.bind("wl_output", 3)
        decoration_manager = wire.bind("zxdg_decoration_manager_v1", 1)
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        surface, xdg, top, decoration = wire.new(), wire.new(), wire.new(), wire.new()
        state = {"width": 200, "height": 120, "maximized": False,
                 "fullscreen": False, "configures": 0}

        def paint(target, width, height):
            buffer, descriptor = wire.shm_buffer(shm, width, height, width * 4, 0)
            descriptors.append(descriptor)
            buffers.append(buffer)
            os.pwrite(descriptor, bytes((0x20, 0x60, 0x90, 0xff)) * width * height, 0)
            wire.request(target, 1, words(buffer, 0, 0))
            wire.request(target, 2, words(0, 0, width, height))
            wire.request(target, 6)

        def toplevel_event(opcode, payload):
            if opcode == 0:
                width, height, length = struct.unpack_from("=iiI", payload)
                states = integers(payload[12:12 + length])
                state.update(width=width or 200, height=height or 120,
                             maximized=1 in states, fullscreen=2 in states)

        def surface_event(opcode, payload):
            if opcode == 0:
                wire.request(xdg, 4, payload)
                paint(surface, state["width"], state["height"])
                state["configures"] += 1

        wire.handlers[top] = toplevel_event
        wire.handlers[xdg] = surface_event
        wire.request(compositor, 0, words(surface))
        wire.request(shell, 2, words(xdg, surface))
        wire.request(xdg, 1, words(top))
        wire.request(top, 2, string("Flacy popup bounds regression"))
        wire.request(top, 3, string("flacy-popup-regression"))
        wire.request(decoration_manager, 1, words(decoration, top))
        wire.request(decoration, 1, words(2))
        wire.request(surface, 6)
        wire.until(lambda: state["configures"] and len(command("windows")) == 1)
        window_id = command("windows")[0]["id"]
        command("focus", window_id)
        command("input", "move", 200, 200)

        def create_popup(parent_xdg, size, anchor):
            popup_surface, popup_xdg, popup, positioner = (wire.new() for _ in range(4))
            configured = {"geometry": None, "acked": False}

            def popup_event(opcode, payload):
                if opcode == 0:
                    configured["geometry"] = struct.unpack("=iiii", payload)

            def popup_surface_event(opcode, payload):
                if opcode == 0:
                    wire.request(popup_xdg, 4, payload)
                    paint(popup_surface, *size)
                    configured["acked"] = True

            wire.handlers[popup] = popup_event
            wire.handlers[popup_xdg] = popup_surface_event
            wire.request(compositor, 0, words(popup_surface))
            wire.request(shell, 2, words(popup_xdg, popup_surface))
            wire.request(shell, 1, words(positioner))
            wire.request(positioner, 1, words(*size))
            wire.request(positioner, 2, words(*anchor, 1, 1))
            wire.request(positioner, 3, words(8))  # bottom_right anchor
            wire.request(positioner, 4, words(8))  # bottom_right gravity
            wire.request(positioner, 5, words(3))  # slide_x | slide_y
            wire.request(popup_xdg, 2, words(popup, parent_xdg, positioner))
            wire.request(positioner, 0)
            wire.request(popup_surface, 6)
            popups.append((popup, popup_xdg, popup_surface))
            wire.until(lambda: configured["acked"])
            wire.roundtrip()
            return popup_xdg, configured["geometry"]

        def destroy_popups():
            while popups:
                popup, popup_xdg, popup_surface = popups.pop()
                wire.request(popup, 0)
                wire.request(popup_xdg, 0)
                wire.request(popup_surface, 0)
            wire.roundtrip()

        for zoom, expected_size in ((0.5, (2560, 1408)), (2.0, (640, 328))):
            command("zoom", zoom)
            previous = state["configures"]
            wire.request(top, 9)
            wire.until(lambda: state["maximized"] and state["configures"] > previous)
            assert (state["width"], state["height"]) == expected_size, (zoom, state)
            wire.until(lambda: command("windows")[0]["geometry"]["width"] == expected_size[0])
            width, height = expected_size
            parent_xdg, geometry = create_popup(xdg, (100, 80), (width - 20, height - 10))
            assert geometry == (width - 100, height - 80, 100, 80), (zoom, geometry)
            _, nested = create_popup(parent_xdg, (60, 40), (80, 60))
            assert nested == (40, 40, 60, 40), (zoom, geometry, nested)
            destroy_popups()
            previous = state["configures"]
            wire.request(top, 10)
            wire.until(lambda: not state["maximized"] and state["configures"] > previous)

        # Fullscreen popups use the output's rendered origin even when the
        # original canvas window is far outside every output.
        node = command("scene")["windows"][str(window_id)]
        command("move", 100000 - node["x"], 100000 - node["y"])
        previous = state["configures"]
        wire.request(top, 11, words(output))
        wire.until(lambda: state["fullscreen"] and state["configures"] > previous)
        assert (state["width"], state["height"]) == (1280, 720), state
        _, geometry = create_popup(xdg, (100, 80), (1260, 710))
        assert geometry == (1180, 640, 100, 80), geometry
        destroy_popups()
        command("zoom", 1)
        print("Popup bounds at zoom 0.5/2, SSD, nested parents and offscreen fullscreen passed", flush=True)
    finally:
        with contextlib.suppress(OSError, AssertionError):
            while popups:
                popup, popup_xdg, popup_surface = popups.pop()
                wire.request(popup, 0)
                wire.request(popup_xdg, 0)
                wire.request(popup_surface, 0)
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
