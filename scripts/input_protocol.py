"""Wayland input regressions against a private Flacy instance.

Uses the same tiny protocol transport as capture_protocol; no bindings or GUI
libraries are needed. Called by smoke-test.py with no other clients running.
"""
import os
import struct
import time

from capture_protocol import Wire, integers, string, words


def fixed(value):
    return round(value * 256)


def point(payload, offset):
    return tuple(value / 256 for value in struct.unpack_from("=ii", payload, offset))


def exercise(display, command):
    wire = Wire(display)
    fds = []
    try:
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        seat = wire.bind("wl_seat", 5)
        constraints = wire.bind("zwp_pointer_constraints_v1", 1)
        relative_manager = wire.bind("zwp_relative_pointer_manager_v1", 1)
        pointer, relative = wire.new(), wire.new()
        wire.request(seat, 0, words(pointer))
        wire.request(relative_manager, 1, words(relative, pointer))
        keyboard = wire.new()
        wire.request(seat, 1, words(keyboard))
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        focused = {"surface": None, "point": None, "buttons": []}

        def pointer_event(opcode, payload):
            if opcode == 0:
                focused["surface"] = integers(payload[:8])[1]
                focused["point"] = point(payload, 8)
            elif opcode == 1:
                focused["surface"] = None
            elif opcode == 2:
                focused["point"] = point(payload, 4)
            elif opcode == 3:
                focused["buttons"].append((focused["surface"], integers(payload)[2:]))

        wire.handlers[pointer] = pointer_event

        def window(app_id):
            buffer, fd = wire.shm_buffer(shm, 200, 120, 800, 0)
            surface, xdg, top = wire.new(), wire.new(), wire.new()
            fds.append(fd)
            os.pwrite(fd, bytes((0x60, 0x40, 0x20, 0xff)) * 200 * 120, 0)
            attached = False

            def configure(opcode, payload):
                nonlocal attached
                if opcode != 0:
                    return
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
            wire.request(top, 2, string(app_id))
            wire.request(top, 3, string(app_id))
            wire.request(surface, 6)
            wire.until(lambda: attached and any(
                w["app_id"] == app_id and w["geometry"]["width"] == 200
                and w["geometry"]["height"] == 120 for w in command("windows")
            ))
            node = next(w for w in command("windows") if w["app_id"] == app_id)
            return surface, node["id"]

        first_surface, first = window("flacy-input-one")
        second_surface, second = window("flacy-input-two")
        repeat_info = [integers(payload) for op, payload in wire.events[keyboard] if op == 5]
        assert repeat_info[-1] == (30, 300), ("Keyboard rate/delay reversed", repeat_info)
        for window_id, x in ((first, 100), (second, 400)):
            command("focus", window_id)
            node = command("scene")["windows"][str(window_id)]
            command("move", x - node["x"], 100 - node["y"])
        command("input", "move", 900, 500)
        command("zoom", 1)
        camera = command("status")["camera"]
        command("pan", -camera["x"], -camera["y"])
        command("input", "move", 150, 150)
        wire.roundtrip()
        assert focused["surface"] == first_surface, focused
        assert focused["point"] == (50, 50), focused

        # Moving the camera without pointer motion must update the actual client focus.
        command("pan", 300, 0)
        wire.roundtrip()
        assert focused["surface"] == second_surface, focused
        command("input", "button", "left", "down")
        command("input", "button", "left", "up")
        wire.roundtrip()
        assert focused["buttons"][-2:] == [
            (second_surface, (0x110, 1)), (second_surface, (0x110, 0))
        ], focused
        command("zoom", 0.5)
        wire.roundtrip()
        assert focused["surface"] == second_surface, focused
        assert focused["point"] == (50, 50), focused

        # Accelerated relative motion uses the same surface coordinates as
        # wl_pointer.motion; unaccelerated motion keeps device dimensions.
        for zoom in (0.5, 2):
            command("zoom", zoom)
            wire.roundtrip()
            before = focused["point"]
            relative_count = len(wire.events[relative])
            command("input", "relative", 6, -4)
            wire.roundtrip()
            expected = (6 / zoom, -4 / zoom)
            absolute_delta = tuple(b - a for a, b in zip(before, focused["point"]))
            samples = [payload for op, payload in wire.events[relative][relative_count:] if op == 0]
            assert len(samples) == 1, samples
            assert absolute_delta == expected, (zoom, absolute_delta, expected)
            assert point(samples[0], 8) == absolute_delta, (zoom, point(samples[0], 8), absolute_delta)
            assert point(samples[0], 16) == (6, -4), (zoom, point(samples[0], 16))
            command("input", "relative", -6, 4)
            wire.roundtrip()
            assert focused["point"] == before, focused
        command("zoom", 0.5)
        wire.roundtrip()

        # A constraint region is expressed in surface pixels, including when zoomed.
        region, locked = wire.new(), wire.new()
        wire.request(compositor, 1, words(region))
        wire.request(region, 1, words(60, 60, 20, 20))
        wire.request(constraints, 1, words(locked, second_surface, pointer, region, 2))
        wire.roundtrip()
        assert not wire.has(locked, 0), "pointer outside lock region activated lock"
        command("input", "relative", 7, 7)
        wire.until(lambda: wire.has(locked, 0))
        assert focused["point"] == (64, 64), focused
        motions = sum(op == 2 for op, _ in wire.events[pointer])
        command("input", "relative", 20, -5)
        wire.roundtrip()
        deltas = [point(payload, 8) for op, payload in wire.events[relative] if op == 0]
        assert deltas[-1] == (40, -10), deltas
        assert point(wire.events[relative][-1][1], 16) == (20, -5)
        assert sum(op == 2 for op, _ in wire.events[pointer]) == motions, "locked pointer moved"
        command("input", "move", 950, 600)
        wire.roundtrip()
        assert sum(op == 2 for op, _ in wire.events[pointer]) == motions, "absolute move bypassed lock"
        wire.request(locked, 0)
        wire.roundtrip()

        confined = wire.new()
        wire.request(constraints, 2, words(confined, second_surface, pointer, region, 2))
        wire.until(lambda: wire.has(confined, 0))
        command("input", "relative", 20, 0)
        wire.roundtrip()
        assert focused["point"] == (64, 64), "confinement failed at half zoom"
        command("input", "relative", 3, 0)
        wire.roundtrip()
        assert focused["point"] == (70, 64), focused
        wire.request(confined, 0)
        wire.request(region, 0)
        wire.roundtrip()

        # Locked relative events retain surface dimensions when magnified too.
        command("zoom", 2)
        wire.roundtrip()
        locked = wire.new()
        wire.request(constraints, 1, words(locked, second_surface, pointer, 0, 2))
        wire.until(lambda: wire.has(locked, 0))
        motions = sum(op == 2 for op, _ in wire.events[pointer])
        command("input", "relative", 20, -5)
        wire.roundtrip()
        deltas = [point(payload, 8) for op, payload in wire.events[relative] if op == 0]
        assert deltas[-1] == (10, -2.5), deltas
        assert point(wire.events[relative][-1][1], 16) == (20, -5)
        assert sum(op == 2 for op, _ in wire.events[pointer]) == motions, "magnified locked pointer moved"
        wire.request(locked, 0)
        wire.roundtrip()
        print("Pointer focus, zoomed relative coordinates, scaled constraints and locked input passed", flush=True)

        # This exercises the real seat XKB map, independently of text injection's
        # temporary keymap. wl_keyboard.modifiers reports the active layout group.
        def keyboard_group():
            return [integers(payload)[4] for op, payload in wire.events[keyboard] if op == 4][-1]

        def switch_layout():
            command("input", "key", "Alt_L", "down")
            command("input", "key", "Shift_L", "down")
            command("input", "key", "Shift_L", "up")
            command("input", "key", "Alt_L", "up")
            wire.roundtrip()

        original_group = keyboard_group()
        assert original_group == 0, original_group
        switch_layout()
        assert keyboard_group() == 1, "Alt+Shift did not switch to ru"
        switch_layout()
        assert keyboard_group() == original_group, "Alt+Shift did not restore us"
        print("Real XKB us/ru switching with Alt+Shift passed", flush=True)

        # IPC key injection deliberately bypasses shortcuts. A real virtual
        # keyboard exercises the compositor's physical-key shortcut path.
        virtual_manager = wire.bind("zwp_virtual_keyboard_manager_v1", 1)
        inhibit_manager = wire.bind("zwp_keyboard_shortcuts_inhibit_manager_v1", 1)
        virtual_keyboard = wire.new()
        wire.request(virtual_manager, 0, words(seat, virtual_keyboard))
        keymap = b"""xkb_keymap {
            xkb_keycodes { include "evdev+aliases(qwerty)" };
            xkb_types { include "complete" };
            xkb_compat { include "complete" };
            xkb_symbols { include "pc+us+ru:2+inet(evdev)+group(alt_shift_toggle)" };
        };\0"""
        keymap_fd = os.memfd_create("flacy-shortcuts-keymap", os.MFD_CLOEXEC)
        fds.append(keymap_fd)
        os.write(keymap_fd, keymap)
        wire.request(virtual_keyboard, 0, words(1, len(keymap)), (keymap_fd,))
        wire.roundtrip()

        def focus_first_hover_second():
            command("zoom", 1)
            command("focus", first)
            camera = command("status")["camera"]
            node = command("scene")["windows"][str(second)]
            command("input", "move", node["x"] - camera["x"] + 50,
                    node["y"] - camera["y"] + 50)
            # focus-follows-mouse selects the second window; explicitly put
            # keyboard focus back without moving the pointer or camera.
            command("focus", first)
            wire.roundtrip()
            assert command("status")["focused"] == first
            assert focused["surface"] == second_surface, focused
            latest_enter = [integers(payload[:8])[1]
                            for op, payload in wire.events[keyboard] if op == 1][-1]
            assert latest_enter == first_surface, latest_enter

        def zoom_shortcut():
            event_start = len(wire.events[keyboard])
            timestamp = int(time.monotonic() * 1000) & 0xffffffff
            # Linux input keycodes: KEY_LEFTMETA=125, KEY_EQUAL=13.
            for key, state in ((125, 1), (13, 1), (13, 0), (125, 0)):
                wire.request(virtual_keyboard, 1, words(timestamp, key, state))
            wire.roundtrip()
            return [integers(payload)[2:] for op, payload in wire.events[keyboard][event_start:]
                    if op == 3 and integers(payload)[2] == 13]

        focus_first_hover_second()
        assert zoom_shortcut() == [], "unhandled baseline shortcut reached the client"
        assert command("status")["camera"]["zoom"] > 1, "virtual keyboard did not trigger zoom"

        focus_first_hover_second()
        inhibitor = wire.new()
        wire.request(inhibit_manager, 1, words(inhibitor, first_surface, seat))
        wire.until(lambda: wire.has(inhibitor, 0))
        assert zoom_shortcut() == [(13, 1), (13, 0)], "focused client did not receive inhibited keys"
        assert command("status")["camera"]["zoom"] == 1, "focused window's inhibitor was ignored"
        assert command("status")["focused"] == first
        wire.request(inhibitor, 0)
        wire.roundtrip()

        focus_first_hover_second()
        inhibitor = wire.new()
        wire.request(inhibit_manager, 1, words(inhibitor, second_surface, seat))
        wire.until(lambda: wire.has(inhibitor, 0))
        assert zoom_shortcut() == [], "hovered window incorrectly inhibited the focused client's shortcut"
        assert command("status")["camera"]["zoom"] > 1, "hovered window blocked compositor zoom"
        assert command("status")["focused"] == first
        wire.request(inhibitor, 0)
        wire.request(virtual_keyboard, 3)
        wire.roundtrip()
        command("reload")  # Restore the configured seat keymap after virtual-keyboard input.
        wire.roundtrip()
        print("Keyboard shortcuts inhibition follows keyboard focus independently of pointer hover passed", flush=True)
    finally:
        wire.close()
        for fd in fds:
            os.close(fd)
