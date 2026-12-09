#!/usr/bin/env python3
"""End-to-end check of the installed write.app against a scratch TextEdit document.

Run with the project venv (pyobjc):  ../.venv/bin/python scripts/e2e_textedit.py
It opens one new, untitled TextEdit document, drives write through real clicks, keys and
Accessibility presses, prints PASS/FAIL per check, then closes the document without saving
and gives focus back to the app that was in front. Nothing is saved anywhere.
"""

import json
import os
import re
import subprocess
import sys
import time

import AppKit
import ApplicationServices as AX
import Quartz

LOG = "/tmp/writ.log"
SETTINGS = os.path.expanduser("~/Library/Application Support/io.write.app/settings.json")
results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok)))
    print(f"{'PASS' if ok else 'FAIL'}  {name}  {detail}", flush=True)


def osa(script):
    out = subprocess.run(["osascript", "-e", script], capture_output=True, text=True)
    return out.stdout.strip()


def log_since(mark):
    with open(LOG, "rb") as f:
        f.seek(mark)
        return f.read().decode("utf-8", "replace")


def log_size():
    return os.path.getsize(LOG) if os.path.exists(LOG) else 0


def wait(pred, timeout, step=0.2):
    end = time.time() + timeout
    while time.time() < end:
        v = pred()
        if v:
            return v
        time.sleep(step)
    return None


def ax_get(el, attr):
    err, v = AX.AXUIElementCopyAttributeValue(el, attr, None)
    return v if err == 0 else None


def write_pid():
    out = subprocess.run(["pgrep", "-f", "/Applications/write.app/Contents/MacOS/write"],
                         capture_output=True, text=True).stdout.split()
    return int(out[0]) if out else None


def walk(el, depth=0):
    yield el
    if depth > 8:
        return
    for c in ax_get(el, "AXChildren") or []:
        yield from walk(c, depth + 1)


def write_buttons():
    pid = write_pid()
    if not pid:
        return {}
    app = AX.AXUIElementCreateApplication(pid)
    found = {}
    for w in ax_get(app, "AXWindows") or []:
        for el in walk(w):
            if ax_get(el, "AXRole") == "AXButton":
                t = ax_get(el, "AXTitle") or ""
                if t:
                    found.setdefault(t, el)
    return found


TONE_LABELS = {"Confident", "Friendly", "Formal", "Informal", "Optimistic", "Worried", "Joyful", "Curious",
               "Assertive", "Appreciative", "Neutral", "Direct", "Excited", "Respectful", "Sad", "Encouraging",
               "Concerned", "Forceful", "Disapproving", "Accusatory", "Egocentric", "Unassuming", "Cautionary",
               "Admiring", "Thoughtful", "Serious", "Surprised", "Defensive", "Regretful", "Loving", "Confused",
               "Apologetic", "Dissatisfied", "Angry", "Sincere", "Informative", "Unfriendly"}


def walk_write():
    pid = write_pid()
    if not pid:
        return []
    out = []
    for w in ax_get(AX.AXUIElementCreateApplication(pid), "AXWindows") or []:
        out.extend(walk(w))
    return out


def write_texts():
    return {v for el in walk_write() for v in [ax_get(el, "AXValue")] if isinstance(v, str)}


def press_described(desc):
    """Press one of write's image buttons (the assistant rail) by its accessibility description."""
    for el in walk_write():
        if ax_get(el, "AXRole") == "AXButton" and desc in ((ax_get(el, "AXDescription") or "") + (ax_get(el, "AXHelp") or "")):
            return AX.AXUIElementPerformAction(el, "AXPress") == 0
    return False


def press(title, timeout=5):
    el = wait(lambda: write_buttons().get(title), timeout)
    if not el:
        return False
    return AX.AXUIElementPerformAction(el, "AXPress") == 0


def window_of_width(width):
    wins = Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionOnScreenOnly, Quartz.kCGNullWindowID)
    for w in wins:
        if w.get("kCGWindowOwnerName") == "write":
            b = w.get("kCGWindowBounds", {})
            if abs(b.get("Width", 0) - width) < 1:
                return b
    return None


def card_visible():
    return window_of_width(400)


def assistant_visible():
    """The docked assistant: 450 pt wide, like Grammarly's."""
    return window_of_width(450)


def apply_button():
    return next((t for t in write_buttons() if t.startswith("Apply all") or t == "Apply 1 change"), None)


