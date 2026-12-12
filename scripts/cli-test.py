#!/usr/bin/env python3
"""Check instance selection and caller-relative paths without a graphical session."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[1]
BINARY = Path(os.environ.get("FLACY_BINARY", ROOT / "target/debug/flacy")).resolve()


@contextmanager
def instance(path, label):
    """Answer real CLI IPC requests with the selected endpoint's identity."""
    stopped = threading.Event()
    errors = []
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(path))
        listener.listen()
        listener.settimeout(.1)

        def serve():
            try:
                while not stopped.is_set():
                    try:
                        connection, _ = listener.accept()
                    except TimeoutError:
                        continue
                    with connection:
                        connection.settimeout(5)
                        request = json.loads(connection.makefile("rb").readline())
                        response = {"ok": True, "result": {"instance": label, "args": request}}
                        connection.sendall(json.dumps(response).encode() + b"\n")
            except BaseException as error:
                errors.append(error)

        thread = threading.Thread(target=serve)
        thread.start()
        try:
            yield
        finally:
            stopped.set()
            thread.join(timeout=10)
            assert not thread.is_alive(), "IPC test endpoint did not stop"
            if errors:
                raise errors[0]


def run(binary, args, environment, directory):
    result = subprocess.run([str(binary), *args], env=environment, cwd=directory,
                            timeout=120, text=True, capture_output=True)
    if result.returncode:
        print(result.stdout, end="")
        print(result.stderr, end="")
        result.check_returncode()
    return result


def exercise(directory):
    runtime = directory / "runtime"
    runtime.mkdir(mode=0o700)
    primary = runtime / "flacy-main.sock"
    secondary = runtime / "flacy-secondary.sock"
    explicit = directory / "explicit.sock"
    environment = dict(os.environ, XDG_RUNTIME_DIR=str(runtime), FLACY_SOCKET=str(secondary))

    with instance(primary, "main"), instance(secondary, "secondary"), instance(explicit, "explicit"):
        def selected(options, env=environment):
            response = run(BINARY, [*options, "ctl", "status"], env, directory)
            return json.loads(response.stdout)["instance"]

        assert selected([]) == "secondary"
        assert selected(["--name", "main"]) == "main"
        assert selected(["--name", "secondary"], dict(environment, FLACY_SOCKET=str(primary))) == "secondary"
        assert selected(["--socket", "explicit.sock", "--name", "main"]) == "explicit"
        no_inherited_socket = environment.copy()
        no_inherited_socket.pop("FLACY_SOCKET")
        assert selected([], no_inherited_socket) == "main"
        print("Explicit socket/name, inherited socket and default instance routing passed", flush=True)

    # These paths exist only in the caller's directory. The development launcher
    # must behave like the installed binary when locating and creating files.
    relative_config = "caller-config.toml"
    (directory / relative_config).write_text("startup = []\n")
    for label, binary in (("binary", BINARY), ("launcher", ROOT / "flacy")):
        run(binary, ["--config", relative_config, "check"], environment, directory)
        created = f"created-{label}.toml"
        path = directory / created
        run(binary, ["--config", created, "init"], environment, directory)
        assert path.is_file(), f"{binary} did not create the config relative to its caller"
        assert "[input]" in path.read_text()
    print("Installed binary and development launcher preserve caller-relative config paths", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="flacy-cli-test-") as temporary:
        exercise(Path(temporary))
    print("CLI regression test passed", flush=True)
