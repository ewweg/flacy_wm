#!/usr/bin/env python3
"""Check isolated capture routing and sustained Unicode input on a real Wayland client.

Run in nix develop. The compositor gets a private runtime directory; the caller
keeps its own desktop environment. No services in the main session are changed.
"""
import json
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

BINARY = Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy")).resolve()


def wait(predicate, process, timeout=30):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        if process.poll() is not None:
            raise RuntimeError(f"Compositor stopped: {process.returncode}")
        time.sleep(0.02)
    raise TimeoutError("Macro test timed out waiting for the terminal")


def main():
    with tempfile.TemporaryDirectory(prefix="flacy-macro-test-") as temporary:
        directory = Path(temporary)
        runtime = directory / "runtime"
        runtime.mkdir(mode=0o700)
        config = directory / "config.toml"
        config.write_text("startup = []\n[headless]\nwidth = 480\nheight = 320\n")
        raw_text = "raw-" + "abcПривет鍵盤☃" * 400
        long_text = "Тест鍵盤☃abc" * 4000 + "\n\t\r"
        expected = (raw_text + long_text + "\r").encode()
        assert len(json.dumps(["input", "text", long_text], ensure_ascii=False).encode()) > 65536
        ready = directory / "ready"
        received = directory / "received"
        receiver = directory / "receive.py"
        # Raw tty mode avoids shell line limits and verifies every byte including
        # multibyte characters, rather than merely checking for a changed image.
        receiver.write_text(
            "import os, select, tty, time\n"
            "from pathlib import Path\n"
            "tty.setraw(0)\n"
            f"Path({str(ready)!r}).touch()\n"
            "payload = bytearray()\n"
            f"while len(payload) < {len(expected)}:\n"
            "    payload.extend(os.read(0, 8192))\n"
            "while select.select([0], [], [], .2)[0]:\n"
            "    payload.extend(os.read(0, 8192))\n"
            f"Path({str(received)!r}).write_bytes(payload)\n"
            "time.sleep(60)\n"
        )
        socket = runtime / "flacy-macro-test.sock"
        with (directory / "compositor.log").open("w+") as log:
            environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
            environment.pop("WAYLAND_SOCKET", None)
            process = subprocess.Popen(
                [str(BINARY), "--name", "macro-test", "--config", str(config),
                 "run", "--backend", "headless", "--isolated", "--command",
                 shlex.join(["foot", "--app-id=flacy-macro-test", sys.executable, str(receiver)])],
                env=environment, stdout=log, stderr=log,
            )
            desktop = None
            try:
                wait(socket.exists, process)
                # libwayland must not inherit this stale preconnected descriptor.
                stale_socket = os.environ.get("WAYLAND_SOCKET")
                os.environ["WAYLAND_SOCKET"] = "9999"
                try:
                    desktop = Desktop(socket)
                finally:
                    if stale_socket is None:
                        os.environ.pop("WAYLAND_SOCKET", None)
                    else:
                        os.environ["WAYLAND_SOCKET"] = stale_socket
                assert desktop.environment["WAYLAND_DISPLAY"].startswith(str(runtime) + "/")
                assert "WAYLAND_SOCKET" not in desktop.environment
                desktop.wait_window("flacy-macro-test")
                wait(ready.exists, process)
                assert desktop.screenshot().size == (480, 320)
                cli_image = directory / "cli.png"
                subprocess.run(
                    [str(BINARY), "--socket", str(socket), "screenshot", str(cli_image)],
                    env=dict(os.environ, WAYLAND_SOCKET="9999"),
                    check=True, timeout=15, stdout=subprocess.PIPE,
                )
                with Image.open(cli_image) as image:
                    assert image.size == (480, 320)
                print("Python and CLI capture target the selected isolated runtime", flush=True)

                # A raw IPC command exercises pacing in the server; the longer
                # library call also crosses the per-request IPC size boundary.
                desktop.command("input", "text", raw_text)
                desktop.type(long_text)
                # A 40 ms press must not repeat with the configured 300 ms delay.
                desktop.press("Return")
                wait(received.exists, process)
                actual = received.read_bytes()
                assert actual == expected, f"Expected {len(expected)} bytes; received {len(actual)}"
                assert desktop.command("windows"), "The input client disconnected"
                print(f"Long raw IPC and macro Unicode text: {len(expected)} bytes received exactly", flush=True)
                desktop.command("quit")
                assert process.wait(timeout=10) == 0
                print("Macro regression test passed", flush=True)
            except BaseException:
                log.flush()
                log.seek(0)
                print(log.read())
                raise
            finally:
                if process.poll() is None:
                    if desktop is not None:
                        try:
                            desktop.command("quit")
                        except Exception:
                            pass
                    try:
                        process.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        process.terminate()
                        process.wait(timeout=5)


if __name__ == "__main__":
    main()