SHOTS = os.environ.get("E2E_SHOTS")


def shot(name, rect=None):
    """Save a screenshot of write's card (or `rect`) when E2E_SHOTS names a folder."""
    if not SHOTS:
        return
    b = rect or card_visible()
    if not b:
        return
    # Quartz capture (screencapture is refused to processes without its own grant).
    rect = Quartz.CGRectMake(b["X"] - 10, b["Y"] - 10, b["Width"] + 20, b["Height"] + 20)
    img = Quartz.CGWindowListCreateImage(rect, Quartz.kCGWindowListOptionOnScreenOnly, 0, 0)
    if img is None:
        return
    url = AppKit.NSURL.fileURLWithPath_(os.path.join(SHOTS, name + ".png"))
    dest = Quartz.CGImageDestinationCreateWithURL(url, "public.png", 1, None)
    Quartz.CGImageDestinationAddImage(dest, img, None)
    Quartz.CGImageDestinationFinalize(dest)


def pill_frame():
    wins = Quartz.CGWindowListCopyWindowInfo(Quartz.kCGWindowListOptionOnScreenOnly, Quartz.kCGNullWindowID)
    for w in wins:
        b = w.get("kCGWindowBounds", {})
        if w.get("kCGWindowOwnerName") == "write" and abs(b.get("Width", 0) - 94) < 1:
            return b
    return None


def click(x, y):
    for kind in (Quartz.kCGEventLeftMouseDown, Quartz.kCGEventLeftMouseUp):
        e = Quartz.CGEventCreateMouseEvent(None, kind, (x, y), Quartz.kCGMouseButtonLeft)
        Quartz.CGEventSetFlags(e, 0)
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, e)
        time.sleep(0.05)


def release_modifiers():
    """Key-ups for Control, Shift, Option and Command, so a synthetic shortcut never leaves a
    modifier held for the next click (a held Control turns a click into a right-click)."""
    for code in (59, 62, 56, 60, 58, 61, 55, 54):
        up = Quartz.CGEventCreateKeyboardEvent(None, code, False)
        Quartz.CGEventSetFlags(up, 0)
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, up)
    time.sleep(0.05)


def key(code, flags=0):
    for down in (True, False):
        e = Quartz.CGEventCreateKeyboardEvent(None, code, down)
        Quartz.CGEventSetFlags(e, flags)
        Quartz.CGEventPost(Quartz.kCGHIDEventTap, e)
        time.sleep(0.03)
    if flags:
        release_modifiers()


def hotkey():
    key(47, Quartz.kCGEventFlagMaskControl | Quartz.kCGEventFlagMaskShift)


def ensure_front(doc):
    """Bring the scratch document's window to the front of TextEdit and TextEdit to the front."""
    osa(f'tell application "TextEdit"\nset index of window id {doc} to 1\nactivate\nend tell')
    time.sleep(0.3)


def textedit_field():
    pid = int(osa('tell application "System Events" to get unix id of process "TextEdit"'))
    app = AX.AXUIElementCreateApplication(pid)
    return ax_get(app, "AXFocusedUIElement")


# The scratch document is addressed through its window id: TextEdit may rename an untitled
# document while the test runs, so its name is not a stable handle.
def doc_text(wid):
    return osa(f'tell application "TextEdit" to get text of document of window id {wid}')


def set_doc_text(wid, text):
    t = text.replace("\\", "\\\\").replace('"', '\\"')
    osa(f'tell application "TextEdit" to set text of document of window id {wid} to "{t}"')


def latest_marks(since):
    found = re.findall(r"^marks (\[.*\])$", log_since(since), re.M)
    if not found:
        return None
    return [tuple(float(v) for v in m) for m in re.findall(r"\((\d+), ([-\d.]+), ([-\d.]+), ([-\d.]+), ([-\d.]+)\)", found[-1])]


def latest_alerts(since):
    found = re.findall(r"^alerts=(\d+) (.*)$", log_since(since), re.M)
    return found[-1] if found else None


def bounds(field, loc, length):
    r = AX.CFRange(loc, length)
    v = AX.AXValueCreate(AX.kAXValueCFRangeType, r)
    err, b = AX.AXUIElementCopyParameterizedAttributeValue(field, "AXBoundsForRange", v, None)
    ok, rect = AX.AXValueGetValue(b, AX.kAXValueCGRectType, None)
    return rect


def utf16_index(s, sub):
    i = s.index(sub)
    return len(s[:i].encode("utf-16-le")) // 2


