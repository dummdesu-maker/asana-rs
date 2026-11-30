#!/usr/bin/env python3
"""Send wheel notches to the running Asana window (Windows, manual probe).

This injects input; it cannot prove a pane moved. Run it against a visible
window and confirm the scroll position yourself.
"""

import argparse
import ctypes
import sys
import time
from ctypes import wintypes

MOUSEEVENTF_WHEEL = 0x0800
WHEEL_DELTA = 120


def find_window(title):
    user32 = ctypes.WinDLL("user32", use_last_error=True)
    matches = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def visit(hwnd, _):
        if not user32.IsWindowVisible(hwnd):
            return True
        length = user32.GetWindowTextLengthW(hwnd)
        buffer = ctypes.create_unicode_buffer(length + 1)
        user32.GetWindowTextW(hwnd, buffer, length + 1)
        if title.lower() in buffer.value.lower():
            matches.append(hwnd)
        return True

    user32.EnumWindows(visit, 0)
    return matches[0] if matches else None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--title", default="Asana", help="window title substring")
    parser.add_argument("--notches", type=int, default=5, help="wheel notches, negative scrolls up")
    args = parser.parse_args()

    user32 = ctypes.WinDLL("user32", use_last_error=True)
    hwnd = find_window(args.title)
    if hwnd is None:
        sys.exit(f"no visible window matching {args.title!r}")

    rect = wintypes.RECT()
    if not user32.GetClientRect(hwnd, ctypes.byref(rect)):
        sys.exit(f"GetClientRect failed: {ctypes.get_last_error()}")
    point = wintypes.POINT(rect.right // 2, rect.bottom // 2)
    if not user32.ClientToScreen(hwnd, ctypes.byref(point)):
        sys.exit(f"ClientToScreen failed: {ctypes.get_last_error()}")

    user32.SetForegroundWindow(hwnd)
    user32.SetCursorPos(point.x, point.y)
    for _ in range(abs(args.notches)):
        user32.mouse_event(
            MOUSEEVENTF_WHEEL,
            0,
            0,
            -WHEEL_DELTA if args.notches > 0 else WHEEL_DELTA,
            0,
        )
        time.sleep(0.05)

    print(f"sent {args.notches} wheel notches to {args.title!r} at ({point.x}, {point.y})")


if __name__ == "__main__":
    main()
