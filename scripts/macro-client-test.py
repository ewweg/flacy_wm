#!/usr/bin/env python3
"""Check macro hold ownership without a compositor or a Wayland session."""
from contextlib import ExitStack
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "macros"))
from flacy_macro import Desktop


class RecordingDesktop(Desktop):
    def __init__(self):
        self.events = []
        self.fail_next = None
        super().__init__("/unused/flacy.sock")

    def command(self, *args):
        if args == ("status",):
            return {"isolated": True, "wayland_display": "wayland-test"}
        if args == self.fail_next:
            self.fail_next = None
            raise RuntimeError("IPC failure")
        self.events.append(args)


def key_event(key, state):
    return ("input", "key", key, state)


class HoldTests(unittest.TestCase):
    def test_nested_hold_keeps_outer_key_pressed(self):
        desktop = RecordingDesktop()
        with desktop.hold("Shift_L"):
            with desktop.hold("Shift_L"):
                self.assertEqual(desktop.events, [key_event("Shift_L", "down")])
            self.assertEqual(desktop.events, [key_event("Shift_L", "down")])
            with desktop.hold("a"):
                self.assertEqual(desktop.events[-1], key_event("a", "down"))
            self.assertEqual(desktop.events[-1], key_event("a", "up"))
        self.assertEqual(desktop.events, [
            key_event("Shift_L", "down"), key_event("a", "down"),
            key_event("a", "up"), key_event("Shift_L", "up"),
        ])

    def test_exception_and_sequential_holds_release_once_each(self):
        desktop = RecordingDesktop()
        with desktop.hold("Shift_L"):
            with self.assertRaisesRegex(ValueError, "macro failure"):
                with desktop.hold("Shift_L"):
                    raise ValueError("macro failure")
            self.assertEqual(desktop.events, [key_event("Shift_L", "down")])
        with self.assertRaisesRegex(ValueError, "outer failure"):
            with desktop.hold("Shift_L"):
                raise ValueError("outer failure")
        with desktop.hold("Shift_L"):
            pass
        self.assertEqual(desktop.events, [
            key_event("Shift_L", phase) for phase in ("down", "up") * 3
        ])

    def test_release_invalidates_open_contexts(self):
        desktop = RecordingDesktop()
        with desktop.hold("Shift_L"):
            with desktop.hold("Shift_L"):
                desktop.release()
            with desktop.hold("Shift_L"):
                pass
        self.assertEqual(desktop.events, [
            key_event("Shift_L", "down"), ("input", "release"),
            key_event("Shift_L", "down"), key_event("Shift_L", "up"),
        ])

    def test_old_context_cannot_release_new_context(self):
        desktop = RecordingDesktop()
        with ExitStack() as old, ExitStack() as new:
            old.enter_context(desktop.hold("a"))
            desktop.release()
            new.enter_context(desktop.hold("a"))
            old.close()
            self.assertEqual(desktop.events[-1], key_event("a", "down"))
        self.assertEqual(desktop.events[-1], key_event("a", "up"))
        self.assertEqual(len(desktop.events), 4)

    def test_separate_desktops_own_their_holds(self):
        first, second = RecordingDesktop(), RecordingDesktop()
        with first.hold("a"):
            with second.hold("a"):
                pass
            self.assertEqual(first.events, [key_event("a", "down")])
            self.assertEqual(second.events, [key_event("a", "down"), key_event("a", "up")])

    def test_failed_down_does_not_create_a_hold(self):
        desktop = RecordingDesktop()
        desktop.fail_next = key_event("a", "down")
        with self.assertRaisesRegex(RuntimeError, "IPC failure"):
            with desktop.hold("a"):
                self.fail("A failed down entered the macro body")
        with desktop.hold("a"):
            pass
        self.assertEqual(desktop.events, [key_event("a", "down"), key_event("a", "up")])

    def test_failed_release_keeps_open_hold_ownership(self):
        desktop = RecordingDesktop()
        with desktop.hold("a"):
            desktop.fail_next = ("input", "release")
            with self.assertRaisesRegex(RuntimeError, "IPC failure"):
                desktop.release()
        self.assertEqual(desktop.events, [key_event("a", "down"), key_event("a", "up")])


if __name__ == "__main__":
    unittest.main()
