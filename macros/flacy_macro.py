"""Input and visual observations for one isolated Flacy instance.

Run scripts through `flacy run --backend headless --isolated --macro-script ...`.
Each process has its own Wayland socket, XWayland server, keyboard and pointer.
"""
import contextlib
import io
import json
import os
import socket
import subprocess
import time


class Desktop:
    def __init__(self, path=None):
        self.path = os.path.abspath(path or os.environ["FLACY_SOCKET"])
        self._hold_depth = {}
        self._hold_generation = 0
        status = self.command("status")
        if not status["isolated"]:
            raise RuntimeError("Macro input needs a dedicated Flacy instance with --isolated")
        # A Wayland display name is relative to the compositor's runtime directory,
        # which need not match the directory inherited by this Python process.
        runtime = os.path.dirname(status.get("ipc") or self.path)
        display = status.get("wayland_socket") or os.path.join(runtime, status["wayland_display"])
        self.environment = dict(os.environ, WAYLAND_DISPLAY=display, FLACY_SOCKET=self.path)
        # libwayland gives a preconnected descriptor priority over WAYLAND_DISPLAY.
        self.environment.pop("WAYLAND_SOCKET", None)
        self.environment.pop("DISPLAY", None)
        if status.get("display") is not None:
            self.environment["DISPLAY"] = f":{status['display']}"

    def command(self, *args):
        request = json.dumps([str(arg) for arg in args], ensure_ascii=False).encode() + b"\n"
        if len(request) > 65536:
            raise ValueError("Flacy IPC requests are limited to 64 KiB; use type() for long text")
        with socket.socket(socket.AF_UNIX) as connection:
            connection.settimeout(30 if args[:2] == ("input", "text") else 10)
            connection.connect(self.path)
            connection.sendall(request)
            with connection.makefile("rb") as stream:
                line = stream.readline()
            if not line:
                raise RuntimeError("Flacy closed the connection without an IPC response")
            response = json.loads(line)
        if not response["ok"]:
            raise RuntimeError(response["error"])
        return response["result"]

    def wait_window(self, app_id=None, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for window in self.command("windows"):
                if app_id is None or window["app_id"] == app_id:
                    self.command("focus", window["id"])
                    return window
            time.sleep(0.1)
        raise TimeoutError(f"Window {app_id!r} did not open")

    def screenshot(self):
        from PIL import Image
        result = subprocess.run(["grim", "-"], env=self.environment, check=True,
                                stdout=subprocess.PIPE, timeout=10)
        return Image.open(io.BytesIO(result.stdout)).convert("RGB")

    def wait_image(self, predicate, timeout=30, interval=0.15):
        """The predicate can run OCR, template matching, or a custom vision model."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            image = self.screenshot()
            result = predicate(image)
            if result:
                return result
            time.sleep(interval)
        raise TimeoutError("Visual condition did not become true")

    @contextlib.contextmanager
    def hold(self, key):
        key = str(key)
        depth = self._hold_depth.get(key, 0)
        if depth == 0:
            self.command("input", "key", key, "down")
        self._hold_depth[key] = depth + 1
        generation = self._hold_generation
        try:
            yield
        finally:
            if generation == self._hold_generation:
                depth = self._hold_depth[key] - 1
                if depth:
                    self._hold_depth[key] = depth
                else:
                    del self._hold_depth[key]
                    self.command("input", "key", key, "up")

    def press(self, key, duration=0.04):
        with self.hold(key):
            time.sleep(duration)

    def type(self, text):
        # Split by Unicode codepoints, never by bytes within a multibyte character.
        # Even six-byte JSON escapes fit below the IPC limit. Each command waits
        # for the compositor's paced input to finish before submitting the next.
        text = str(text)
        for offset in range(0, len(text), 4096):
            self.command("input", "text", text[offset:offset + 4096])

    def move(self, x, y):
        """Move to absolute output coordinates, respecting application pointer constraints."""
        self.command("input", "move", x, y)

    def relative(self, dx, dy):
        """Send relative movement, including mouse look while a game locks its pointer."""
        self.command("input", "relative", dx, dy)

    def click(self, x, y, button="left"):
        self.command("input", "move", x, y)
        self.command("input", "button", button, "down")
        try:
            time.sleep(0.04)
        finally:
            self.command("input", "button", button, "up")

    def release(self):
        self.command("input", "release")
        self._hold_depth.clear()
        # Contexts entered before release must not release a later hold of the
        # same key when they unwind.
        self._hold_generation += 1
