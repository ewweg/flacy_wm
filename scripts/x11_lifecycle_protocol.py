#!/usr/bin/env python3
"""Exercise X11 geometry, pre-map EWMH state and focus on a private XWayland."""
import ctypes
import ctypes.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


class ClientMessageData(ctypes.Union):
    _fields_ = [("bytes", ctypes.c_char * 20), ("shorts", ctypes.c_short * 10),
                ("longs", ctypes.c_long * 5)]


class ClientMessage(ctypes.Structure):
    _fields_ = [("type", ctypes.c_int), ("serial", ctypes.c_ulong),
                ("send_event", ctypes.c_int), ("display", ctypes.c_void_p),
                ("window", ctypes.c_ulong), ("message_type", ctypes.c_ulong),
                ("format", ctypes.c_int), ("data", ClientMessageData)]


class Event(ctypes.Union):
    _fields_ = [("client", ClientMessage), ("padding", ctypes.c_long * 24)]


class X11:
    def __init__(self, display):
        self.lib = ctypes.CDLL(ctypes.util.find_library("X11") or "libX11.so.6")
        signatures = {
            "XOpenDisplay": (ctypes.c_void_p, [ctypes.c_char_p]),
            "XCloseDisplay": (ctypes.c_int, [ctypes.c_void_p]),
            "XDefaultRootWindow": (ctypes.c_ulong, [ctypes.c_void_p]),
            "XInternAtom": (ctypes.c_ulong, [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]),
            "XCreateSimpleWindow": (ctypes.c_ulong, [ctypes.c_void_p, ctypes.c_ulong,
                ctypes.c_int, ctypes.c_int, ctypes.c_uint, ctypes.c_uint,
                ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong]),
            "XStoreName": (ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p]),
            "XChangeProperty": (ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong,
                ctypes.c_ulong, ctypes.c_ulong, ctypes.c_int, ctypes.c_int,
                ctypes.c_void_p, ctypes.c_int]),
            "XMapWindow": (ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong]),
            "XUnmapWindow": (ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong]),
            "XDestroyWindow": (ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong]),
            "XResizeWindow": (ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong,
                ctypes.c_uint, ctypes.c_uint]),
            "XSync": (ctypes.c_int, [ctypes.c_void_p, ctypes.c_int]),
            "XSendEvent": (ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong,
                ctypes.c_int, ctypes.c_long, ctypes.POINTER(Event)]),
            "XGetGeometry": (ctypes.c_int, [ctypes.c_void_p, ctypes.c_ulong,
                ctypes.POINTER(ctypes.c_ulong), ctypes.POINTER(ctypes.c_int),
                ctypes.POINTER(ctypes.c_int), ctypes.POINTER(ctypes.c_uint),
                ctypes.POINTER(ctypes.c_uint), ctypes.POINTER(ctypes.c_uint),
                ctypes.POINTER(ctypes.c_uint)]),
        }
        for name, (result, arguments) in signatures.items():
            function = getattr(self.lib, name)
            function.restype, function.argtypes = result, arguments
        self.display = self.lib.XOpenDisplay(display.encode())
        assert self.display, f"Could not open private XWayland {display}"
        self.root = self.lib.XDefaultRootWindow(self.display)
        self.windows = set()

    def atom(self, name):
        return self.lib.XInternAtom(self.display, name.encode(), 0)

    def sync(self):
        self.lib.XSync(self.display, 0)

    def create(self, title, states=()):
        window = self.lib.XCreateSimpleWindow(self.display, self.root, 40, 30,
                                             220, 140, 0, 0, 0x5090c0)
        self.windows.add(window)
        self.lib.XStoreName(self.display, window, title.encode())
        # Request client decorations so native size equals the scene size.
        hints = (ctypes.c_ulong * 5)(2, 0, 0, 0, 0)
        motif = self.atom("_MOTIF_WM_HINTS")
        self.lib.XChangeProperty(self.display, window, motif, motif, 32, 0, hints, 5)
        if states:
            atoms = (ctypes.c_ulong * len(states))(*(self.atom(state) for state in states))
            self.lib.XChangeProperty(self.display, window, self.atom("_NET_WM_STATE"),
                                     self.atom("ATOM"), 32, 0, atoms, len(atoms))
        self.lib.XMapWindow(self.display, window)
        self.sync()
        return window

    def size(self, window):
        root = ctypes.c_ulong()
        x, y = ctypes.c_int(), ctypes.c_int()
        width, height, border, depth = (ctypes.c_uint() for _ in range(4))
        assert self.lib.XGetGeometry(self.display, window, ctypes.byref(root),
                                    ctypes.byref(x), ctypes.byref(y), ctypes.byref(width),
                                    ctypes.byref(height), ctypes.byref(border), ctypes.byref(depth))
        return width.value, height.value

    def remove_state(self, window, *states):
        event = Event()
        event.client.type = 33  # ClientMessage
        event.client.display = self.display
        event.client.window = window
        event.client.message_type = self.atom("_NET_WM_STATE")
        event.client.format = 32
        event.client.data.longs[0] = 0  # _NET_WM_STATE_REMOVE
        for index, state in enumerate(states, 1):
            event.client.data.longs[index] = self.atom(state)
        event.client.data.longs[3] = 1  # source: application
        assert self.lib.XSendEvent(self.display, self.root, 0, (1 << 19) | (1 << 20),
                                  ctypes.byref(event))
        self.sync()

    def destroy(self, window):
        self.lib.XDestroyWindow(self.display, window)
        self.windows.remove(window)
        self.sync()

    def close(self):
        for window in tuple(self.windows):
            self.destroy(window)
        self.lib.XCloseDisplay(self.display)


