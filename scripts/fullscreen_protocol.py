"""Fullscreen frame regressions against a private Flacy instance.

The client requests fullscreen while its canvas coordinates are outside every
output. No IPC command centers the window before the protocol request.
"""
import contextlib
import os
import struct

from capture_protocol import Wire, integers, string, words


def exercise(display, command):
    wire = Wire(display)
    descriptors = []
    buffers = []
    surface = xdg = top = None
    try:
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        output = wire.bind("wl_output", 3)
        presentation = wire.bind("wp_presentation", 1)
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        surface, xdg, top = wire.new(), wire.new(), wire.new()
        configured = {"width": 200, "height": 120, "fullscreen": False,
                      "maximized": False, "commits": 0}

        def paint(frame_number=0, request_frame=False):
            width, height = configured["width"], configured["height"]
            buffer, descriptor = wire.shm_buffer(shm, width, height, width * 4, 0)
            descriptors.append(descriptor)
            buffers.append(buffer)
            # Allocate a fresh buffer so no client write races compositor reads.
            color = bytes((0x20 + frame_number * 0x20, 0x60, 0x90, 0xff))
            os.pwrite(descriptor, color * width * height, 0)
            wire.request(surface, 1, words(buffer, 0, 0))
            wire.request(surface, 2, words(0, 0, width, height))
            callback = wire.new() if request_frame else None
            feedback = wire.new() if request_frame else None
            if callback is not None:
                wire.request(surface, 3, words(callback))
                wire.request(presentation, 1, words(surface, feedback))
            wire.request(surface, 6)
            return callback, feedback

        def toplevel_event(opcode, payload):
            if opcode == 0:
                width, height, length = struct.unpack_from("=iiI", payload)
                configured["width"] = width or 200
                configured["height"] = height or 120
                configured["fullscreen"] = 2 in integers(payload[12:12 + length])
                configured["maximized"] = 1 in integers(payload[12:12 + length])

        def surface_event(opcode, payload):
            if opcode == 0:
                wire.request(xdg, 4, payload)
                paint()
                configured["commits"] += 1

        wire.handlers[top] = toplevel_event
        wire.handlers[xdg] = surface_event
        wire.request(compositor, 0, words(surface))
        wire.request(shell, 2, words(xdg, surface))
        wire.request(xdg, 1, words(top))
        wire.request(top, 2, string("Flacy offscreen fullscreen regression"))
        wire.request(top, 3, string("flacy-fullscreen-regression"))
        wire.request(surface, 6)
        wire.until(lambda: configured["commits"] and any(
            window["app_id"] == "flacy-fullscreen-regression"
            and window["geometry"]["width"] == 200
            for window in command("windows")
        ))
        window_id = next(window["id"] for window in command("windows")
                         if window["app_id"] == "flacy-fullscreen-regression")
        command("focus", window_id)
        command("zoom", 1)
        node = command("scene")["windows"][str(window_id)]
        command("move", 100000 - node["x"], 100000 - node["y"])
        camera = command("status")["camera"]
        node = command("scene")["windows"][str(window_id)]
        assert node["x"] == node["y"] == 100000, node
        assert abs(node["x"] - camera["x"]) > 10000, camera

        prior_configures = configured["commits"]
        # xdg_toplevel.set_fullscreen: explicitly select the output even though
        # the original canvas window does not intersect it.
        wire.request(top, 11, words(output))
        wire.until(lambda: configured["fullscreen"]
                   and configured["commits"] > prior_configures)
        assert configured["width"] > 0 and configured["height"] > 0, configured
        fullscreen_size = (configured["width"], configured["height"])
        command("zoom", 2)
        camera = command("status")["camera"]
        for request, maximized in ((9, True), (10, False)):
            prior_configures = configured["commits"]
            wire.request(top, request)
            wire.until(lambda: configured["commits"] > prior_configures)
            assert configured["fullscreen"] and configured["maximized"] == maximized, configured
            assert (configured["width"], configured["height"]) == fullscreen_size, configured
            current = command("scene")["windows"][str(window_id)]
            assert current["x"] == current["y"] == 100000, current
        for frame_number in range(1, 4):
            callback, feedback = paint(frame_number, request_frame=True)
            wire.until(lambda: wire.has(callback, 0), timeout=3)
            wire.until(lambda: wire.has(feedback, 1) or wire.has(feedback, 2), timeout=3)
            assert wire.has(feedback, 1), "Visible fullscreen commit was not presented"
            assert wire.has(feedback, 0), "Presentation feedback omitted sync_output"
            seconds_hi, seconds_lo, nanoseconds, refresh, _, _, _ = next(
                integers(payload) for opcode, payload in wire.events[feedback] if opcode == 1)
            assert seconds_hi or seconds_lo or nanoseconds, "Invalid presentation timestamp"
            assert nanoseconds < 1_000_000_000 and refresh > 0, "Invalid presentation timing"
            assert command("status")["camera"] == camera, "fullscreen moved the canvas camera"
            current = command("scene")["windows"][str(window_id)]
            assert current["x"] == current["y"] == 100000, current

        prior_configures = configured["commits"]
        wire.request(top, 12)  # xdg_toplevel.unset_fullscreen
        wire.until(lambda: not configured["fullscreen"]
                   and configured["commits"] > prior_configures)
        assert (configured["width"], configured["height"]) == (200, 120), configured

        # A maximize request made in fullscreen takes effect only on exit and
        # uses the restored camera scale, not fullscreen's fixed scale of one.
        prior_configures = configured["commits"]
        wire.request(top, 11, words(output))
        wire.until(lambda: configured["fullscreen"] and configured["commits"] > prior_configures)
        prior_configures = configured["commits"]
        wire.request(top, 9)
        wire.until(lambda: configured["maximized"] and configured["commits"] > prior_configures)
        assert (configured["width"], configured["height"]) == fullscreen_size, configured
        prior_configures = configured["commits"]
        wire.request(top, 12)
        wire.until(lambda: not configured["fullscreen"] and configured["commits"] > prior_configures)
        assert configured["maximized"], configured
        assert (configured["width"], configured["height"]) == (640, 360), configured
        prior_configures = configured["commits"]
        wire.request(top, 10)
        wire.until(lambda: not configured["maximized"] and configured["commits"] > prior_configures)
        assert (configured["width"], configured["height"]) == (200, 120), configured

        # Leaving maximized mode while fullscreen must not later restore the
        # pre-fullscreen maximized dimensions as a floating window.
        prior_configures = configured["commits"]
        wire.request(top, 9)
        wire.until(lambda: configured["maximized"] and configured["commits"] > prior_configures)
        prior_configures = configured["commits"]
        wire.request(top, 11, words(output))
        wire.until(lambda: configured["fullscreen"] and configured["commits"] > prior_configures)
        prior_configures = configured["commits"]
        wire.request(top, 10)
        wire.until(lambda: not configured["maximized"] and configured["commits"] > prior_configures)
        assert configured["fullscreen"], configured
        assert (configured["width"], configured["height"]) == fullscreen_size, configured
        prior_configures = configured["commits"]
        wire.request(top, 12)
        wire.until(lambda: not configured["fullscreen"] and configured["commits"] > prior_configures)
        assert (configured["width"], configured["height"]) == (200, 120), configured
        command("zoom", 1)
        print("Offscreen fullscreen frames, presentation feedback and deferred maximize restoration passed",
              flush=True)
    finally:
        with contextlib.suppress(OSError, AssertionError):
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


