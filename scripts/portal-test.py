#!/usr/bin/env python3
"""Test ScreenCast and a real PipeWire video frame on an entirely private desktop.

Run: nix develop -c python3 scripts/portal-test.py
Optional: --image /tmp/flacy-portal.png, or FLACY_BINARY=/path/to/flacy.
No user service is started, stopped or reconfigured.
"""
import argparse
import asyncio
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time

from dbus_next import Message, MessageType, Variant
from dbus_next.aio import MessageBus
from PIL import Image, ImageChops

ROOT = Path(__file__).resolve().parents[1]
PORTAL = "org.freedesktop.portal.Desktop"
DESKTOP = "/org/freedesktop/portal/desktop"
SCREENCAST = "org.freedesktop.portal.ScreenCast"


def ctl(path, *arguments):
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(10)
        connection.connect(str(path))
        connection.sendall(json.dumps(list(arguments)).encode() + b"\n")
        result = json.loads(connection.makefile("rb").readline())
    if not result["ok"]:
        raise RuntimeError(result["error"])
    return result["result"]


async def eventually(predicate, description, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if asyncio.iscoroutine(result):
            result = await result
        if result:
            return result
        await asyncio.sleep(0.05)
    raise RuntimeError(f"Timed out waiting for {description}")


async def call(bus, destination, path, interface, member, signature="", body=None):
    reply = await asyncio.wait_for(bus.call(Message(
        destination=destination, path=path, interface=interface,
        member=member, signature=signature, body=body or [],
    )), timeout=20)
    if reply.message_type == MessageType.ERROR:
        raise RuntimeError(f"{member}: {reply.error_name}: {reply.body}")
    return reply


async def child(directory, image_path):
    processes = []
    logs = []
    bus = None
    session = None
    environment = os.environ.copy()

    def start(name, args, **kwargs):
        log_path = directory / f"{name}.log"
        log = log_path.open("w+")
        logs.append(log)
        process = subprocess.Popen(args, env=environment, stdout=log, stderr=log,
                                   start_new_session=True, **kwargs)
        processes.append(process)
        return process

    def assert_alive():
        for process in processes:
            if process.poll() is not None:
                raise RuntimeError(f"Process exited unexpectedly: {process.args}: {process.returncode}")
        return True

    try:
        config = directory / "config"
        (config / "xdg-desktop-portal").mkdir(parents=True)
        (config / "xdg-desktop-portal" / "wlr.portal").symlink_to(
            Path(os.environ["FLACY_TEST_PORTAL_WLR"]).parents[1] / "share/xdg-desktop-portal/portals/wlr.portal")
        (config / "xdg-desktop-portal" / "flacy-portals.conf").write_text(
            "[preferred]\ndefault=none\norg.freedesktop.impl.portal.ScreenCast=wlr\n")
        wlr_config = directory / "wlr.ini"
        wlr_config.write_text("[screencast]\nchooser_type=none\noutput_name=FLACY-VIRTUAL-1\nmax_fps=30\n")
        compositor_config = directory / "flacy.toml"
        compositor_config.write_text('[visual]\nbackground_shader="builtin:aurora"\nanimated=true\n')
        binary = os.environ.get("FLACY_BINARY", str(ROOT / "target/debug/flacy"))
        start("flacy", [binary, "--config", str(compositor_config), "--name", "portal-test",
                        "run", "--backend", "headless", "--isolated", "--command", "foot --app-id=flacy-portal-test sh"])
        ipc = directory / "flacy-portal-test.sock"
        await eventually(lambda: assert_alive() and ipc.exists(), "private compositor IPC")
        await eventually(lambda: assert_alive() and ctl(ipc, "windows"), "test window")
        environment["WAYLAND_DISPLAY"] = ctl(ipc, "status")["wayland_display"]
        ctl(ipc, "input", "text", "printf 'Flacy private portal test\\n'")
        ctl(ipc, "input", "key", "Return", "down")
        ctl(ipc, "input", "key", "Return", "up")

        start("pipewire", ["pipewire"])
        await eventually(lambda: assert_alive() and (directory / "pipewire-0").exists(), "private PipeWire")
        # The policy-only profile links streams without probing audio/video devices.
        start("wireplumber", ["wireplumber", "--profile", "policy"])
        bus = await MessageBus(negotiate_unix_fd=True).connect()

        async def owns(name):
            assert_alive()
            reply = await call(bus, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                               "org.freedesktop.DBus", "NameHasOwner", "s", [name])
            return reply.body[0]

        start("wlr", [os.environ["FLACY_TEST_PORTAL_WLR"], "-l", "DEBUG", "-c", str(wlr_config)])
        await eventually(lambda: owns("org.freedesktop.impl.portal.desktop.wlr"), "wlr portal backend")
        start("portal", [os.environ["FLACY_TEST_PORTAL"], "--verbose"])
        await eventually(lambda: owns(PORTAL), "desktop portal")
        await call(bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "AddMatch", "s", [
            "type='signal',interface='org.freedesktop.portal.Request',member='Response'"])
        responses = {}

        def response(message):
            if (message.message_type == MessageType.SIGNAL
                    and message.interface == "org.freedesktop.portal.Request"
                    and message.member == "Response"):
                responses[message.path] = message.body

        bus.add_message_handler(response)

        async def request(member, signature, body):
            reply = await call(bus, PORTAL, DESKTOP, SCREENCAST, member, signature, body)
            path = reply.body[0]
            await eventually(lambda: assert_alive() and path in responses, f"{member} response")
            code, values = responses.pop(path)
            if code != 0:
                raise RuntimeError(f"{member} failed with response {code}: {values}")
            print(f"ScreenCast {member} passed", flush=True)
            return values

        result = await request("CreateSession", "a{sv}", [{
            "handle_token": Variant("s", "create"), "session_handle_token": Variant("s", "session"),
        }])
        session = result["session_handle"].value
        await request("SelectSources", "oa{sv}", [session, {
            "handle_token": Variant("s", "select"), "types": Variant("u", 1),
            "cursor_mode": Variant("u", 2), "multiple": Variant("b", False),
        }])
        result = await request("Start", "osa{sv}", [session, "", {"handle_token": Variant("s", "start")}])
        streams = result["streams"].value
        assert len(streams) == 1, streams
        node, properties = streams[0]
        assert properties["size"].value == [1280, 720], properties
        reply = await call(bus, PORTAL, DESKTOP, SCREENCAST, "OpenPipeWireRemote", "oa{sv}", [session, {}])
        fd = reply.unix_fds[reply.body[0]]
        assert fd >= 0
        print(f"ScreenCast OpenPipeWireRemote passed (node {node})", flush=True)
        captured = directory / "frame-%02d.png"
        target = (f"target-object={properties['pipewire-serial'].value}"
                  if "pipewire-serial" in properties else f"path={node}")
        gst = start("consumer", ["gst-launch-1.0", "-e", "pipewiresrc", f"fd={fd}", target,
                                 "num-buffers=5", "!", "videoconvert", "!", "video/x-raw,format=RGB",
                                 "!", "pngenc", "!", "multifilesink", f"location={captured}"], pass_fds=(fd,))
        os.close(fd)
        await eventually(lambda: gst.poll() is not None, "PipeWire video consumer", timeout=20)
        assert gst.returncode == 0, gst.returncode
        frames = sorted(directory.glob("frame-*.png"))
        assert len(frames) == 5, frames
        with Image.open(frames[0]) as first, Image.open(frames[-1]) as last:
            assert first.size == last.size == (1280, 720), last.size
            assert any(low != high for low, high in last.convert("RGB").getextrema()), "empty video frame"
            assert ImageChops.difference(first.convert("RGB"), last.convert("RGB")).getbbox(), "video did not update"
            if image_path:
                last.save(image_path)
        print("PipeWire video passed: five changing 1280×720 frames with rendered content", flush=True)
        await call(bus, PORTAL, session, "org.freedesktop.portal.Session", "Close")
        session = None
        ctl(ipc, "quit")
        print("Private portal test passed", flush=True)
    except BaseException:
        for log in logs:
            log.flush()
            log.seek(0)
            print(f"\n{Path(log.name).name}:\n{log.read()[-14000:]}", file=sys.stderr)
        raise
    finally:
        if bus:
            if session:
                try:
                    await call(bus, PORTAL, session, "org.freedesktop.portal.Session", "Close")
                except Exception:
                    pass
            bus.disconnect()
        for process in reversed(processes):
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        for process in reversed(processes):
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
        for log in logs:
            log.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--private-child", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.private_child:
        if os.environ.get("XDG_RUNTIME_DIR") != str(args.private_child):
            parser.error("private child requires its own runtime directory")
        asyncio.run(child(args.private_child, args.image))
        return
    for name in ("FLACY_TEST_PORTAL", "FLACY_TEST_PORTAL_WLR"):
        if name not in os.environ:
            parser.error("Run this script with nix develop -c python3 scripts/portal-test.py")
    with tempfile.TemporaryDirectory(prefix="flacy-portal-") as temporary:
        directory = Path(temporary)
        environment = dict(os.environ, XDG_RUNTIME_DIR=temporary,
                           XDG_CONFIG_HOME=str(directory / "config"), XDG_CONFIG_DIRS=str(directory / "config"),
                           XDG_CACHE_HOME=str(directory / "cache"), XDG_DATA_HOME=str(directory / "data"),
                           XDG_STATE_HOME=str(directory / "state"), GIO_USE_VFS="local",
                           XDG_DESKTOP_PORTAL_DIR=str(directory / "config/xdg-desktop-portal"),
                           PIPEWIRE_RUNTIME_DIR=temporary, PIPEWIRE_REMOTE="pipewire-0",
                           XDG_CURRENT_DESKTOP="flacy", XDG_SESSION_TYPE="wayland")
        for name in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "FLACY_SOCKET", "FLACY_SESSION_MANAGED",
                     "FLACY_SESSION_MARKER", "DBUS_SESSION_BUS_ADDRESS"):
            environment.pop(name, None)
        # No activation directories: the private bus cannot spawn services from
        # the main desktop (including document/gvfs FUSE mounts).
        bus_config = directory / "bus.conf"
        bus_config.write_text("""<busconfig>
  <type>session</type><listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth>
  <policy context="default">
    <allow own="*"/><allow send_destination="*"/><allow eavesdrop="true"/>
    <allow send_type="error" send_requested_reply="false"/>
    <allow send_type="method_return" send_requested_reply="false"/>
  </policy>
</busconfig>""")
        command = ["dbus-run-session", f"--config-file={bus_config}", "--", sys.executable,
                   str(Path(__file__).resolve()), "--private-child", temporary]
        if args.image:
            command.extend(["--image", str(args.image.resolve())])
        sys.exit(subprocess.call(command, env=environment))


if __name__ == "__main__":
    main()
