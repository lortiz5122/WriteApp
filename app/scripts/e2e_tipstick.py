#!/usr/bin/env python3
"""Check that a hover tip never stays on screen after its view goes (router task 446).

The operator clicked "The Everyday Voice" in the Humanizer; the click rebuilt the page, the
button under the pointer was removed, AppKit sent no mouseExited, and the tip "The Everyday
Voice: Sound clear and balanced in any context" stayed on screen for good.

This hovers that voice in the installed write.app (on a scratch TextEdit document), clicks it
with a real mouse click, then moves the pointer away, and reads whether write's tip window is
still on screen each time. TextEdit's document is closed without saving; the pointer and the
app that was in front are put back.

Cost: each run starts one Humanizer rewrite and one proofread, two model calls on the
operator's API key. Run it only when the tip code changes.

Run with the project venv (pyobjc):  ../.venv/bin/python scripts/e2e_tipstick.py
"""

import os
import sys
import time

import AppKit
import ApplicationServices as AX
import Quartz

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import e2e_apps as a  # noqa: E402
import e2e_textedit as t  # noqa: E402

DOC = "write tip test"
VOICE = "The Everyday Voice"


def tip_on_screen():
    """write's hover-tip panel (window level 1001) is on screen."""
    pid = t.write_pid()
    for w in Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionOnScreenOnly, Quartz.kCGNullWindowID):
        if w.get("kCGWindowOwnerPID") == pid and w.get("kCGWindowLayer") == 1001:
            return True
    return False


def move_mouse(x, y):
    e = Quartz.CGEventCreateMouseEvent(None, Quartz.kCGEventMouseMoved, (x, y), Quartz.kCGMouseButtonLeft)
    Quartz.CGEventSetFlags(e, 0)
    Quartz.CGEventPost(Quartz.kCGHIDEventTap, e)


def center(el):
    ok, p = AX.AXValueGetValue(t.ax_get(el, "AXPosition"), AX.kAXValueCGPointType, None)
    ok2, s = AX.AXValueGetValue(t.ax_get(el, "AXSize"), AX.kAXValueCGSizeType, None)
    return p.x + s.width / 2, p.y + s.height / 2


def close_assistant():
    pid = t.write_pid()
    for win in t.ax_get(AX.AXUIElementCreateApplication(pid), "AXWindows") or []:
        if (t.ax_get(win, "AXTitle") or "").startswith("write") and t.ax_get(win, "AXCloseButton"):
            AX.AXUIElementPerformAction(t.ax_get(win, "AXCloseButton"), "AXPress")


def main():
    front = AppKit.NSWorkspace.sharedWorkspace().frontmostApplication()
    start = Quartz.CGEventGetLocation(Quartz.CGEventCreate(None))
    launched = not a.running("TextEdit")
    try:
        t.release_modifiers()
        a.osa(f'tell application "TextEdit"\nactivate\nmake new document with properties {{name:"{DOC}", text:"I has a eror in this sentense. Its a shame we was late."}}\nend tell')
        time.sleep(2)
        pid = a.pid_of("TextEdit")
        t.check("scratch document focused", a.focus_field(pid, "shame"))
        time.sleep(1.5)
        t.check("assistant opens", a.open_assistant())
        time.sleep(1)
        t.check("Humanizer opens from the rail", t.press_described("Humanizer"))
        el = t.wait(lambda: t.write_buttons().get(VOICE), 5)
        t.check(f"{VOICE} listed", el)
        if not el:
            return
        x, y = center(el)
        mark = t.log_size()
        move_mouse(x + 3, y + 3)
        time.sleep(0.15)
        move_mouse(x, y)
        time.sleep(1.0)
        t.check(f"hovering {VOICE} shows its tip", tip_on_screen() and f"tip: {VOICE}" in t.log_since(mark))
        t.click(x, y)
        # The click must rebuild the page (the voice starts). A click that did not land is
        # pressed through Accessibility instead, with the pointer still on the button.
        if not t.wait(lambda: f"humanizer: {VOICE}" in t.log_since(mark), 3):
            print("the click did not start the voice: pressed through Accessibility")
            AX.AXUIElementPerformAction(el, "AXPress")
        t.check("the voice started (the page was rebuilt)", t.wait(lambda: f"humanizer: {VOICE}" in t.log_since(mark), 3))
        time.sleep(1.5)
        after_click = tip_on_screen()
        print(f"tip on screen 1.5 s after the click: {after_click}")
        move_mouse(start.x, start.y)
        time.sleep(1.5)
        after_leave = tip_on_screen()
        print(f"tip on screen 1.5 s after the pointer left: {after_leave}")
        t.check("tip gone after the click rebuilt the page", not after_click)
        t.check("tip gone after the pointer left", not after_leave)
        print("log:", " | ".join(l for l in t.log_since(mark).splitlines() if l.startswith(("tip", "humanizer"))))
    finally:
        move_mouse(start.x, start.y)
        close_assistant()
        a.osa(f'tell application "TextEdit" to close (every document whose name contains "{DOC}") saving no')
        if launched:
            a.osa('tell application "TextEdit" to quit saving no')
        t.release_modifiers()
        if front:
            front.activateWithOptions_(0)
    failed = [n for n, ok in t.results if not ok]
    print("RESULT:", "PASS" if not failed else f"FAIL ({', '.join(failed)})")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
