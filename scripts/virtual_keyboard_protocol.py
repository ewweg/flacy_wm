#!/usr/bin/env python3
"""Exercise keymaps, modifiers and overlapping keys from real virtual keyboards."""
import array
import contextlib
from collections import deque
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import tempfile
import time

from capture_protocol import Wire, integers, string, words

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "macros"))
from flacy_macro import Desktop


class KeyboardWire(Wire):
    """Keep keymap descriptors so the test observes what clients actually receive."""
    def __init__(self, display):
        self.descriptors = deque()
        self.keyboard = None
        self.keymap = None
        self.modifiers = None
        self.keys = []
        self.ime_grab = None
        self.ime_keys = []
        super().__init__(display)

    def pump(self, timeout=0.1):
        if not select.select([self.connection], [], [], max(0, timeout))[0]:
            return
        data, ancillary, flags, _ = self.connection.recvmsg(65536, socket.CMSG_SPACE(32 * 4))
        for level, kind, contents in ancillary:
            if level == socket.SOL_SOCKET and kind == socket.SCM_RIGHTS:
                descriptors = array.array("i")
                descriptors.frombytes(contents[:len(contents) - len(contents) % descriptors.itemsize])
                self.descriptors.extend(descriptors)
        assert not flags & socket.MSG_CTRUNC, "truncated keymap descriptors"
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
            if target == self.keyboard or target == self.ime_grab:
                if opcode == 0:
                    fmt, length = integers(payload)
                    assert fmt == 1 and self.descriptors
                    descriptor = self.descriptors.popleft()
                    try:
                        keymap = os.pread(descriptor, length, 0).rstrip(b"\0").decode()
                    finally:
                        os.close(descriptor)
                    if target == self.keyboard:
                        self.keymap = keymap
                elif opcode == 4:
                    self.modifiers = integers(payload)[1:]
                elif opcode == 3:
                    if target == self.keyboard:
                        self.keys.append((integers(payload)[2:], self.keymap, self.modifiers))
                elif opcode == 1 and target == self.ime_grab:
                    self.ime_keys.append(integers(payload)[2:])
            self.events.setdefault(target, []).append((opcode, payload))
            if target in self.handlers:
                self.handlers[target](opcode, payload)

    def close(self):
        super().close()
        while self.descriptors:
            os.close(self.descriptors.popleft())


