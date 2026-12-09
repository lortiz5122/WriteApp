#!/usr/bin/env python3
"""End-to-end check of the installed write.app in Notes, Mail, Safari, Chrome and Word.

Run with the project venv (pyobjc):  ../.venv/bin/python scripts/e2e_apps.py [App ...]
For each app it makes one scratch field (a new note, an unsent message, a local test page, a
new document) with the same faulty text, then checks that write underlines it, that the
assistant opens from the menu bar, and that Fix all previews, applies and leaves nothing to
fix. Every scratch item is closed or deleted without saving; apps it launched are quit; the
app that was in front gets focus back. It takes the screen for about a minute per app.
"""

import os
import subprocess
import sys
import tempfile
import time

import AppKit
import ApplicationServices as AX
import Quartz

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import e2e_textedit as t  # noqa: E402  (shared helpers)

TEXT = "Their is a eror in this sentense. We was late becuase of the meeting."
results = t.results


def osa(script):
    return subprocess.run(["osascript", "-e", script], capture_output=True, text=True).stdout.strip()


def running(name):
    return bool(subprocess.run(["pgrep", "-x", name], capture_output=True).stdout.strip())


def pid_of(name):
    out = subprocess.run(["pgrep", "-x", name], capture_output=True, text=True).stdout.split()
    return int(out[0]) if out else None


def focused(pid):
    return t.ax_get(AX.AXUIElementCreateApplication(pid), "AXFocusedUIElement")


def value(el):
    """The element's text: AXValue, or for a web editor (Mail's body) its static texts."""
    v = t.ax_get(el, "AXValue") if el else None
    if isinstance(v, str) and v:
        return v
    if el is not None and t.ax_get(el, "AXRole") == "AXWebArea":
        return "".join(t.ax_get(c, "AXValue") or "" for c in walk(el, 0) if t.ax_get(c, "AXRole") == "AXStaticText")
    return v if isinstance(v, str) else ""


def find_editable(pid, needle):
    """The editable element in the app's front window whose text contains `needle`."""
    app = AX.AXUIElementCreateApplication(pid)
    for w in t.ax_get(app, "AXWindows") or []:
        for el in walk(w, 0):
            if t.ax_get(el, "AXRole") in ("AXTextArea", "AXTextField", "AXWebArea", "AXGroup") and needle in value(el):
                return el
    return None


def walk(el, depth):
    yield el
    if depth > 30:
        return
    for c in t.ax_get(el, "AXChildren") or []:
        yield from walk(c, depth + 1)


def focus_field(pid, needle):
    el = wait_for(lambda: find_editable(pid, needle), 12)
    if el:
        if t.ax_get(el, "AXRole") == "AXWebArea":
            # Mail's body does not take AXFocused; click at the end of its first line.
            ok, r = AX.AXValueGetValue(t.ax_get(el, "AXFrame"), AX.kAXValueCGRectType, None)
            t.click(r.origin.x + 30, r.origin.y + 12)
            time.sleep(0.5)
        else:
            AX.AXUIElementSetAttributeValue(el, "AXFocused", True)
            time.sleep(0.4)
            n = len(value(el).encode("utf-16-le")) // 2
            t.select(el, n, 0)
    return el


def wait_for(pred, timeout, step=0.3):
    return t.wait(pred, timeout, step)


def open_assistant():
    return t.menu_press("Open write") and t.wait(t.assistant_visible, 5)


def close_without_saving(pid, title):
    """Close the app's window named `title` and answer "Don't Save"."""
    app = AX.AXUIElementCreateApplication(pid)
    for w in t.ax_get(app, "AXWindows") or []:
        if t.ax_get(w, "AXTitle") != title:
            continue
        AX.AXUIElementPerformAction(t.ax_get(w, "AXCloseButton"), "AXPress")
        time.sleep(1.2)
        # Only the closed window's own sheet or a dialog: never another document's buttons.
        for win in t.ax_get(app, "AXWindows") or [w]:
            if win != w and t.ax_get(win, "AXSubrole") not in ("AXDialog", "AXSystemDialog"):
                continue
            for el in walk(win, 0):
                if t.ax_get(el, "AXRole") == "AXButton" and t.ax_get(el, "AXTitle") in ("Don’t Save", "Don't Save", "Delete"):
                    AX.AXUIElementPerformAction(el, "AXPress")
                    return True
        return True
    return False


def close_assistant():
    pid = t.write_pid()
    for win in t.ax_get(AX.AXUIElementCreateApplication(pid), "AXWindows") or []:
        if t.ax_get(win, "AXTitle") == "write" and t.ax_get(win, "AXCloseButton"):
            AX.AXUIElementPerformAction(t.ax_get(win, "AXCloseButton"), "AXPress")


