#!/usr/bin/env python3
"""Exercise shader recovery and event transitions on a private GPU output.

Run in nix develop after cargo build. No physical outputs or desktop services
are changed. FLACY_BINARY can select the installed release package.
"""
import json
import os
from pathlib import Path
import shlex
import signal
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "macros"))
from flacy_macro import Desktop

BINARY = Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy")).resolve()


def wait(predicate, process, description, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"Compositor stopped with status {process.returncode}")
        value = predicate()
        if value:
            return value
        time.sleep(0.03)
    raise TimeoutError(f"Timed out waiting for {description}")


def solid_shader(color):
    # Keep the sampled texture alive in GLSL while making the output color
    # independent of terminal text, font rendering and cursor animation.
    prefix = (ROOT / "shaders/rounded.frag").read_text().split("void main()", 1)[0]
    return prefix + "void main() {\n" + (
        "    vec3 sample_color = texture2D(tex, v_coords).rgb;\n"
        f"    gl_FragColor = vec4(vec3({color}) * 0.999 + sample_color * 0.001, 1.0) * alpha;\n"
        "}\n"
    )


def color_pixels(desktop, channel):
    image = desktop.screenshot()
    colors = image.getcolors(image.width * image.height)
    return sum(count for count, color in colors
               if color[channel] >= 250
               and all(component <= 5 for index, component in enumerate(color) if index != channel))


def main():
    with tempfile.TemporaryDirectory(prefix="flacy-shader-test-") as temporary:
        directory = Path(temporary)
        runtime = directory / "runtime"
        runtime.mkdir(mode=0o700)
        base = directory / "base.frag"
        event = directory / "event.frag"
        base.write_text(solid_shader("1.0, 0.0, 0.0"))
        event.write_text(solid_shader("0.0, 1.0, 0.0"))
        config = directory / "config.toml"
        config.write_text(
            "startup = []\n[headless]\nwidth = 480\nheight = 320\n"
            "[visual]\nanimated = false\nradius = 0.0\nborder_width = 0\n"
            f"shader = {json.dumps(str(base))}\n"
            f"[visual.event_shaders]\nmove = {json.dumps(str(event))}\n"
        )
        foot_config = directory / "foot.ini"
        foot_config.write_text("[cursor]\nblink=no\n")
        terminal = shlex.join([
            "foot", "--config", str(foot_config), "--app-id=flacy-shader-test",
            "sh", "-c", "printf 'Shader regression test\\n'; exec sleep infinity",
        ])
        environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
        for name in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "FLACY_SOCKET",
                     "DBUS_SESSION_BUS_ADDRESS", "FLACY_SESSION_MANAGED"):
            environment.pop(name, None)
        with (directory / "compositor.log").open("w+") as log:
            process = subprocess.Popen([
                str(BINARY), "--name", "shader-test", "--config", str(config),
                "run", "--backend", "headless", "--isolated", "--command", terminal,
            ], env=environment, stdout=log, stderr=log, start_new_session=True)
            try:
                socket = runtime / "flacy-shader-test.sock"
                wait(socket.exists, process, "the IPC socket")
                desktop = Desktop(socket)
                desktop.wait_window("flacy-shader-test")

                def expect_color(channel, description):
                    wait(lambda: color_pixels(desktop, channel) > 10000, process, description)

                def expect_event():
                    def sample():
                        # Renew the short event while GPU shader compilation or
                        # a slow capture is in progress; no window is moved.
                        desktop.command("move", 0, 0)
                        return color_pixels(desktop, 1) > 10000
                    wait(sample, process, "the green event shader")
                    assert desktop.command("status")["shader_error"] is None

                expect_color(0, "the red base shader")
                expect_event()
                expect_color(0, "the base shader after its event")
                assert desktop.command("status")["shader_error"] is None

                # Both selectors are cached. Reloading a broken base must keep
                # its previous image, regardless of HashMap iteration order.
                base.write_text("this is invalid GLSL\n")
                desktop.command("reload")
                wait(lambda: desktop.command("status")["shader_error"], process,
                     "the compilation failure")
                expect_color(0, "the previous base shader after a failed reload")
                expect_event()
                expect_color(0, "the base fallback after a successful event")
                assert desktop.command("status")["shader_error"], (
                    "A successful event shader erased the cached base shader failure"
                )
                print("Failed shader reload preserves the selected image and diagnostic", flush=True)

                # The shader-free path must also clear the previous diagnostic.
                desktop.command("theme", "minimal")
                wait(lambda: desktop.command("status")["shader_error"] is None, process,
                     "the shader-free preset to clear its diagnostic")
                assert color_pixels(desktop, 0) < 10000

                base.write_text(solid_shader("0.0, 0.0, 1.0"))
                desktop.command("reload")
                expect_color(2, "the repaired blue base shader")
                assert desktop.command("status")["shader_error"] is None
                desktop.command("quit")
                assert process.wait(timeout=10) == 0
                print("Shader-free preset and repaired shader recovery passed", flush=True)
            except BaseException:
                log.flush()
                log.seek(0)
                print(log.read(), file=sys.stderr)
                raise
            finally:
                # The private process group includes every child launched by
                # this compositor, including foot and XWayland.
                try:
                    os.killpg(process.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=5)


if __name__ == "__main__":
    main()
