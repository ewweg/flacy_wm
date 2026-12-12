"""A finite demonstration that types into an isolated terminal and reads its screen."""
import os
import time
from pathlib import Path
from flacy_macro import Desktop
from PIL import ImageChops

desktop = Desktop()
desktop.wait_window("foot")
try:
    before = desktop.screenshot()
    desktop.type("printf 'Flacy macro is running independently\\n'")
    desktop.press("Return")
    # Visual observations execute in this Python process. Replace this predicate
    # with OCR or template matching without blocking the compositor or your seat.
    desktop.wait_image(lambda image: ImageChops.difference(before, image).getbbox())
    for _ in range(5):
        desktop.type("printf 'background tick\\n'")
        desktop.press("Return")
        time.sleep(1)
    image_path = Path(os.environ["XDG_RUNTIME_DIR"]) / "flacy-macro-example.png"
    desktop.screenshot().save(image_path)
    print(image_path, flush=True)
finally:
    desktop.release()