def exercise(name, pid):
    """The checks every app gets, once its scratch field holds TEXT and has focus."""
    # The analysis may land before this point, so read the latest one in the whole log.
    alerts = wait_for(lambda: (lambda a: a if a and a[0] != "0" else None)(t.latest_alerts(0)), 20)
    t.check(f"{name}: write finds the errors", alerts, alerts[0] + " suggestions" if alerts else "none")
    marks = wait_for(lambda: t.latest_marks(0), 5)
    t.check(f"{name}: underlines drawn under them", marks, f"{len(marks or [])} underlines")
    if not open_assistant():
        t.check(f"{name}: assistant opens from the menu bar", False)
        return
    t.check(f"{name}: assistant opens from the menu bar", "Accept" in t.write_buttons() or "Fix all" in t.write_buttons(),
            str(sorted(t.write_buttons()))[:200])
    t.shot(f"{name}_assistant", t.assistant_visible())
    t.press("Fix all")
    apply = wait_for(t.apply_button, 120, 0.5)
    t.check(f"{name}: Fix all shows its preview", apply, str(apply))
    if apply:
        t.shot(f"{name}_preview", t.assistant_visible())
        mark = t.log_size()
        t.press(apply)
        time.sleep(1.5)
        read = lambda: value(find_editable(pid, "meeting") or focused(pid))
        fixed = lambda v: v if all(w not in v for w in ("eror", "becuase", "We was", "Their is", " a error")) else None
        text = wait_for(lambda: fixed(read()), 5) or read()
        t.check(f"{name}: Fix all applied", fixed(text), repr(text)[:160])
        left = wait_for(lambda: t.latest_alerts(mark), 12)
        t.check(f"{name}: nothing left to fix", left and left[0] == "0", str(left)[:160])
    close_assistant()


def html_file():
    d = tempfile.mkdtemp(prefix="write-e2e-")
    path = os.path.join(d, "write-test.html")
    with open(path, "w") as f:
        f.write(f"<!doctype html><title>write test</title><textarea id=t autofocus rows=6 cols=70>{TEXT}</textarea>")
    return path


def run_notes():
    launched = not running("Notes")
    nid = osa(f'tell application "Notes"\nset n to make new note with properties {{body:"{TEXT}"}}\nshow n\nactivate\nreturn id of n\nend tell')
    time.sleep(2)
    try:
        pid = pid_of("Notes")
        if focus_field(pid, "sentense"):
            exercise("Notes", pid)
        else:
            t.check("Notes: scratch note focused", False)
    finally:
        if nid:
            osa(f'tell application "Notes" to delete note id "{nid}"')
        if launched:
            osa('tell application "Notes" to quit')


def run_mail():
    launched = not running("Mail")
    osa(f'tell application "Mail"\nset m to make new outgoing message with properties {{visible:true, subject:"write test", content:"{TEXT}"}}\nactivate\nend tell')
    time.sleep(3)
    try:
        pid = pid_of("Mail")
        if focus_field(pid, "sentense"):
            exercise("Mail", pid)
        else:
            t.check("Mail: scratch message focused", False)
    finally:
        osa('tell application "Mail" to close (every window whose name contains "write test") saving no')
        osa('tell application "Mail" to delete (every outgoing message whose subject is "write test")')
        if launched:
            osa('tell application "Mail" to quit')


def run_browser(app, proc):
    path = html_file()
    launched = not running(proc)
    subprocess.run(["open", "-a", app, path])
    time.sleep(3)
    try:
        pid = pid_of(proc)
        if focus_field(pid, "sentense"):
            exercise(app, pid)
        else:
            t.check(f"{app}: test page field focused", False)
    finally:
        if app == "Safari":
            osa('tell application "Safari" to close (every tab of every window whose name is "write test")')
        else:
            osa('tell application "Google Chrome" to close (every tab of every window whose title is "write test")')
        if launched:
            osa(f'tell application "{app}" to quit')


def run_word():
    launched = not running("Microsoft Word")
    name = osa(f'tell application "Microsoft Word"\nactivate\nset d to make new document\nset content of text object of d to "{TEXT}"\nreturn name of d\nend tell')
    time.sleep(3)
    pid = pid_of("Microsoft Word")
    try:
        if focus_field(pid, "sentense"):
            exercise("Word", pid)
        else:
            t.check("Word: scratch document focused", False)
    finally:
        if name:
            close_without_saving(pid, name)
        if launched:
            osa('tell application "Microsoft Word" to quit saving no')


RUNS = {
    "Notes": run_notes,
    "Mail": run_mail,
    "Safari": lambda: run_browser("Safari", "Safari"),
    "Chrome": lambda: run_browser("Google Chrome", "Google Chrome"),
    "Word": run_word,
}


def main():
    open("/tmp/writ-snap", "w").close()
    front = AppKit.NSWorkspace.sharedWorkspace().frontmostApplication()
    try:
        for name in sys.argv[1:] or list(RUNS):
            try:
                RUNS[name]()
            except Exception as e:  # one app failing must not stop the others
                t.check(f"{name}: ran without error", False, repr(e))
            close_assistant()
    finally:
        for code in (59, 62, 56, 60, 55):
            up = Quartz.CGEventCreateKeyboardEvent(None, code, False)
            Quartz.CGEventSetFlags(up, 0)
            Quartz.CGEventPost(Quartz.kCGHIDEventTap, up)
        if front:
            front.activateWithOptions_(0)
        if os.path.exists("/tmp/writ-snap"):
            os.remove("/tmp/writ-snap")
    failed = [n for n, ok in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