def select(field, loc, length):
    v = AX.AXValueCreate(AX.kAXValueCFRangeType, AX.CFRange(loc, length))
    return AX.AXUIElementSetAttributeValue(field, "AXSelectedTextRange", v) == 0


def settings():
    with open(SETTINGS) as f:
        return json.load(f)


def menu_press(title_prefix):
    """Open write's menu-bar menu through AX and press the first item starting with the text."""
    pid = write_pid()
    app = AX.AXUIElementCreateApplication(pid)
    bar = ax_get(app, "AXExtrasMenuBar")
    item = (ax_get(bar, "AXChildren") or [None])[0] if bar else None
    if not item:
        return False
    AX.AXUIElementPerformAction(item, "AXPress")
    time.sleep(0.4)
    for el in walk(item):
        if ax_get(el, "AXRole") == "AXMenuItem" and (ax_get(el, "AXTitle") or "").startswith(title_prefix):
            return AX.AXUIElementPerformAction(el, "AXPress") == 0
    key(53)  # close the menu
    return False


def main():
    open("/tmp/writ-snap", "w").close()  # write saves PNGs of its card and button while this exists
    front = AppKit.NSWorkspace.sharedWorkspace().frontmostApplication()
    doc = None
    try:
        start = log_size()
        doc = osa('tell application "TextEdit"\nmake new document\nactivate\nreturn id of front window\nend tell')
        time.sleep(0.8)
        text = "It’s a test 😀 of the app. Their is a eror in this sentense. He go to school yesterday."
        set_doc_text(doc, text)
        field = wait(textedit_field, 3)

        # 1. Underlines appear on the right words, including after a curly quote and emoji.
        a = wait(lambda: latest_alerts(start), 8)
        check("alerts appear after typing stops", a, a[0] + " alerts" if a else "")
        marks = wait(lambda: latest_marks(start), 4)
        loc = utf16_index(text, "eror")
        want = bounds(field, loc, 4)
        hit = [m for m in marks or [] if abs(m[1] - want.origin.x) < 2 and abs(m[3] - want.size.width) < 2]
        check("underline sits under 'eror' (UTF-16 offsets past ’ and 😀)", hit,
              f"want x={want.origin.x:.0f} w={want.size.width:.0f}; marks={marks}")

        ensure_front(doc)
        field = textedit_field()
        # 2. Typing more text: underlines follow without re-analysis lag.
        mark = log_size()
        AX.AXUIElementSetAttributeValue(field, "AXSelectedTextRange",
                                        AX.AXValueCreate(AX.kAXValueCFRangeType, AX.CFRange(0, 0)))
        osa('tell application "System Events" to keystroke "Hi. "')
        time.sleep(0.4)
        moved = latest_marks(mark)
        text2 = doc_text(doc)
        want2 = bounds(field, utf16_index(text2, "eror"), 4)
        ok = moved and any(abs(m[1] - want2.origin.x) < 2 and abs(m[2] - want2.origin.y) < 2 for m in moved)
        check("underlines move with an edit before the settle", ok, f"marks={moved}")
        wait(lambda: latest_alerts(mark), 8)
        time.sleep(0.5)

        ensure_front(doc)
        field = textedit_field()
        # 3. Click on the 'eror' underline opens the card; Apply fixes exactly that word.
        text2 = doc_text(doc)
        r = bounds(field, utf16_index(text2, "eror"), 4)
        click(r.origin.x + r.size.width / 2, r.origin.y + r.size.height - 2)
        card = wait(card_visible, 4)
        check("click on underline opens the card", card, str(card))
        btns = write_buttons()
        check("card shows the fix chips, Dismiss, Add to dictionary and quick rewrites",
              all(t in btns for t in ["error", "Dismiss", "Add to dictionary", "Improve sentence",
                                       "Concise sentence", "Formal sentence", "Friendly sentence", "More…"]),
              str(sorted(btns)))
        shot("card_alert")
        press("error")
        time.sleep(0.5)
        after = doc_text(doc)
        check("Apply replaced exactly that word", after == text2.replace("eror", "error", 1), repr(after))
        check("card closed after Apply", not card_visible())

        ensure_front(doc)
        field = textedit_field()
        # 4. Dismiss hides a suggestion.
        mark = log_size()
        wait(lambda: latest_alerts(mark), 8)
        time.sleep(0.4)
        cur = doc_text(doc)
        r = bounds(field, utf16_index(cur, "sentense"), 8)
        before = latest_marks(start) or []
        click(r.origin.x + r.size.width / 2, r.origin.y + r.size.height - 2)
        wait(card_visible, 4)
        press("Dismiss")
        time.sleep(0.6)
        after_marks = latest_marks(start) or []
        gone = not any(abs(m[1] - r.origin.x) < 2 for m in after_marks)
        check("Dismiss removes that underline, keeps the others, closes the card",
              gone and len(after_marks) == len(before) - 1 and not card_visible(),
              f"before={before} after={after_marks}")

        ensure_front(doc)
        field = textedit_field()
        # 5. Clicking elsewhere and Escape close the card.
        hotkey()
        check("Ctrl+Shift+. opens the card", wait(card_visible, 4))
        btns = write_buttons()
        check("  -> with all 11 rewrite actions", all(t in btns for t in
              ["Fix all", "Improve", "Professional", "Confident", "Friendly", "Diplomatic", "Concise", "Formal", "Casual", "Ideas", "Review"]),
              str(sorted(btns)))
        shot("card_selection")
        key(53)
        check("Escape closes the card", wait(lambda: not card_visible(), 2))
        r = bounds(field, 0, 1)
        hotkey()
        wait(card_visible, 4)
        click(r.origin.x + 2, r.origin.y + r.size.height / 2)
        check("click outside closes the card", wait(lambda: not card_visible(), 2))

        ensure_front(doc)
        field = textedit_field()
        # 6. Tone rewrite on a selection replaces only the selection.
        cur = doc_text(doc)
        sent = "He go to school yesterday."
        s0 = utf16_index(cur, sent)
        select(field, s0, len(sent))
        hotkey()
        wait(card_visible, 4)
        press("Professional")
        ok = wait(lambda: write_buttons().get("Replace selection"), 60, 0.5)
        check("Professional tone returns a rewrite", ok)
        if ok:
            press("Replace selection")
            time.sleep(0.6)
            new = doc_text(doc)
            check("Replace selection changed only that sentence",
                  sent not in new and new.startswith(cur[:cur.index(sent)]), repr(new))

        ensure_front(doc)
        field = textedit_field()
        # 7. Fix all on a selection: a preview of every change first, nothing edited until Apply.
        body = "Their going too the store. We was late becuase of the meeting.\n\nI has a apple."
        set_doc_text(doc, body)
        time.sleep(0.8)
        select(field, 0, len(body.encode("utf-16-le")) // 2)
        hotkey()
        wait(card_visible, 4)
        press("Fix all")
        ok = wait(apply_button, 120, 0.5)
        check("Fix all shows a preview with Apply and Cancel", ok and "Cancel" in write_buttons(), str(ok))
        check("  -> the preview changed nothing yet", doc_text(doc) == body)
        shot("card_fixall_preview")
        if ok:
            mark = log_size()
            press(ok)
            time.sleep(0.8)
            fixed = doc_text(doc)
            good = ("going to the store" in fixed and "We were late" in fixed and "because" in fixed
                    and "an apple" in fixed and "\n\n" in fixed)
            check("Fix all applied: errors fixed, paragraphs kept", good, repr(fixed))
            left = wait(lambda: latest_alerts(mark), 10)
            check("  -> no suggestion left after Fix all", left and left[0] == "0", str(left))

        ensure_front(doc)
        field = textedit_field()
        # 7b. Assistant: Control+G lists every suggestion; Accept all fixes the correctness ones.
        ensure_front(doc)
        field = textedit_field()
        mark = log_size()
        set_doc_text(doc, "This documnet has a eror. Their is alot of work.")
        wait(lambda: latest_alerts(mark), 8)
        time.sleep(1.0)
        pill = pill_frame()
        fb = ax_get(field, "AXFrame")
        ok_fb, frect = AX.AXValueGetValue(fb, AX.kAXValueCGRectType, None)
        check("floating button sits at the field's bottom-right",
              pill and abs((pill["X"] + pill["Width"]) - (frect.origin.x + frect.size.width)) < 40
              and abs((pill["Y"] + pill["Height"]) - (frect.origin.y + frect.size.height)) < 30,
              f"pill={pill} field={frect}")
        shot("pill", pill)
        # Control+G is held by Grammarly Desktop when it runs, so the button is the test path.
        click(pill["X"] + 20, pill["Y"] + pill["Height"] / 2)
        a = wait(assistant_visible, 4)
        check("clicking the floating button opens the docked assistant (450 pt, right edge)",
              a and abs(a["X"] + a["Width"] - AppKit.NSScreen.screens()[0].frame().size.width) < 2, str(a))
        btns = write_buttons()
        check("  -> category tabs, Accept, Dismiss and Fix all",
              all(t in btns for t in ("Correctness", "Clarity", "Engagement", "Delivery", "Accept", "Dismiss", "Fix all")),
              str(sorted(btns)))
        shot("assistant", a)
        press("Accept")
        time.sleep(1.5)
        check("  -> Accept fixed the open suggestion and the assistant stays open",
              doc_text(doc) != "This documnet has a eror. Their is alot of work." and assistant_visible(), repr(doc_text(doc)))
        press("Fix all")
        ok = wait(apply_button, 120, 0.5)
        check("  -> Fix all previews every change before applying", ok, str(ok))
        shot("assistant_fixall_preview", assistant_visible())
        if ok:
            mark = log_size()
            press(ok)
            time.sleep(1.5)
            fixed = doc_text(doc)
            check("  -> Fix all applied", "document" in fixed and "eror" not in fixed and "Their is" not in fixed, repr(fixed))
            left = wait(lambda: latest_alerts(mark), 10)
            check("  -> nothing left to fix afterwards", left and left[0] == "0", str(left))
        # Grammarly's other tools on the rail: Tone detector and Ask AI.
        if press_described("Tone detector"):
            tone = wait(lambda: any(t in write_texts() for t in TONE_LABELS), 60, 0.5)
            check("  -> Tone detector names the tone", tone, str([t for t in write_texts() if t in TONE_LABELS]))
            shot("assistant_tone", assistant_visible())
        else:
            check("  -> Tone detector on the rail", False)
        if press_described("Ask AI"):
            box = wait(lambda: next((el for el in walk_write() if ax_get(el, "AXRole") == "AXTextField"
                                     and ax_get(el, "AXPlaceholderValue")), None), 3)
            if box:
                AX.AXUIElementSetAttributeValue(box, "AXValue", "make it sound formal")
                press("Send")
            got = wait(lambda: write_buttons().get("Replace selection"), 60, 0.5)
            check("  -> Ask AI runs the typed instruction", box and got, f"box={bool(box)}")
            shot("assistant_ask", assistant_visible())
        else:
            check("  -> Ask AI on the rail", False)
        ensure_front(doc)  # Ask AI made the assistant the key window; type in the document again
        key(53)
        check("  -> Escape typed in the document leaves the assistant open", assistant_visible())
        w = write_pid()
        app = AX.AXUIElementCreateApplication(w)
        for win in ax_get(app, "AXWindows") or []:
            if ax_get(win, "AXTitle") == "write" and ax_get(win, "AXCloseButton"):
                AX.AXUIElementPerformAction(ax_get(win, "AXCloseButton"), "AXPress")
        check("  -> its close button closes it", wait(lambda: not assistant_visible(), 2))

        # 7c. Add to dictionary teaches the system spell checker the word (undone afterwards).
        ensure_front(doc)
        field = textedit_field()
        mark = log_size()
        set_doc_text(doc, "The zorblaxi team met today.")
        wait(lambda: latest_alerts(mark), 8)
        time.sleep(0.6)
        cur = doc_text(doc)
        r = bounds(field, utf16_index(cur, "zorblaxi"), 8)
        click(r.origin.x + r.size.width / 2, r.origin.y + r.size.height - 2)
        wait(card_visible, 4)
        press("Add to dictionary")
        time.sleep(0.5)
        learned = not AppKit.NSSpellChecker.sharedSpellChecker().checkSpellingOfString_startingAt_(cur, 0).length
        AppKit.NSSpellChecker.sharedSpellChecker().unlearnWord_("zorblaxi")
        check("Add to dictionary learns the word", learned)

        # 8. Menu bar: turn off in TextEdit clears underlines; turn back on restores them.
        mark = log_size()
        set_doc_text(doc, "This sentense has a eror.")
        wait(lambda: latest_alerts(mark), 8)
        check("menu: Turn off write in TextEdit", menu_press("Turn off write in TextEdit"))
        time.sleep(0.8)
        cfg = settings()
        check("  -> saved to settings.json and underlines gone",
              "com.apple.TextEdit" in cfg.get("blocked", []) and latest_marks(mark) == [], str(cfg.get("blocked")))
        check("menu: Turn on write in TextEdit", menu_press("Turn on write in TextEdit"))
        time.sleep(0.3)
        mark = log_size()
        back = wait(lambda: latest_marks(mark), 8)
        check("  -> underlines come back", back, str(back))
        check("menu: Turn off write in TextEdit for 1 hour", menu_press("Turn off write in TextEdit for 1 hour"))
        time.sleep(0.5)
        cfg = settings()
        until = cfg.get("paused_until", {}).get("com.apple.TextEdit", 0)
        check("  -> pause saved with an end time about an hour out", 3500 < until - time.time() < 3700, str(until))
        menu_press("Turn on write in TextEdit")
        time.sleep(0.4)
        check("  -> turned back on", "com.apple.TextEdit" not in settings().get("paused_until", {}))

        ensure_front(doc)
        field = textedit_field()
        check("menu: Show while writing off hides the button", menu_press("Show while writing") and wait(lambda: not pill_frame(), 3))
        menu_press("Show while writing")
        check("  -> on again shows it", wait(pill_frame, 3))

        # 9. Category switch (now in Settings, as in Grammarly) filters underlines at once.
        cfg = settings()
        mark = log_size()
        cfg["correctness"] = False
        with open(SETTINGS, "w") as f:
            json.dump(cfg, f, indent=2)
        time.sleep(1.5)
        a = latest_alerts(mark)
        cfg["correctness"] = True
        with open(SETTINGS, "w") as f:
            json.dump(cfg, f, indent=2)
        check("settings: Correctness off removes correctness underlines", a and a[0] == "0", str(a))
        time.sleep(1.0)
        check("  -> Correctness back on", settings().get("correctness") is True)

        # 10. Selection button: selecting text shows the round button left of it; it opens the card.
        ensure_front(doc)
        field = textedit_field()
        cur = doc_text(doc)
        select(field, 0, min(len(cur.encode("utf-16-le")) // 2, 20))
        sb = wait(lambda: window_of_width(24), 3)
        r = bounds(field, 0, 1)
        check("selection button appears left of the selection", sb and abs((sb["X"] + 12) - (r.origin.x - 21)) < 3, f"{sb} text x={r.origin.x}")
        if sb:
            click(sb["X"] + 12, sb["Y"] + 12)
            check("  -> clicking it opens the card on the selection", wait(card_visible, 3))
            key(53)
        select(field, 0, 0)

        # 11. Menu and Settings window match Grammarly's.
        pid = write_pid()
        bar = ax_get(AX.AXUIElementCreateApplication(pid), "AXExtrasMenuBar")
        item = (ax_get(bar, "AXChildren") or [None])[0]
        AX.AXUIElementPerformAction(item, "AXPress")
        time.sleep(0.4)
        titles = [ax_get(el, "AXTitle") for el in walk(item) if ax_get(el, "AXRole") == "AXMenuItem"]
        key(53)
        want = ["Open write", "Show while writing", "Settings...", "Give Feedback", "Report issue", "Quit"]
        check("menu items in Grammarly's order", [t for t in titles if t in want] == want, str(titles))
        menu_press("Settings")
        sw = wait(lambda: next((w for w in ax_get(AX.AXUIElementCreateApplication(pid), "AXWindows") or []
                                if ax_get(w, "AXTitle") == "write Settings"), None), 3)
        names = {ax_get(el, "AXTitle") or ax_get(el, "AXValue") for el in walk(sw)} if sw else set()
        check("Settings window with Customization, Account and Block List", sw and {"Customization", "Account", "Block List"} <= names, str(sorted(n for n in names if isinstance(n, str))[:30]))
        if sw:
            AX.AXUIElementPerformAction(ax_get(sw, "AXCloseButton"), "AXPress")
    finally:
        # Let go of every modifier, so no synthetic Control or Shift stays held afterwards.
        for code in (59, 62, 56, 60, 55):
            up = Quartz.CGEventCreateKeyboardEvent(None, code, False)
            Quartz.CGEventSetFlags(up, 0)
            Quartz.CGEventPost(Quartz.kCGHIDEventTap, up)
        if doc:
            osa(f'tell application "TextEdit" to close (document of window id {doc}) saving no')
        if front:
            front.activateWithOptions_(0)
        if os.path.exists("/tmp/writ-snap"):
            os.remove("/tmp/writ-snap")
    failed = [n for n, ok in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
