#!/usr/bin/env python3
"""Measure Flacy process CPU/RSS on a private virtual GPU output (nix develop).

This measures the compositor process only, not GPU utilization, FPS, latency,
client CPU, or the performance of a native DRM session. Use a release binary
via FLACY_BINARY for representative measurements; keep the machine otherwise idle.
"""
import argparse
import json
import math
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


def positive_seconds(value):
    duration = float(value)
    if not math.isfinite(duration) or not 0.1 <= duration <= 60:
        raise argparse.ArgumentTypeError("seconds must be between 0.1 and 60")
    return duration


def process_sample(pid):
    # comm can contain spaces and parentheses. Fields after its final ')' start
    # with state (field 3); utime/stime are 14/15, RSS is field 24.
    fields = Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()
    cpu_seconds = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    rss_bytes = int(fields[21]) * os.sysconf("SC_PAGE_SIZE")
    return cpu_seconds, rss_bytes


def wait(seconds, process):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"compositor exited with status {process.returncode}")
        time.sleep(min(0.1, max(0, deadline - time.monotonic())))


def measure(process, seconds):
    cpu_start, _ = process_sample(process.pid)
    started = time.monotonic()
    wait(seconds, process)
    elapsed = time.monotonic() - started
    cpu_end, rss_bytes = process_sample(process.pid)
    cpu = cpu_end - cpu_start
    return {
        "elapsed_seconds": round(elapsed, 3),
        "cpu_seconds": round(cpu, 3),
        "cpu_percent_of_one_core": round(100 * cpu / elapsed, 2),
        "rss_mib_at_end": round(rss_bytes / (1024 * 1024), 2),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=positive_seconds, default=5,
                        help="measurement duration per theme (default: 5)")
    parser.add_argument("--binary", type=Path,
                        default=Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy")))
    parser.add_argument("--width", type=int, default=1280)
    parser.add_argument("--height", type=int, default=720)
    args = parser.parse_args()
    if not 1 <= args.width <= 16384 or not 1 <= args.height <= 16384:
        parser.error("output dimensions must be between 1 and 16384")
    binary = args.binary.absolute()
    if not binary.is_file():
        parser.error(f"binary does not exist: {binary}; run cargo build first")

    with tempfile.TemporaryDirectory(prefix="flacy-benchmark-") as temporary:
        temporary = Path(temporary)
        runtime = temporary / "runtime"
        runtime.mkdir(mode=0o700)
        config = temporary / "config.toml"
        config.write_text(f"startup = []\n[headless]\nwidth = {args.width}\n"
                          f"height = {args.height}\nrefresh = 60\n")
        foot_config = temporary / "foot.ini"
        foot_config.write_text("[cursor]\nblink=no\n")
        animated = temporary / "glass-animated.toml"
        animated.write_text((ROOT / "themes/glass.toml").read_text().replace(
            "animated = false", "animated = true"))
        environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
        for name in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "FLACY_SOCKET",
                     "DBUS_SESSION_BUS_ADDRESS", "FLACY_SESSION_MANAGED"):
            environment.pop(name, None)
        terminal = shlex.join([
            "foot", "--config", str(foot_config), "--app-id=flacy-benchmark",
            "sh", "-c", "printf 'Flacy benchmark\nStatic client; cursor does not blink.\n'; exec sleep infinity",
        ])
        with (temporary / "compositor.log").open("w+") as log:
            process = subprocess.Popen([
                str(binary), "--config", str(config), "--name", "benchmark", "run",
                "--backend", "headless", "--isolated", "--command", terminal,
            ], env=environment, stdout=log, stderr=log, start_new_session=True)
            desktop = None
            try:
                socket = runtime / "flacy-benchmark.sock"
                deadline = time.monotonic() + 30
                while not socket.exists():
                    if time.monotonic() >= deadline:
                        raise TimeoutError("compositor startup timed out")
                    wait(0.05, process)
                desktop = Desktop(str(socket))
                desktop.wait_window("flacy-benchmark")
                results = []
                for name, preset in (("minimal_static", "minimal"),
                                     ("glass_animated", str(animated))):
                    desktop.command("theme", preset)
                    # Allow shader compilation, pending client commits and startup
                    # event animations to finish outside the measurement interval.
                    wait(1, process)
                    error = desktop.command("status")["shader_error"]
                    if error:
                        raise RuntimeError(f"shader failed: {error}")
                    results.append({"scenario": name, **measure(process, args.seconds)})
                print(json.dumps({
                    "binary": str(binary),
                    "resolved_binary": str(binary.resolve()),
                    "backend": "headless",
                    "output": {"width": args.width, "height": args.height, "refresh_hz": 60},
                    "client": "one static foot window, cursor blink disabled",
                    "scope": "compositor process CPU/RSS only; no GPU, FPS or latency measurement",
                    "results": results,
                }, indent=2))
                desktop.command("quit")
                if process.wait(timeout=10) != 0:
                    raise RuntimeError(f"compositor exited with status {process.returncode}")
            except BaseException:
                log.flush()
                log.seek(0)
                print(log.read(), file=sys.stderr)
                raise
            finally:
                # All benchmark processes are in the private group created above.
                # Clean up clients even if their compositor exited first.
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
