#!/usr/bin/env python3
"""Open and close an isolated Flacy window inside the current Wayland session."""
import argparse
import json
import os
import shlex
from pathlib import Path
import subprocess
import sys
import tempfile
import time
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'macros'))
from flacy_macro import Desktop
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--image', type=Path, default=Path('/tmp/flacy-nested-glass.png'))
parser.add_argument('--close-from-host', action='store_true',
                    help='close only this test window through niri and verify graceful shutdown')
args = parser.parse_args()
binary = os.environ.get('FLACY_BINARY', str(ROOT / 'target/debug/flacy'))
name = f'nested-check-{os.getpid()}'
socket = Path(os.environ['XDG_RUNTIME_DIR']) / f'flacy-{name}.sock'
with tempfile.TemporaryDirectory(prefix='flacy-nested-check-') as directory:
    directory = Path(directory)
    config = directory / 'config.toml'
    config.write_text('startup = []\n')
    with (directory / 'log').open('w+') as log:
        process = subprocess.Popen([binary, '--config', str(config), '--name', name,
            'run', '--backend', 'nested', '--isolated', '--mod-key', 'Alt', '--command',
            'foot --app-id=flacy-preview sh'], stdout=log, stderr=log)
        try:
            deadline = time.monotonic() + 20
            while not socket.exists():
                if process.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError('nested compositor failed startup')
                time.sleep(.05)
            desktop = Desktop(str(socket))
            first = desktop.wait_window('flacy-preview')
            first_marker = directory / 'first-input'
            desktop.type("printf 'Flacy / Rust + Smithay\\nInfinite desktop | independent macros\\n'; printf first > " + shlex.quote(str(first_marker)))
            desktop.press('Return')
            deadline = time.monotonic() + 10
            while not first_marker.exists():
                if time.monotonic() > deadline:
                    raise RuntimeError('First nested terminal did not receive macro text')
                time.sleep(.05)
            assert first_marker.read_text() == 'first'
            desktop.command('spawn', 'foot', '--app-id=flacy-preview-two', 'sh')
            second = desktop.wait_window('flacy-preview-two')
            second_marker = directory / 'second-input'
            desktop.type("printf 'Window groups + ribbons\\nus / ru: Alt+Shift\\n'; printf second > " + shlex.quote(str(second_marker)))
            desktop.press('Return')
            deadline = time.monotonic() + 10
            while not second_marker.exists():
                if time.monotonic() > deadline:
                    raise RuntimeError('Second nested terminal did not receive macro text')
                time.sleep(.05)
            assert second_marker.read_text() == 'second'
            desktop.command('attach', 'left', first['id'])
            desktop.command('zoom', .5)
            desktop.command('focus', first['id'])
            desktop.command('theme', 'glass')
            time.sleep(.5)
            image = desktop.screenshot()
            assert image.width > 0 and image.height > 0
            image.save(args.image)
            assert desktop.command('status')['shader_error'] is None
            if args.close_from_host:
                windows = json.loads(subprocess.check_output(
                    ['niri', 'msg', '--json', 'windows'], text=True, timeout=5))
                own_windows = [window for window in windows if window.get('pid') == process.pid]
                assert len(own_windows) == 1, 'Cannot identify this test process in the host compositor'
                subprocess.run(['niri', 'msg', 'action', 'close-window', '--id',
                                str(own_windows[0]['id'])], check=True, timeout=5)
            else:
                desktop.command('quit')
            assert process.wait(timeout=10) == 0
            print(f'Nested niri backend passed: {image.width}x{image.height}; {args.image}')
        except BaseException:
            log.flush()
            log.seek(0)
            print(log.read())
            raise
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