def exercise_x11(display, command):
    """A live but unmapped X11 fullscreen window must release the output."""
    from pathlib import Path
    import subprocess
    import tempfile
    import time
    from PIL import Image, ImageChops

    def wait(predicate):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            result = predicate()
            if result:
                return result
            time.sleep(0.05)
        raise AssertionError("Timed out waiting for X11 fullscreen state")

    wait(lambda: not command("windows"))
    command("theme", "minimal")
    wait(lambda: command("status")["display"] is not None)
    status = command("status")
    environment = dict(os.environ, WAYLAND_DISPLAY=display, DISPLAY=f":{status['display']}")
    environment.pop("WAYLAND_SOCKET", None)
    title = f"Flacy-X11-fullscreen-unmap-{os.getpid()}"
    with tempfile.TemporaryDirectory(prefix="flacy-x11-fullscreen-") as temporary:
        temporary = Path(temporary)

        def capture(name):
            path = temporary / f"{name}.png"
            subprocess.run(["grim", str(path)], env=environment, check=True, timeout=10)
            with Image.open(path) as image:
                return image.convert("RGB")

        time.sleep(0.3)
        before = capture("background")
        command("spawn", "xterm", "-title", title, "-e", "sh")
        xwindow = None
        try:
            window = wait(lambda: next((window for window in command("windows")
                                       if window["title"] == title), None))
            xwindow = subprocess.check_output(["xdotool", "search", "--name", f"^{title}$"],
                                             env=environment, text=True, timeout=10).strip().splitlines()[0]
            command("focus", window["id"])
            command("fullscreen")
            time.sleep(0.3)
            assert ImageChops.difference(before, capture("fullscreen")).getbbox() is not None
            subprocess.run(["xdotool", "windowunmap", xwindow], env=environment, check=True, timeout=10)
            wait(lambda: not command("windows"))
            time.sleep(0.1)
            assert ImageChops.difference(before, capture("unmapped")).getbbox() is None, \
                "Unmapped live X11 window still owns fullscreen output"
            subprocess.run(["xdotool", "windowmap", xwindow], env=environment, check=True, timeout=10)
            restored = wait(lambda: next((window for window in command("windows")
                                         if window["title"] == title), None))
            command("focus", restored["id"])
            command("close")
            wait(lambda: not command("windows"))
            print("X11 fullscreen unmap releases output and the window remaps successfully passed", flush=True)
        finally:
            if xwindow is not None:
                # Acts only on this private XWayland client's window.
                subprocess.run(["xdotool", "windowclose", xwindow], env=environment,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