def exercise(display, command):
    wire = KeyboardWire(display)
    descriptors = []
    keyboards = set()
    surface = xdg = top = buffer = None
    try:
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        seat = wire.bind("wl_seat", 5)
        manager = wire.bind("zwp_virtual_keyboard_manager_v1", 1)
        wire.keyboard = wire.new()
        wire.request(seat, 1, words(wire.keyboard))
        wire.roundtrip()
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        buffer, descriptor = wire.shm_buffer(shm, 200, 120, 800, 0)
        descriptors.append(descriptor)
        os.pwrite(descriptor, bytes((0x20, 0x40, 0x60, 0xff)) * 200 * 120, 0)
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
        wire.request(top, 3, string("flacy-virtual-keyboard-test"))
        wire.request(surface, 6)
        wire.until(lambda: attached and any(window["app_id"] == "flacy-virtual-keyboard-test"
                                           for window in command("windows")))
        window = next(window for window in command("windows")
                      if window["app_id"] == "flacy-virtual-keyboard-test")
        command("focus", window["id"])
        command("reload")
        wire.roundtrip()
        native_map = wire.keymap
        assert native_map and wire.modifiers == (0, 0, 0, 0), wire.modifiers

        def native_key(name, state):
            command("input", "key", name, state)
            wire.roundtrip()

        def native_tap(name):
            native_key(name, "down")
            native_key(name, "up")

        def virtual_keyboard(label, symbol=None, keymap_text=None, no_keymap=False):
            keyboard = wire.new()
            keyboards.add(keyboard)
            wire.request(manager, 0, words(seat, keyboard))
            if no_keymap:
                descriptor = os.memfd_create(label, os.MFD_CLOEXEC)
                descriptors.append(descriptor)
                wire.request(keyboard, 0, words(0, 0), (descriptor,))
                wire.roundtrip()
                return keyboard
            if keymap_text is None:
                keymap_text = f'''xkb_keymap {{
                    xkb_keycodes {{ include "evdev+aliases(qwerty)" }};
                    xkb_types {{ include "complete" }};
                    xkb_compat {{ include "complete" }};
                    xkb_symbols "{label}" {{
                        include "pc+us+ru:2+inet(evdev)+group(alt_shift_toggle)"
                        key <AC01> {{ [ {symbol} ] }};
                    }};
                }};'''
            keymap = (keymap_text + "\0").encode()
            descriptor = os.memfd_create(label, os.MFD_CLOEXEC)
            descriptors.append(descriptor)
            os.write(descriptor, keymap)
            wire.request(keyboard, 0, words(1, len(keymap)), (descriptor,))
            wire.roundtrip()
            return keyboard

        def virtual_key(keyboard, key, state):
            timestamp = int(time.monotonic() * 1000) & 0xffffffff
            wire.request(keyboard, 1, words(timestamp, key, state))
            wire.roundtrip()

        def virtual_tap(keyboard, label):
            start = len(wire.keys)
            virtual_key(keyboard, 30, 1)  # KEY_A
            virtual_key(keyboard, 30, 0)
            events = wire.keys[start:]
            assert [event[0] for event in events] == [(30, 1), (30, 0)], events
            assert all(label in event[1] for event in events), "key used another device's map"
            return events

        # A locked layout, NumLock and a genuinely held physical Shift must all
        # survive switching through a client-owned keymap.
        native_key("Alt_L", "down")
        native_key("Shift_L", "down")
        native_key("Shift_L", "up")
        native_key("Alt_L", "up")
        assert wire.modifiers[3] == 1, wire.modifiers
        native_tap("Num_Lock")
        native_modifiers = wire.modifiers
        assert native_modifiers[2], "NumLock did not lock"
        native_key("Shift_L", "down")
        assert wire.modifiers[0] & 1
        first = virtual_keyboard("flacy-virtual-one", "x")
        assert wire.keymap == native_map, "publishing a virtual keymap changed the seat"
        assert wire.modifiers[0] & 1 and wire.modifiers[3] == 1
        virtual_tap(first, "flacy-virtual-one")
        native_key("Shift_L", "up")
        assert wire.keymap == native_map, "physical key did not restore configured keymap"
        assert wire.modifiers == native_modifiers, (wire.modifiers, native_modifiers)
        print("Virtual keymap publication is inert; native layout, locks and held keys survive", flush=True)

        # A keymap with identical contents still has independent virtual modifier
        # masks. Its teardown or the next physical key must restore native state.
        same_map = virtual_keyboard("flacy-same-map", keymap_text=native_map)
        native_key("Shift_L", "down")
        held_modifiers = wire.modifiers
        assert held_modifiers[0] & 1, held_modifiers
        wire.request(same_map, 2, words(0, 0, 0, 0))
        wire.roundtrip()
        assert wire.modifiers == (0, 0, 0, 0), wire.modifiers
        native_tap("Return")
        assert wire.modifiers == held_modifiers, (wire.modifiers, held_modifiers)
        wire.request(same_map, 2, words(0, 0, 0, 0))
        wire.roundtrip()
        wire.request(same_map, 3)
        keyboards.remove(same_map)
        wire.roundtrip()
        assert wire.modifiers == held_modifiers, (wire.modifiers, held_modifiers)
        native_key("Shift_L", "up")
        assert wire.modifiers == native_modifiers, (wire.modifiers, native_modifiers)
        print("Identical virtual keymaps keep modifier masks separate from physical input", flush=True)

        # no_keymap also has an independent modifier source, despite using the
        # currently active map. Explicit masks must disappear on restore/destroy.
        no_map = virtual_keyboard("flacy-no-keymap", no_keymap=True)
        for destroy in (False, True):
            wire.request(no_map, 2, words(4, 0, 0, 0))
            wire.roundtrip()
            assert wire.modifiers == (4, 0, 0, 0), wire.modifiers
            if destroy:
                wire.request(no_map, 3)
                keyboards.remove(no_map)
                wire.roundtrip()
            else:
                native_tap("Return")
            assert wire.keymap == native_map and wire.modifiers == native_modifiers, \
                (wire.keymap == native_map, wire.modifiers, native_modifiers)
        print("no_keymap devices restore native modifiers after input and teardown", flush=True)

        # Explicit modifier masks without a corresponding held key must survive
        # alternating virtual maps, but must not leak into the physical map.
        wire.request(first, 2, words(4, 0, 0, 0))  # Control, no key held.
        wire.roundtrip()
        assert virtual_tap(first, "flacy-virtual-one")[-1][2] == (4, 0, 0, 0)
        native_tap("Return")
        assert wire.keymap == native_map and wire.modifiers == native_modifiers
        second = virtual_keyboard("flacy-virtual-two", "y")
        assert wire.keymap == native_map, "second virtual keyboard changed physical map"
        wire.request(second, 2, words(0, 0, 2, 1))  # CapsLock and Russian group.
        wire.roundtrip()
        assert virtual_tap(second, "flacy-virtual-two")[-1][2] == (0, 0, 2, 1)
        assert virtual_tap(first, "flacy-virtual-one")[-1][2] == (4, 0, 0, 0)
        assert virtual_tap(second, "flacy-virtual-two")[-1][2] == (0, 0, 2, 1)
        print("Alternating virtual keyboards use their own maps and modifier state", flush=True)

        # The last release wins across input sources. A virtual Shift release
        # must not release an identical physical Shift that remains held.
        native_key("Shift_L", "down")
        start = len(wire.keys)
        virtual_key(first, 42, 1)  # KEY_LEFTSHIFT
        virtual_key(first, 42, 0)
        assert not any(event[0] == (42, 0) for event in wire.keys[start:]), \
            "virtual source released a physically held key"
        wire.request(first, 3)
        keyboards.remove(first)
        wire.roundtrip()
        assert wire.keymap == native_map, "destroyed virtual keyboard left its keymap installed"
        assert wire.modifiers[0] & 1 and wire.modifiers[2:] == native_modifiers[2:]
        native_key("Shift_L", "up")
        assert wire.modifiers == native_modifiers
        print("Virtual teardown restores native map without releasing another source's key", flush=True)

        third = virtual_keyboard("flacy-disconnected-held-key", "z")
        start = len(wire.keys)
        virtual_key(third, 42, 1)  # Hold Shift until the virtual device disappears.
        assert wire.modifiers[0] & 1
        wire.request(third, 3)
        keyboards.remove(third)
        wire.roundtrip()
        events = [event[0] for event in wire.keys[start:]]
        assert events == [(42, 1), (42, 0)], events
        assert wire.modifiers == native_modifiers, (wire.modifiers, native_modifiers)
        print("Removing a virtual device releases its held key and restores native modifiers", flush=True)

        # An identical reload preserves the native XKB state. A surviving
        # virtual device must still activate its own map and restore that state.
        virtual_tap(second, "flacy-virtual-two")
        command("reload")
        wire.roundtrip()
        assert wire.keymap == native_map and wire.modifiers == native_modifiers, \
            (wire.keymap == native_map, wire.modifiers, native_modifiers)
        assert virtual_tap(second, "flacy-virtual-two")[-1][2] == (0, 0, 2, 1)
        wire.request(second, 3)
        keyboards.remove(second)
        wire.roundtrip()
        assert wire.keymap == native_map and wire.modifiers == native_modifiers, \
            (wire.keymap == native_map, wire.modifiers, native_modifiers)
        print("Reload and virtual teardown preserve the configured keyboard", flush=True)

        # Real IMEs echo unhandled native keys through their own virtual
        # keyboard. Echoes must reach the client without swallowing the native
        # release or re-entering the input-method grab.
        input_methods = wire.bind("zwp_input_method_manager_v2", 1)
        input_method = wire.new()
        wire.request(input_methods, 0, words(seat, input_method))
        wire.ime_grab = wire.new()
        wire.request(input_method, 5, words(wire.ime_grab))
        wire.roundtrip()
        echo = virtual_keyboard("flacy-input-method-echo", keymap_text=native_map)
        for _ in range(2):
            client_start, ime_start = len(wire.keys), len(wire.ime_keys)
            native_key("Return", "down")
            assert wire.ime_keys[ime_start:] == [(28, 1)], wire.ime_keys[ime_start:]
            assert len(wire.keys) == client_start, "native key escaped the IME grab"
            virtual_key(echo, 28, 1)
            assert [event[0] for event in wire.keys[client_start:]] == [(28, 1)]
            assert wire.ime_keys[ime_start:] == [(28, 1)], "echo fed back into IME"
            native_key("Return", "up")
            assert wire.ime_keys[ime_start:] == [(28, 1), (28, 0)], wire.ime_keys[ime_start:]
            virtual_key(echo, 28, 0)
            assert [event[0] for event in wire.keys[client_start:]] == [(28, 1), (28, 0)]
            assert wire.ime_keys[ime_start:] == [(28, 1), (28, 0)], "release fed back into IME"

        # The IME can process its queue after the physical key is released.
        # A delayed echoed press must not absorb the next native keystroke.
        client_start, ime_start = len(wire.keys), len(wire.ime_keys)
        native_tap("Return")
        virtual_key(echo, 28, 1)
        native_key("Return", "down")
        assert wire.ime_keys[ime_start:] == [(28, 1), (28, 0), (28, 1)]
        virtual_key(echo, 28, 0)
        virtual_key(echo, 28, 1)
        native_key("Return", "up")
        virtual_key(echo, 28, 0)
        assert wire.ime_keys[ime_start:] == [(28, 1), (28, 0), (28, 1), (28, 0)]
        assert [event[0] for event in wire.keys[client_start:]] == \
            [(28, 1), (28, 0), (28, 1), (28, 0)]
        # If the IME lets go of the grab before releasing its echo, the release
        # still belongs to that forwarded press.
        native_key("Return", "down")
        virtual_key(echo, 28, 1)
        native_key("Return", "up")
        wire.request(wire.ime_grab, 0)
        wire.roundtrip()
        client_start = len(wire.keys)
        virtual_key(echo, 28, 0)
        assert [event[0] for event in wire.keys[client_start:]] == [(28, 0)]

        # If the grab disappears with both native and echoed keys held, either
        # release order must send exactly one client release.
        for native_first in (False, True):
            wire.ime_grab = wire.new()
            wire.request(input_method, 5, words(wire.ime_grab))
            wire.roundtrip()
            client_start = len(wire.keys)
            native_key("Return", "down")
            virtual_key(echo, 28, 1)
            wire.request(wire.ime_grab, 0)
            wire.roundtrip()
            if native_first:
                native_key("Return", "up")
                virtual_key(echo, 28, 0)
            else:
                virtual_key(echo, 28, 0)
                native_key("Return", "up")
            assert [event[0] for event in wire.keys[client_start:]] == [(28, 1), (28, 0)]
        wire.ime_grab = wire.new()
        wire.request(input_method, 5, words(wire.ime_grab))
        wire.roundtrip()
        client_start = len(wire.keys)
        virtual_key(echo, 30, 1)  # A synthetic key without a native press.
        wire.request(echo, 3)
        keyboards.remove(echo)
        wire.roundtrip()
        assert [event[0] for event in wire.keys[client_start:]] == [(30, 1), (30, 0)]
        wire.request(wire.ime_grab, 0)
        wire.request(input_method, 6)
        wire.request(input_methods, 1)
        wire.roundtrip()
        assert wire.modifiers == native_modifiers, (wire.modifiers, native_modifiers)
        print("Input-method echoes forward both phases without swallowing native releases", flush=True)
    finally:
        with contextlib.suppress(OSError, AssertionError):
            for keyboard in keyboards:
                wire.request(keyboard, 3)
            if top is not None:
                wire.request(top, 0)
                wire.request(xdg, 0)
                wire.request(surface, 0)
            if buffer is not None:
                wire.request(buffer, 0)
            wire.roundtrip()
        wire.close()
        for descriptor in descriptors:
            os.close(descriptor)


def main():
    binary = Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy")).resolve()
    with tempfile.TemporaryDirectory(prefix="flacy-virtual-keyboard-") as temporary:
        directory = Path(temporary)
        runtime = directory / "runtime"
        runtime.mkdir(mode=0o700)
        config = directory / "config.toml"
        config.write_text("[headless]\nwidth = 320\nheight = 240\n")
        environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
        environment.pop("WAYLAND_SOCKET", None)
        with (directory / "log").open("w+") as log:
            process = subprocess.Popen([str(binary), "--config", str(config), "run",
                                        "--backend", "headless", "--isolated"],
                                       env=environment, stdout=log, stderr=log)
            try:
                socket_path = runtime / "flacy-main.sock"
                deadline = time.monotonic() + 20
                while not socket_path.exists():
                    assert process.poll() is None, "compositor exited during startup"
                    assert time.monotonic() < deadline, "compositor did not start"
                    time.sleep(.02)
                desktop = Desktop(socket_path)
                exercise(desktop.environment["WAYLAND_DISPLAY"], desktop.command)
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
    print("Virtual keyboard protocol regression passed", flush=True)


if __name__ == "__main__":
    main()