def wait(predicate, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(.02)
    raise AssertionError("Timed out waiting for X11 lifecycle state")


def exercise(display, command):
    """Only manipulate windows on the compositor's own XWayland connection."""
    wait(lambda: not command("windows"))
    status = wait(lambda: command("status") if command("status")["display"] is not None else None)
    x11 = X11(f":{status['display']}")

    def scene(window_id):
        return command("scene")["windows"][str(window_id)]

    def mapped(title):
        return wait(lambda: next((window for window in command("windows")
                                 if window["title"] == title), None))

    def no_keyboard_focus():
        assert command("status")["focused"] is None
        try:
            command("input", "text", "x")
        except RuntimeError as error:
            assert "no focused window" in str(error), str(error)
        else:
            raise AssertionError("Unmapped X11 window retained keyboard focus")

    def at_output_origin(window_id, zoom):
        node = scene(window_id)
        camera = command("status")["camera"]
        assert abs((node["x"] - camera["x"]) * zoom) < 1, (node, camera)
        assert abs((node["y"] - camera["y"]) * zoom) < 1, (node, camera)

    try:
        title = f"Flacy-X11-geometry-{os.getpid()}"
        window = x11.create(title)
        window_id = mapped(title)["id"]
        command("focus", window_id)
        command("input", "move", 200, 200)
        for index, zoom in enumerate((.5, 2)):
            command("zoom", zoom)
            command("pan", 37, 19)
            command("move", 123, -57)
            before = scene(window_id)
            size = (237 + index * 19, 151 + index * 13)
            x11.lib.XResizeWindow(x11.display, window, *size)
            x11.sync()
            wait(lambda: (scene(window_id)["width"], scene(window_id)["height"]) == size)
            after = scene(window_id)
            assert (after["x"], after["y"]) == (before["x"], before["y"]), (before, after)
        print("X11 client resize preserves canvas position after camera moves and zoom passed", flush=True)

        x11.lib.XUnmapWindow(x11.display, window)
        x11.sync()
        wait(lambda: not command("windows"))
        no_keyboard_focus()
        x11.lib.XMapWindow(x11.display, window)
        x11.sync()
        remapped = mapped(title)
        command("focus", remapped["id"])
        x11.destroy(window)
        wait(lambda: not command("windows"))
        no_keyboard_focus()
        print("X11 unmap, remap and destroy release keyboard focus passed", flush=True)

        command("zoom", 1)
        camera = command("status")["camera"]
        command("pan", -camera["x"], -camera["y"])
        full = "_NET_WM_STATE_FULLSCREEN"
        maximized = ("_NET_WM_STATE_MAXIMIZED_VERT", "_NET_WM_STATE_MAXIMIZED_HORZ")
        output_size = None
        for label, states, zoom in (("fullscreen", (full,), 1), ("maximized", maximized, 2),
                                    ("both", (*maximized, full), 2)):
            command("zoom", zoom)
            title = f"Flacy-X11-initial-{label}-{os.getpid()}"
            window = x11.create(title, states)
            window_id = mapped(title)["id"]
            if output_size is None:
                # Establish the native output size from the fullscreen
                # configure; the caller may use a different output mode.
                wait(lambda: x11.size(window)[0] > 220 and x11.size(window)[1] > 140)
                output_size = x11.size(window)
            maximized_size = tuple(int(size / zoom) for size in output_size)
            expected = output_size if full in states else maximized_size
            wait(lambda: x11.size(window) == expected)
            if label == "maximized":
                at_output_origin(window_id, zoom)
            if full in states:
                x11.remove_state(window, full)
                if label == "both":
                    wait(lambda: x11.size(window) == maximized_size)
                    at_output_origin(window_id, zoom)
                else:
                    wait(lambda: x11.size(window) == (220, 140))
            if label in ("maximized", "both"):
                x11.remove_state(window, *maximized)
                wait(lambda: x11.size(window) == (220, 140))
            x11.destroy(window)
            wait(lambda: not command("windows"))
        print("Initial X11 fullscreen/maximized EWMH states apply and restore the client size passed", flush=True)
    finally:
        x11.close()


def main():
    root = Path(__file__).resolve().parents[1]
    sys.path.insert(0, str(root / "macros"))
    from flacy_macro import Desktop

    binary = Path(os.environ.get("FLACY_BINARY", root / "target/debug/flacy")).resolve()
    with tempfile.TemporaryDirectory(prefix="flacy-x11-lifecycle-") as temporary:
        temporary = Path(temporary)
        runtime = temporary / "runtime"
        runtime.mkdir(mode=0o700)
        config = temporary / "config.toml"
        config.write_text("startup = []\n[headless]\nwidth = 640\nheight = 480\n")
        socket = runtime / "flacy-main.sock"
        environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
        environment.pop("WAYLAND_SOCKET", None)
        with (temporary / "compositor.log").open("w+") as log:
            process = subprocess.Popen([str(binary), "--config", str(config), "run",
                                        "--backend", "headless", "--isolated"],
                                       env=environment, stdout=log, stderr=log)
            try:
                wait(lambda: socket.exists() or process.poll() is not None)
                assert process.poll() is None, f"Compositor exited {process.returncode}"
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


if __name__ == "__main__":
    main()
