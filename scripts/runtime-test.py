#!/usr/bin/env python3
"""Exercise custom sockets, IPC cancellation, bookmark reload and optional XWayland."""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "macros"))
from flacy_macro import Desktop
from capture_protocol import string, words
from virtual_keyboard_protocol import KeyboardWire

BINARY = Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy")).resolve()


def wait(predicate, process, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        if process.poll() is not None:
            raise RuntimeError(f"Compositor stopped: {process.returncode}")
        time.sleep(.02)
    raise TimeoutError("Runtime regression timed out")


def expect_error(action, message):
    try:
        action()
    except RuntimeError as error:
        assert message in str(error), str(error)
    else:
        raise AssertionError(f"Expected error containing {message!r}")


def exercise_injected_key_release(display, command, config, base_config):
    """Observe actual releases, including keys no longer present at their old code."""
    previous_config = config.read_text()
    wire = KeyboardWire(display)
    descriptor = None
    try:
        compositor = wire.bind("wl_compositor", 4)
        shm = wire.bind("wl_shm", 1)
        shell = wire.bind("xdg_wm_base", 1)
        seat = wire.bind("wl_seat", 5)
        wire.keyboard = wire.new()
        wire.request(seat, 1, words(wire.keyboard))
        wire.handlers[shell] = lambda op, payload: wire.request(shell, 3, payload) if op == 0 else None
        buffer, descriptor = wire.shm_buffer(shm, 160, 80, 640, 0)
        os.pwrite(descriptor, bytes((0x20, 0x40, 0x60, 0xff)) * 160 * 80, 0)
        surface, xdg, top = wire.new(), wire.new(), wire.new()
        attached = False

        def configure(opcode, payload):
            nonlocal attached
            if opcode == 0:
                wire.request(xdg, 4, payload)
                if not attached:
                    wire.request(surface, 1, words(buffer, 0, 0))
                    wire.request(surface, 2, words(0, 0, 160, 80))
                    attached = True
                wire.request(surface, 6)

        wire.handlers[xdg] = configure
        wire.request(compositor, 0, words(surface))
        wire.request(shell, 2, words(xdg, surface))
        wire.request(xdg, 1, words(top))
        wire.request(top, 3, string("flacy-runtime-keys"))
        wire.request(surface, 6)
        wire.until(lambda: attached and any(window["app_id"] == "flacy-runtime-keys"
                                           for window in command("windows")))
        window = next(window for window in command("windows")
                      if window["app_id"] == "flacy-runtime-keys")
        command("focus", window["id"])
        config.write_text(base_config + '[input]\nlayouts = "us,ru"\n'
                          'options = "grp:alt_shift_toggle"\n')
        command("reload")
        wire.roundtrip()

        def key(symbol, state):
            command("input", "key", symbol, state)
            wire.roundtrip()

        start = len(wire.keys)
        key("a", "down")
        for symbol, state in (("Alt_L", "down"), ("Shift_L", "down"),
                              ("Shift_L", "up"), ("Alt_L", "up")):
            key(symbol, state)
        assert wire.modifiers[3] == 1, wire.modifiers
        key("a", "up")
        assert [event[0] for event in wire.keys[start:] if event[0][0] == 30] == [(30, 1), (30, 0)]

        # z moves from KEY_Z (44) in US to KEY_Y (21) in German. Releasing
        # according to the new map would leave the original key held forever.
        for symbol, state in (("Alt_L", "down"), ("Shift_L", "down"),
                              ("Shift_L", "up"), ("Alt_L", "up")):
            key(symbol, state)
        start = len(wire.keys)
        key("z", "down")
        config.write_text(base_config + '[input]\nlayouts = "de"\noptions = ""\n')
        command("reload")
        key("z", "up")
        assert [event[0] for event in wire.keys[start:]] == [(44, 1), (44, 0)], wire.keys[start:]
        assert wire.modifiers[0] == 0, wire.modifiers

        start = len(wire.keys)
        key("z", "down")
        command("input", "release")
        config.write_text(base_config + '[input]\nlayouts = "us"\noptions = ""\n')
        command("reload")
        key("z", "down")
        key("z", "up")
        assert [event[0] for event in wire.keys[start:]] == [(21, 1), (21, 0), (44, 1), (44, 0)], \
            wire.keys[start:]

        # Shifted aliases share a code. Releasing one must discard the other's
        # saved code before a new press uses a different physical layout.
        start = len(wire.keys)
        key("a", "down")
        key("A", "up")
        config.write_text(base_config + '[input]\nlayouts = "fr"\noptions = ""\n')
        command("reload")
        key("a", "down")
        key("a", "up")
        assert [event[0] for event in wire.keys[start:]] == [(30, 1), (30, 0), (16, 1), (16, 0)], \
            wire.keys[start:]
        print("Injected keys release their original codes across layout switches and reload", flush=True)
    finally:
        command("input", "release")
        config.write_text(previous_config)
        command("reload")
        wire.close()
        if descriptor is not None:
            os.close(descriptor)


def exercise_atomic_gap_reload(desktop, process, config, base_config):
    first = desktop.command("windows")[0]["id"]
    second = third = None
    previous_config = config.read_text()
    try:
        desktop.command("spawn", "foot", "--app-id=flacy-runtime-group-two", "sh")
        second = desktop.wait_window("flacy-runtime-group-two")["id"]
        desktop.command("attach", "left", first)
        desktop.command("spawn", "foot", "--app-id=flacy-runtime-group-three", "sh")
        third = desktop.wait_window("flacy-runtime-group-three")["id"]
        desktop.command("attach", "left", second)
        before = desktop.command("scene")
        config.write_text(base_config + '[desktop]\ngap = 1e308\nmax_zoom = 1.0\n'
                          '[input]\nlayouts = "de"\n')
        expect_error(lambda: desktop.command("reload"), "layout coordinate overflow")
        assert desktop.command("scene") == before, "Failed reflow changed the live scene"
        # This attach also checks the old gap survived: a partial config reload
        # would either fail or place the third window at a huge coordinate.
        desktop.command("detach")
        desktop.command("attach", "left", second)
        after = desktop.command("scene")["windows"]
        assert after[str(third)]["x"] - after[str(second)]["x"] == after[str(second)]["width"] + 8
        assert desktop.command("status")["camera"]["zoom"] == before["camera"]["zoom"]
        print("Overflowing group reflow rejects configuration reload without mutation", flush=True)
    finally:
        config.write_text(previous_config)
        desktop.command("reload")
        for window in (third, second):
            if window is not None:
                desktop.command("focus", window)
                desktop.command("close")
        wait(lambda: len(desktop.command("windows")) == 1, process)
        desktop.command("focus", first)


def exercise(directory):
    runtime = directory / "runtime"
    runtime.mkdir(mode=0o700)
    socket_dir = directory / "ipc"
    socket_dir.mkdir(mode=0o700)
    socket = socket_dir / "custom.sock"
    config = directory / "config.toml"
    base_config = "startup = []\n[headless]\nwidth = 320\nheight = 240\n"
    config.write_text(base_config)
    ready = directory / "ready"
    received = directory / "received"
    receiver = directory / "receive.py"
    receiver.write_text(
        "import os, tty\nfrom pathlib import Path\ntty.setraw(0)\n"
        f"Path({str(ready)!r}).touch()\n"
        f"with open({str(received)!r}, 'ab', buffering=0) as output:\n"
        "    while True:\n        output.write(os.read(0, 4096))\n"
    )
    environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime),
                       FLACY_EVENT="stale-event", FLACY_WINDOW="stale-window")
    environment.pop("WAYLAND_SOCKET", None)
    command = [str(BINARY), "--config", str(config), "--socket", str(socket),
               "run", "--backend", "headless", "--isolated"]
    with (directory / "log").open("w+") as log:
        process = subprocess.Popen(command + ["--command", shlex.join([
            "foot", "--app-id=flacy-runtime-test", sys.executable, str(receiver)])],
            env=environment, stdout=log, stderr=log)
        try:
            wait(socket.exists, process)
            desktop = Desktop(socket)
            desktop.wait_window("flacy-runtime-test")
            wait(ready.exists, process)
            assert desktop.screenshot().size == (320, 240)
            assert desktop.environment["WAYLAND_DISPLAY"].startswith(str(runtime) + "/")
            assert not (runtime / "flacy-main.sock").exists()
            image = directory / "cli.png"
            subprocess.run([str(BINARY), "--socket", str(socket), "screenshot", str(image)],
                           check=True, timeout=10, stdout=subprocess.PIPE)
            with Image.open(image) as captured:
                assert captured.size == (320, 240)
            print("Custom IPC socket and capture routing passed", flush=True)

            desktop.command("input", "move", 100, 100)
            desktop.command("zoom", 8)
            desktop.command("bookmark", "save", "wide")
            config.write_text(base_config + "[desktop]\nmax_zoom = 2.0\n")
            desktop.command("reload")
            desktop.command("bookmark", "go", "wide")
            assert desktop.command("status")["camera"]["zoom"] == 2.0

            env_file = directory / "child-environment"
            desktop.command("spawn", sys.executable, "-c",
                            "import os; from pathlib import Path; "
                            f"Path({str(env_file)!r}).write_text(str((os.getenv('FLACY_EVENT'), os.getenv('FLACY_WINDOW'))))")
            wait(env_file.exists, process)
            assert env_file.read_text() == f"(None, '{desktop.command('status')['focused']}')"
            print("Bookmark limits and child event environment passed", flush=True)

            with ThreadPoolExecutor(max_workers=1) as executor:
                typing = executor.submit(desktop.command, "input", "text", "a" * 20000)
                wait(lambda: received.exists() and received.stat().st_size > 0, process)
                started = time.monotonic()
                assert desktop.command("status")["windows"] == 1
                assert time.monotonic() - started < 2
                expect_error(lambda: desktop.command("input", "text", "b"), "already in progress")
                expect_error(lambda: desktop.command("input", "text", "b", "extra"), "already in progress")
                desktop.release()
                expect_error(lambda: typing.result(timeout=5), "cancelled")
            # A completed cancellation must neither resume later nor block new text.
            time.sleep(.1)
            prefix = received.read_bytes()
            assert prefix and set(prefix) == {ord("a")} and len(prefix) < 20000
            desktop.type("recovered")
            wait(lambda: received.stat().st_size >= len(prefix) + len("recovered"), process)
            assert received.read_bytes() == prefix + b"recovered"
            print("Concurrent IPC stays responsive; text cancellation and recovery passed", flush=True)
            exercise_atomic_gap_reload(desktop, process, config, base_config)
            exercise_injected_key_release(desktop.environment["WAYLAND_DISPLAY"],
                                          desktop.command, config, base_config)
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

    # XWayland is optional at runtime: its absence must not abort a Wayland session.
    with (directory / "no-xwayland.log").open("w+") as log:
        process = subprocess.Popen(command, env=dict(environment, PATH=str(directory / "empty")),
                                   stdout=log, stderr=log)
        try:
            wait(socket.exists, process)
            desktop = Desktop(socket)
            assert desktop.command("status")["display"] is None
            assert desktop.screenshot().size == (320, 240)
            desktop.command("quit")
            assert process.wait(timeout=10) == 0
            print("Wayland runs without the XWayland executable", flush=True)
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
    with tempfile.TemporaryDirectory(prefix="flacy-runtime-test-") as temporary:
        exercise(Path(temporary))
    print("Runtime regression test passed", flush=True)
