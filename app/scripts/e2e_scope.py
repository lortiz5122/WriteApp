#!/usr/bin/env python3
"""End-to-end check of the installed write.app for three things, in every supported app:

1. Fix all really changes the text (not only its preview).
2. With text selected, the assistant and Fix all keep to the selection.
3. An email's signature is never underlined or changed.

and, in TextEdit, the hover tips on write's icons and the Humanizer's voices.

Run with the project venv (pyobjc):  ../.venv/bin/python scripts/e2e_scope.py [App ...]
Apps: TextEdit Notes Mail Outlook Safari Chrome Word. Each app gets a scratch item (a new
document, note, unsent message or draft, or a local test page) that is closed or discarded
without saving or sending; apps it launched are quit; the app that was in front gets focus
back. It takes the screen for about a minute per app.
"""

import os
import re
import subprocess
import sys
import tempfile
import time

import AppKit
import ApplicationServices as AX
import Quartz

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import e2e_apps as a  # noqa: E402
import e2e_textedit as t  # noqa: E402

# Three sample texts, used in turn, so the apps are not all checked on the same mistakes:
# (first paragraph, second paragraph, words that must go from each). The second paragraphs
# join two sentences with "and", which needs a comma.
SAMPLES = [
    ("Their is a eror in this sentense. We was late becuase of the meeting.",
     "She dont like apples and he have two cat.",
     ("eror", "becuase", "We was", "Their is"), ("dont", "he have", "two cat.", "apples and")),
    ("I could of finished the report yesterday but i was to busy. Its a shame because alot of people was waiting.",
     "The team reviewed the the budget and they is ready to sign.",
     ("could of", "alot", "to busy", "people was"), ("the the", "they is", "budget and")),
    ("Your welcome to join us on friday. We has less people then last year, so we should of planned better.",
     "Me and him went to the store and we buyed three apple.",
     ("Your welcome", "We has", "then last", "should of"), ("Me and him", "buyed", "three apple.")),
    # The operator's draft of 29 November (task 418): Title Case and a missing space.
    ("This Is A Test Of How The App Works On This Device.It Would Be Wrong To Think It Will Work Perfectly.",
     "Me and him went to the store and we buyed three apple.",
     ("Is A Test", "Device.It", "Would Be Wrong", "Perfectly"), ("Me and him", "buyed", "three apple.")),
]
# A word in each sample that no fix changes, to find the field by.
NEEDLES = ["meeting", "budget", "store", "store"]
P1, P2, P1_BAD, P2_BAD = SAMPLES[0]
NEEDLE = NEEDLES[0]
SIG = ["Best regards,", "Jon Smth", "Office: 555-123-4567", "jon@exmaple.com"]
OP = SAMPLES[3][0]
OP_FIXED = "This is a test of how the app works on this device. It would be wrong to think it will work perfectly."
OP_S1 = "This is a test of how the app works on this device."
# Mail has no signature of its own here: sample text signature.
OP_SIG = ["v/r", "Alex Morgan", "Operations Manager", "Office: 555-019-2834 ext. 104",
          "100 Example Parkway, Suite 400, Springfield, Example 01234",
          "alex.morgan@example.com | www.example.com"]
SELF_CHAT_NEEDLE = os.environ.get("WRITE_E2E_SELF_CHAT", "(you)").lower()


def norm(s):
    return (s or "").replace("\u00a0", " ")


def use_sample(i):
    global P1, P2, P1_BAD, P2_BAD, NEEDLE
    P1, P2, P1_BAD, P2_BAD = SAMPLES[i % len(SAMPLES)]
    NEEDLE = NEEDLES[i % len(SAMPLES)]


results = t.results


def body_lines(sig=True):
    return [P1, "", P2, ""] + (SIG if sig else [])


def text_of(pid, needle=None):
    el = find_field(pid, needle or NEEDLE)
    return el, a.value(el) if el else ""


def find_field(pid, needle):
    """The field holding `needle`: a text area or field first (in Safari the page's groups
    also hold the text), else what e2e_apps finds (Mail's web area)."""
    app = AX.AXUIElementCreateApplication(pid)
    for w in t.ax_get(app, "AXWindows") or []:
        for el in a.walk(w, 0):
            if t.ax_get(el, "AXRole") in ("AXTextArea", "AXTextField") and needle in (t.ax_get(el, "AXValue") or ""):
                return el
    return a.find_editable(pid, needle)


def select_text(el, needle):
    """Select `needle` in the field: AXSelectedTextRange, or text markers for a web root."""
    if t.ax_get(el, "AXRole") == "AXWebArea":
        for c in a.walk(el, 0):
            if t.ax_get(c, "AXRole") == "AXStaticText" and needle in (t.ax_get(c, "AXValue") or ""):
                err, rng = AX.AXUIElementCopyParameterizedAttributeValue(c, "AXTextMarkerRangeForUIElement", c, None)
                return err == 0 and AX.AXUIElementSetAttributeValue(el, "AXSelectedTextMarkerRange", rng) == 0
        return False
    v = a.value(el)
    i = v.find(needle)
    if i < 0:
        return False
    return t.select(el, len(v[:i].encode("utf-16-le")) // 2, len(needle.encode("utf-16-le")) // 2)


def caret_at_start(el):
    """Put the caret at the start of the first paragraph (no selection)."""
    if t.ax_get(el, "AXRole") == "AXWebArea":
        ok, r = AX.AXValueGetValue(t.ax_get(el, "AXFrame"), AX.kAXValueCGRectType, None)
        t.click(r.origin.x + 30, r.origin.y + 12)
        return True
    v = a.value(el)
    return t.select(el, len(v[: v.find(P1[:10])].encode("utf-16-le")) // 2, 0)


def bring_front(pid, el=None):
    """Put the app under test, and the window of the field under test, in front again
    (another app or window can take focus during a long run)."""
    app = AppKit.NSRunningApplication.runningApplicationWithProcessIdentifier_(pid)
    if app and not app.isActive():
        app.activateWithOptions_(AppKit.NSApplicationActivateIgnoringOtherApps)
        time.sleep(0.8)
    win = t.ax_get(el, "AXWindow") if el is not None else None
    if win is not None and t.ax_get(AX.AXUIElementCreateApplication(pid), "AXFocusedWindow") != win:
        AX.AXUIElementPerformAction(win, "AXRaise")
        AX.AXUIElementSetAttributeValue(win, "AXMain", True)
        time.sleep(0.6)


def fix_all_and_apply(name, label):
    """Open the assistant, run Fix all, apply it. Returns the preview's apply button title."""
    if not t.wait(t.assistant_visible, 1):
        if not a.open_assistant():
            t.check(f"{name}: assistant opens ({label})", False)
            return None
    time.sleep(1.0)
    if not t.press("Fix all", 10):
        t.check(f"{name}: Fix all button ({label})", False, str(sorted(t.write_buttons()))[:200])
        return None
    apply = a.wait_for(t.apply_button, 120, 0.5)
    t.check(f"{name}: Fix all preview ({label})", apply, str(apply))
    if apply:
        t.shot(f"{name}_{label}_preview", t.assistant_visible())
        t.press(apply)
        time.sleep(2.0)
    return apply


def signature_untouched(sig_now, sig_before):
    return sig_now == sig_before


def exercise(name, pid, sig_lines):
    """The scope, Fix all and signature checks, once the scratch field holds the text."""
    mark0 = t.log_size()
    alerts = a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(0)), 25)
    t.check(f"{name}: write finds the errors", alerts, (alerts[0] + " suggestions") if alerts else "none")
    covered = re.findall(r'\("([^"]*)"', alerts[1]) if alerts else []
    sig_words = {w.strip(",.:") for line in sig_lines for w in re.split(r"[\s|]+", line) if w}
    flagged = [c for c in covered if c in sig_words or any(c in w for w in sig_words if len(c) > 2)]
    t.check(f"{name}: nothing in the signature is underlined", not flagged, f"flagged {flagged}" if flagged else f"{len(covered)} suggestions, none in the signature")

    el, before = text_of(pid)
    sig_before = [ln for ln in sig_lines if ln.strip() and ln in before]

    # 2. Selection: only the second paragraph.
    bring_front(pid, el)
    ok = select_text(el, P2)
    rb = t.ax_get(el, "AXSelectedTextRange")
    time.sleep(1.5)
    scope = re.findall(r"^scope (Some\(\(\d+, \d+\)\))$", t.log_since(mark0), re.M)
    t.check(f"{name}: selection read as the scope", ok and scope, f"select={ok} {scope[-1:]} field says {rb}")
    a.close_assistant()
    t.wait(lambda: not t.assistant_visible(), 5)
    bring_front(pid, el)
    mark = t.log_size()
    if not a.open_assistant():
        t.check(f"{name}: assistant opens on the selection", False)
        return
    time.sleep(1.0)
    seen = re.findall(r"^assistant: (\d+) alerts, scope (.*)$", t.log_since(mark), re.M)
    t.check(f"{name}: assistant lists only the selection's suggestions", seen and seen[-1][1].startswith("Some"),
            str(seen[-1:]))
    t.shot(f"{name}_selection_assistant", t.assistant_visible())
    if fix_all_and_apply(name, "selection"):
        # Typed fixes (Chrome, Word) land one after another: wait for the last one.
        now = a.wait_for(lambda: (lambda v: v if not any(b in v for b in P2_BAD) else None)(text_of(pid)[1]), 20) or text_of(pid)[1]
        p2_fixed = not any(b in now for b in P2_BAD)
        p1_kept = all(b in now for b in P1_BAD)
        t.check(f"{name}: Fix all on the selection changed the text", p2_fixed, repr(now)[:200])
        t.check(f"{name}: text outside the selection left alone", p1_kept, repr(now)[:120])

    # 1. No selection: the whole text above the signature.
    a.close_assistant()
    t.wait(lambda: not t.assistant_visible(), 5)
    el, _ = text_of(pid)
    bring_front(pid, el)
    caret_at_start(el)
    time.sleep(1.5)
    mark = t.log_size()
    if fix_all_and_apply(name, "whole"):
        now = a.wait_for(lambda: (lambda v: v if not any(b in v for b in P1_BAD + P2_BAD) else None)(text_of(pid)[1]), 25) or text_of(pid)[1]
        t.check(f"{name}: Fix all changed the whole text", not any(b in now for b in P1_BAD + P2_BAD), repr(now)[:200])
        if P1 == OP:
            t.check(f"{name}: the operator's sentence reads exactly right", OP_FIXED in norm(now), repr(now)[:160])
        blank = lambda x: len(re.findall(r"\n[ \u00a0]*\n", x))
        t.check(f"{name}: blank lines kept", blank(now) == blank(before), f"{blank(before)} before, {blank(now)} after")
        sig_now = [ln for ln in sig_lines if ln.strip() and ln in now]
        t.check(f"{name}: signature unchanged", signature_untouched(sig_now, sig_before) and len(sig_now) == len(sig_before),
                f"{len(sig_now)}/{len(sig_before)} signature lines intact")
        left = a.wait_for(lambda: (lambda x: x if x and x[0] == "0" else None)(t.latest_alerts(mark)), 15) or t.latest_alerts(mark)
        t.check(f"{name}: nothing left to fix", left and left[0] == "0", str(left)[:160])
    a.close_assistant()


# ------------------------------------------------------------------ the operator's draft (task 418)

def operator_draft(name, pid, find, sig_lines):
    """The operator's case: their Title Case text, no space after "Device.", their signature.
    Accept on the first suggestion must change the text, then Fix all must make it read
    OP_FIXED, and the signature must not change. `find` returns the field."""
    tag = f"{name} [operator's text]"
    alerts = a.wait_for(lambda: (lambda x: x if x and int(x[0]) >= 15 else None)(t.latest_alerts(0)), 40)
    covered = re.findall(r'\("([^"]*)"', alerts[1]) if alerts else []
    want = ["Is", "Test", "How", "App", "Works", "Device", "Would", "Wrong", "Think", "Will", "Work", "Perfectly", "."]
    t.check(f"{tag}: every Title Case word and the missing space are flagged", all(w in covered for w in want),
            f"{alerts[0] if alerts else 0} suggestions: {covered[:24]}")
    el = find()
    before = a.value(el)
    sig_before = [ln for ln in sig_lines if ln.strip() and norm(ln) in norm(before)]
    t.check(f"{tag}: signature found under the text", len(sig_before) >= 3, repr(sig_before))

    # 1. Accept the first suggestion in the assistant (the first sentence's fixes).
    bring_front(pid, el)
    v = a.value(el)
    i = v.find("Works")
    if t.ax_get(el, "AXRole") != "AXWebArea" and i >= 0:
        t.select(el, len(v[:i].encode("utf-16-le")) // 2, 0)
    time.sleep(1.0)
    if not t.wait(t.assistant_visible, 1) and not a.open_assistant():
        t.check(f"{tag}: assistant opens", False)
        return
    time.sleep(1.5)
    t.shot(f"{name}_operator_assistant", t.assistant_visible())
    t.press("Accept")
    # Typed fixes (Chrome) land one by one: wait for the whole sentence.
    now = a.wait_for(lambda: (lambda x: x if OP_S1 in norm(x) else None)(a.value(find())), 30) or a.value(find())
    t.check(f"{tag}: Accept changed the text", OP_S1 in norm(now) and OP not in norm(now), repr(now[:120]))
    sig_now = [ln for ln in sig_lines if ln.strip() and norm(ln) in norm(now)]
    t.check(f"{tag}: signature unchanged after Accept", sig_now == sig_before, f"{len(sig_now)}/{len(sig_before)} lines")

    # 2. Fix all on the rest.
    a.close_assistant()
    t.wait(lambda: not t.assistant_visible(), 5)
    el = find()
    bring_front(pid, el)
    time.sleep(2.0)
    mark = t.log_size()
    if fix_all_and_apply(name, "operator"):
        now = a.wait_for(lambda: (lambda x: x if OP_FIXED in norm(x) else None)(a.value(find())), 25) or a.value(find())
        t.check(f"{tag}: Fix all made the text read exactly right", OP_FIXED in norm(now), repr(now[:140]))
        body = now.split("v/r")[0] if "v/r" in now else now[: len(OP_FIXED) + 2]
        t.check(f"{tag}: no non-breaking spaces left in the sentence", "\u00a0" not in body.strip("\n\u00a0"), repr(body[:140]))
        sig_now = [ln for ln in sig_lines if ln.strip() and norm(ln) in norm(now)]
        t.check(f"{tag}: signature unchanged after Fix all", sig_now == sig_before, f"{len(sig_now)}/{len(sig_before)} lines")
        left = a.wait_for(lambda: (lambda x: x if x and x[0] == "0" else None)(t.latest_alerts(mark)), 15) or t.latest_alerts(mark)
        t.check(f"{tag}: nothing left to fix", left and left[0] == "0", str(left)[:160])
    a.close_assistant()


def field_with(pid, words):
    """The editable field whose text contains `words` (any case, non-breaking spaces as spaces)."""
    app = AX.AXUIElementCreateApplication(pid)
    # A text area first: in a browser the page's web area holds the same words.
    for roles in (("AXTextArea", "AXTextField"), ("AXWebArea",)):
        for w in t.ax_get(app, "AXWindows") or []:
            for el in a.walk(w, 0):
                if t.ax_get(el, "AXRole") in roles and words in norm(a.value(el)).lower():
                    return el
    return None


def run_outlook_operator():
    """A new message holding only the operator's text, with Outlook's own default signature
    (with its image) under it, as the operator had; discarded after."""
    subject = "write 418 retest - discard"
    from urllib.parse import quote
    subprocess.run(["open", "-b", "com.microsoft.Outlook", f"mailto:?subject={quote(subject)}&body={quote(OP)}"])
    time.sleep(5)
    pid = a.pid_of("Microsoft Outlook")
    win, ed = a.wait_for(lambda: (lambda r: r if r[1] else None)(outlook_editor(pid, subject)), 20) or (None, None)
    try:
        if not ed:
            t.check("Outlook: operator's draft opened", False)
            return
        a.osa('tell application "Microsoft Outlook" to activate')
        AX.AXUIElementPerformAction(win, "AXRaise")
        ok, r = AX.AXValueGetValue(t.ax_get(ed, "AXFrame"), AX.kAXValueCGRectType, None)
        t.click(r.origin.x + 40, r.origin.y + 10)
        time.sleep(1)
        full = a.value(ed)
        sig = [ln for ln in full.split(OP, 1)[-1].split("\n") if ln.strip("\u00a0 ")]
        has_image = any(t.ax_get(el, "AXRole") == "AXImage" for el in a.walk(ed, 0))
        t.check("Outlook: draft has the operator's signature with its image", len(sig) >= 3 and has_image, repr(sig)[:160])
        operator_draft("Outlook", pid, lambda: outlook_editor(pid, subject)[1], sig)
    finally:
        discard_outlook(pid, subject)
        # Test drafts an earlier run left open (only write's own test subjects).
        for old in ("write 418 test - discard", "write scope test - discard", "write 418 probe - discard"):
            if outlook_editor(pid, old)[0]:
                a.osa('tell application "Microsoft Outlook" to activate')
                AX.AXUIElementPerformAction(outlook_editor(pid, old)[0], "AXRaise")
                discard_outlook(pid, old)


def discard_outlook(pid, subject):
    """Discard only the test's own draft window (Discard, then the sheet's Discard), never any
    other Outlook window."""
    win, _ = outlook_editor(pid, subject)
    if not win:
        return
    AX.AXUIElementSetAttributeValue(win, "AXMain", True)
    time.sleep(0.5)
    for el in a.walk(win, 0):
        if t.ax_get(el, "AXRole") == "AXButton" and (t.ax_get(el, "AXDescription") or "").startswith("Discard"):
            AX.AXUIElementPerformAction(el, "AXPress")
            break
    for _ in range(20):
        time.sleep(0.4)
        sheet = [el for el in a.walk(win, 0) if t.ax_get(el, "AXRole") == "AXButton" and t.ax_get(el, "AXTitle") == "Discard"]
        if sheet:
            AX.AXUIElementPerformAction(sheet[0], "AXPress")
            break
        if not outlook_editor(pid, subject)[0]:
            break
    time.sleep(1.5)
    t.check(f"Outlook: test draft '{subject}' discarded", not outlook_editor(pid, subject)[0])


def run_mail_operator():
    launched = not a.running("Mail")
    lines = [OP, ""] + OP_SIG
    content = " & return & ".join(f'"{ln}"' for ln in lines)
    a.osa(f'tell application "Mail"\nset m to make new outgoing message with properties {{visible:true, subject:"write 418 test", content:{content}}}\nactivate\nend tell')
    time.sleep(3)
    try:
        pid = a.pid_of("Mail")
        if a.focus_field(pid, "Perfectly"):
            operator_draft("Mail", pid, lambda: field_with(pid, "how the app works"), OP_SIG)
        else:
            t.check("Mail: operator's message focused", False)
    finally:
        a.osa('tell application "Mail" to close (every window whose name contains "write 418 test") saving no')
        a.osa('tell application "Mail" to delete (every outgoing message whose subject is "write 418 test")')
        if launched:
            a.osa('tell application "Mail" to quit')


def run_web_operator(name):
    """A compose already open in Chrome (Outlook on the web or Gmail) whose body holds OP above
    the mail's signature; the draft is discarded afterwards from the browser."""
    hint = "write%20418%20op" if "Outlook" in name else "write+418+op"
    pid = show_chrome_tab(hint)
    el = a.wait_for(lambda: field_with(pid, "how the app works"), 15)
    if not el:
        t.check(f"{name}: compose with the operator's text found", False)
        return
    AX.AXUIElementSetAttributeValue(el, "AXFocused", True)
    time.sleep(0.5)
    full = a.value(el)
    sig = [ln for ln in full.split("Perfectly.", 1)[-1].split("\n") if ln.strip("\u00a0 ")]
    operator_draft(name, pid, lambda: field_with(pid, "how the app works"), sig)


def show_chrome_tab(hint):
    a.osa(f'''tell application "Google Chrome"
    repeat with w in windows
        set i to 0
        repeat with tb in tabs of w
            set i to i + 1
            if (title of tb contains "{hint}") or (URL of tb contains "{hint}") then
                set active tab index of w to i
                set index of w to 1
            end if
        end repeat
    end repeat
    activate
end tell''')
    time.sleep(1.5)
    pid = a.pid_of("Google Chrome")
    # Raise the window now holding the tab (Chrome may have other windows in front).
    title = a.osa('tell application "Google Chrome" to get title of active tab of window 1')
    for w in t.ax_get(AX.AXUIElementCreateApplication(pid), "AXWindows") or []:
        if title and title in (t.ax_get(w, "AXTitle") or ""):
            AX.AXUIElementPerformAction(w, "AXRaise")
            AX.AXUIElementSetAttributeValue(w, "AXMain", True)
            time.sleep(1.5)
            break
    return pid


# ------------------------------------------------------------------ apps

def run_textedit():
    launched = not a.running("TextEdit")
    content = "\\n".join(body_lines()).replace('"', '\\"')
    a.osa(f'tell application "TextEdit"\nactivate\nmake new document with properties {{name:"write scope test", text:"{content}"}}\nend tell')
    time.sleep(2)
    pid = a.pid_of("TextEdit")
    try:
        if a.focus_field(pid, NEEDLE):
            exercise("TextEdit", pid, SIG)
            humanizer_and_tips(pid)
        else:
            t.check("TextEdit: scratch document focused", False)
    finally:
        a.osa('tell application "TextEdit" to close (every document whose name contains "write scope test") saving no')
        if launched:
            a.osa('tell application "TextEdit" to quit saving no')


def run_notes():
    launched = not a.running("Notes")
    html = "".join(f"<div>{ln or '<br>'}</div>" for ln in body_lines())
    nid = a.osa(f'tell application "Notes"\nset n to make new note with properties {{body:"{html}"}}\nshow n\nactivate\nreturn id of n\nend tell')
    time.sleep(2)
    try:
        pid = a.pid_of("Notes")
        if a.focus_field(pid, NEEDLE):
            exercise("Notes", pid, SIG)
        else:
            t.check("Notes: scratch note focused", False)
    finally:
        if nid:
            a.osa(f'tell application "Notes" to delete note id "{nid}"')
        if launched:
            a.osa('tell application "Notes" to quit')


def run_mail():
    launched = not a.running("Mail")
    content = " & return & ".join(f'"{ln}"' for ln in body_lines())
    a.osa(f'tell application "Mail"\nset m to make new outgoing message with properties {{visible:true, subject:"write scope test", content:{content}}}\nactivate\nend tell')
    time.sleep(3)
    try:
        pid = a.pid_of("Mail")
        if a.focus_field(pid, NEEDLE):
            exercise("Mail", pid, SIG)
        else:
            t.check("Mail: scratch message focused", False)
    finally:
        a.osa('tell application "Mail" to close (every window whose name contains "write scope test") saving no')
        a.osa('tell application "Mail" to delete (every outgoing message whose subject is "write scope test")')
        if launched:
            a.osa('tell application "Mail" to quit')


def outlook_editor(pid, subject):
    app = AX.AXUIElementCreateApplication(pid)
    for w in t.ax_get(app, "AXWindows") or []:
        if (t.ax_get(w, "AXTitle") or "").startswith(subject):
            for el in a.walk(w, 0):
                if t.ax_get(el, "AXDOMIdentifier") == "ms-outlook-mac-text-editor":
                    return w, el
    return None, None


def run_outlook():
    """A new message with Outlook's own default signature under the body; discarded after."""
    subject = "write scope test - discard"
    pid = a.pid_of("Microsoft Outlook")
    launched = pid is None
    from urllib.parse import quote
    body = "\r\n".join(body_lines(sig=False))
    subprocess.run(["open", "-b", "com.microsoft.Outlook", f"mailto:?subject={quote(subject)}&body={quote(body)}"])
    time.sleep(5)
    pid = a.pid_of("Microsoft Outlook")
    win, ed = a.wait_for(lambda: (lambda r: r if r[1] else None)(outlook_editor(pid, subject)), 20) or (None, None)
    try:
        if not ed:
            t.check("Outlook: scratch draft opened", False)
            return
        a.osa('tell application "Microsoft Outlook" to activate')
        AX.AXUIElementPerformAction(win, "AXRaise")
        ok, r = AX.AXValueGetValue(t.ax_get(ed, "AXFrame"), AX.kAXValueCGRectType, None)
        t.click(r.origin.x + 40, r.origin.y + 10)
        time.sleep(1)
        full = a.value(ed)
        # Outlook's own signature: everything after the second paragraph.
        sig = [ln for ln in full.split(P2, 1)[-1].split("\n") if ln.strip("  ")]
        t.check("Outlook: draft has Outlook's signature", len(sig) >= 2, repr(sig)[:160])
        exercise("Outlook", pid, sig)
    finally:
        discard_outlook(pid, subject)
        if launched:
            a.osa('tell application "Microsoft Outlook" to quit')


def html_file():
    d = tempfile.mkdtemp(prefix="write-scope-")
    path = os.path.join(d, "write-scope.html")
    text = "\n".join(body_lines())
    with open(path, "w") as f:
        f.write(f"<!doctype html><title>write scope test</title><textarea id=t autofocus rows=10 cols=80>{text}</textarea>")
    return path


def run_browser(app, proc):
    path = html_file()
    launched = not a.running(proc)
    subprocess.run(["open", "-a", app, path])
    time.sleep(3)
    try:
        pid = a.pid_of(proc)
        if a.focus_field(pid, NEEDLE):
            exercise(app, pid, SIG)
        else:
            t.check(f"{app}: test page field focused", False)
    finally:
        if app == "Safari":
            a.osa('tell application "Safari" to close (every tab of every window whose name is "write scope test")')
        else:
            a.osa('tell application "Google Chrome" to close (every tab of every window whose title is "write scope test")')
        if launched:
            a.osa(f'tell application "{app}" to quit')


def run_word():
    launched = not a.running("Microsoft Word")
    content = " & return & ".join(f'"{ln}"' for ln in body_lines())
    name = a.osa(f'tell application "Microsoft Word"\nactivate\nset d to make new document\nset content of text object of d to {content}\nreturn name of d\nend tell')
    time.sleep(3)
    pid = a.pid_of("Microsoft Word")
    try:
        if a.focus_field(pid, NEEDLE):
            exercise("Word", pid, SIG)
        else:
            t.check("Word: scratch document focused", False)
    finally:
        if name:
            a.close_without_saving(pid, name)
        if launched:
            a.osa('tell application "Microsoft Word" to quit saving no')


# ------------------------------------------------------------------ task 416 checks

def move_mouse(x, y):
    e = Quartz.CGEventCreateMouseEvent(None, Quartz.kCGEventMouseMoved, (x, y), Quartz.kCGMouseButtonLeft)
    Quartz.CGEventSetFlags(e, 0)
    Quartz.CGEventPost(Quartz.kCGHIDEventTap, e)


def center(el):
    ok, p = AX.AXValueGetValue(t.ax_get(el, "AXPosition"), AX.kAXValueCGPointType, None)
    ok2, s = AX.AXValueGetValue(t.ax_get(el, "AXSize"), AX.kAXValueCGSizeType, None)
    return p.x + s.width / 2, p.y + s.height / 2


def hover_tip(el, wait_s=1.0):
    mark = t.log_size()
    x, y = center(el)
    move_mouse(x + 3, y + 3)
    time.sleep(0.15)
    move_mouse(x, y)
    time.sleep(wait_s)
    tips = re.findall(r"^tip: (.*)$", t.log_since(mark), re.M)
    return tips[-1] if tips else None


def humanizer_and_tips(pid):
    start = Quartz.CGEventGetLocation(Quartz.CGEventCreate(None))
    try:
        a.close_assistant()
        t.wait(lambda: not t.assistant_visible(), 5)
        bring_front(pid, text_of(pid)[0])
        a.open_assistant()
        time.sleep(1)
        rail = [el for el in t.walk_write() if t.ax_get(el, "AXRole") == "AXButton" and ":" in (t.ax_get(el, "AXHelp") or "")]
        shown = []
        for el in rail:
            tip = hover_tip(el, 0.8)
            shown.append(tip)
            t.check(f"tip on rail icon: {(t.ax_get(el, 'AXHelp') or '').split(':')[0]}", tip and tip == t.ax_get(el, "AXHelp"), tip or "no tip")
        # The floating button.
        pill = next((el for el in t.walk_write() if (t.ax_get(el, "AXHelp") or "").startswith("write: the number")), None)
        if pill:
            tip = hover_tip(pill)
            t.check("tip on the floating button", tip and tip.startswith("write:"), tip or "no tip")
        # Menu items carry their tips as AXHelp.
        app = AX.AXUIElementCreateApplication(t.write_pid())
        bar = t.ax_get(app, "AXExtrasMenuBar")
        item = (t.ax_get(bar, "AXChildren") or [None])[0] if bar else None
        if item:
            AX.AXUIElementPerformAction(item, "AXPress")
            time.sleep(0.5)
            # Menu items do not expose their tips to Accessibility: hover one and keep a
            # screenshot of the tip for a person to look at.
            opener = next((el for el in t.walk(item) if t.ax_get(el, "AXRole") == "AXMenuItem" and t.ax_get(el, "AXTitle") == "Open write"), None)
            if opener:
                x, y = center(opener)
                move_mouse(x, y)
                time.sleep(3)
                t.shot("menu_tip_open_write", {"X": x - 150, "Y": y - 20, "Width": 700, "Height": 120})
            t.key(53)
            t.check("menu hovered for its tip (see menu_tip_open_write.png)", opener is not None)

        # Humanizer: open it from the rail, pick The Executive, accept the first suggestion.
        el, before = text_of(pid)
        if not t.press_described("Humanizer"):
            t.check("Humanizer opens from the rail", False)
            return
        time.sleep(1)
        names = [n for n in ("The Humanizer", "The Precisionist", "The Everyday Voice", "The Executive", "The Scholar") if n in t.write_buttons()]
        t.check("Humanizer lists Grammarly's five voices", len(names) == 5, str(names))
        t.shot("TextEdit_humanizer_voices", t.assistant_visible())
        t.press("The Executive")
        acc = a.wait_for(lambda: t.write_buttons().get("Accept all"), 60, 0.5)
        t.check("The Executive gives suggestions", acc, str(sorted(t.write_buttons()))[:200])
        t.shot("TextEdit_humanizer_executive", t.assistant_visible())
        if acc:
            t.press("Accept")
            time.sleep(2)
            el, after = text_of(pid)
            t.check("Humanizer suggestion applied to the text", after != before and "Best regards," in after and "Jon Smth" in after, repr(after)[:200])
    finally:
        move_mouse(start.x, start.y)
        a.close_assistant()


def run_web(name):
    """A compose already open in Chrome (Gmail, Outlook on the web), found by "write test" in
    its address, whose body holds P1 and P2 above the mail's own signature. The draft is
    discarded afterwards from the browser, not here."""
    pid = show_chrome_tab("write%20test" if "Outlook" in name else "write+test")
    el = a.wait_for(lambda: find_field(pid, NEEDLE), 15)
    if not el:
        t.check(f"{name}: compose body found", False)
        return
    AX.AXUIElementSetAttributeValue(el, "AXFocused", True)
    time.sleep(0.5)
    full = a.value(el)
    sig = [ln for ln in full.split(P2, 1)[-1].split("\n") if ln.strip("\u00a0 ")]
    t.check(f"{name}: compose has a signature under the text", len(sig) >= 2, repr(sig)[:200])
    exercise(name, pid, sig)


# ------------------------------------------------------------------ task 419 full suite

import html as _html
import json as _json
from urllib.parse import quote as _quote

WRITE_BIN = "/Applications/write.app/Contents/MacOS/write"

# Exact expected lines for the operator's 4-item list (plain ASCII spaces, zero U+00A0).
T419_OP_EXPECTED = [
    "They're going to the store tomorrow to buy some groceries.",
    "He and I have been working on this project for three weeks.",
    "The dog wagged its tail when it saw the mail carrier approaching.",
    "Everyone needs to submit their reports before the deadline on Friday.",
]

# (a1) Pre-click operator list (exact text when Fix all was clicked in writ-snapshot.log)
T419_OP_PRE = [
    "Their going to the store tomorow to by some grocerys.",
    "Me and him has been working on this project since three week.",
    "The dog wagged it's tail when it seen the mailman aproaching.",
    "Everyone need to submit there report's before the dead line on Friday.",
]
T419_OP_PRE_BAD = [
    "Their going", "tomorow", "to by", "grocerys",
    "Me and him", "since three", "three week",
    "it's tail", "it seen", "aproaching",
    "Everyone need", "there report", "report's", "dead line",
]

# (a2) Post-failure screenshot state: NBSP after "there" and double space (" \u00a0") before "deadline"
T419_OP_AFTER = [
    "Their going to the store tomorow to by some grocerys.",
    "Me and him has been working on this project since three week.",
    "The dog wagged it's tail when it seen the mailman aproaching.",
    "Everyone need to submit there\u00a0reports before the \u00a0deadline on Friday.",
]
T419_OP_AFTER_BAD = [
    "Their going", "tomorow", "to by", "grocerys",
    "Me and him", "since three", "three week",
    "it's tail", "it seen", "aproaching",
    "Everyone need", "there reports", "the  deadline",
]

# (b) One-line text
T419_ONELINE = ["Their going to finish the report tomorow becuase we was late."]
T419_ONELINE_BAD = ["Their going", "tomorow", "becuase", "we was"]


def _build_error_lines(count, para_size=7):
    '''Build `count` non-empty lines grouped into paragraphs separated by blank lines,
    with AT LEAST ONE error (2-5 mixed errors) on EVERY SINGLE LINE.'''
    lines = []
    per_line_bad = []
    for i in range(1, count + 1):
        k = i % 7
        if k == 1:
            ln = f"Line {i}: Their going to review the  schedule tomorow before the meeting starts."
            bad = ["Their going", "the  schedule", "tomorow"]
        elif k == 2:
            ln = f"Line {i}: We was tracking the  budget becuase alot of people was waiting."
            bad = ["We was", "the  budget", "becuase", "alot", "people was"]
        elif k == 3:
            ln = f"Line {i}: The team checked it's notes and they dont want to miss the  deadline."
            bad = ["it's notes", "dont", "the  deadline"]
        elif k == 4:
            ln = f"Line {i}: We could of shipped section {i} yesterday if we had recieved the files."
            bad = ["could of", "recieved"]
        elif k == 5:
            ln = f"Line {i}: Everyone need to submit there report's before the  audit begins."
            bad = ["Everyone need", "submit there", "report's", "the  audit"]
        elif k == 6:
            ln = f"Line {i}: The manager soon noticed the  seperate error that occured last week and wrote an report."
            bad = ["the  seperate", "seperate", "occured", "an report"]
        else:
            ln = f"Line {i}: They is planning to wait untill Friday so the  team can verify module {i}."
            bad = ["They is", "untill", "the  team"]
        lines.append(ln)
        per_line_bad.append((i, bad))
        if i < count and i % para_size == 0:
            lines.append("")
    return lines, per_line_bad


# (c1) Long multi-paragraph text: 42 lines in 6 paragraphs, error on EVERY line (~3,600+ chars)
T419_LONG, T419_LONG_PER_LINE = _build_error_lines(42, para_size=7)
T419_LONG_LINE20 = next(l for l in T419_LONG if l.startswith("Line 20:"))

# (c2) Large text: 310 lines in 31 paragraphs, error on EVERY line (~25,500+ chars)
T419_LARGE_300, T419_LARGE_300_PER_LINE = _build_error_lines(310, para_size=10)

# (d) Second numbered list (several errors per line, double space + apostrophe error)
T419_NUM2 = [
    "The team dont know where it's budget report went before the  meeting.",
    "Me and her could of sent the files tomorow if we had recieved them.",
    "Everyone want to review the  final draft and check there report's.",
]
T419_NUM2_BAD = [
    "dont", "it's budget", "the  meeting",
    "Me and her", "could of", "tomorow", "recieved",
    "Everyone want", "the  final", "there report", "report's",
]

# (e) Bulleted list (several errors per line, double space + apostrophe error)
T419_BULLET = [
    "We was hoping to finish the  project before it's launch date.",
    "Their is alot of work left and she dont have enough time.",
    "The manager seen the  error when he reviewed there report's.",
]
T419_BULLET_BAD = [
    "We was", "the  project", "it's launch",
    "Their is", "alot", "dont",
    "manager seen", "the  error", "there report", "report's",
]


def _lines_to_html(lines, list_kind=None, sig_lines=None):
    '''Convert lines to clean HTML preserving double spaces as " &nbsp;" and explicit NBSPs.'''
    def esc(s):
        h = _html.escape(s)
        h = h.replace("\u00a0", "&nbsp;")
        h = h.replace("  ", " &nbsp;")
        return h

    if list_kind == "number":
        body = "<ol>" + "".join(f"<li>{esc(l)}</li>" for l in lines) + "</ol>"
    elif list_kind == "bullet":
        body = "<ul>" + "".join(f"<li>{esc(l)}</li>" for l in lines) + "</ul>"
    else:
        parts = []
        for l in lines:
            if l == "":
                parts.append("<div><br></div>")
            else:
                parts.append(f"<div>{esc(l)}</div>")
        body = "".join(parts)
    if sig_lines:
        body += "<div><br></div>" + "".join(f"<div>{esc(l)}</div>" if l else "<div><br></div>" for l in sig_lines)
    return body


def _paste_html(lines, list_kind=None, sig_lines=None):
    '''Put HTML + plain text on the pasteboard, press Cmd+V, then restore prior clipboard.'''
    pb = AppKit.NSPasteboard.generalPasteboard()
    prev = pb.stringForType_(AppKit.NSPasteboardTypeString)
    html_str = _lines_to_html(lines, list_kind=list_kind, sig_lines=sig_lines)
    plain_str = "\n".join(list(lines) + (["", ""] + list(sig_lines) if sig_lines else []))
    try:
        pb.clearContents()
        pb.setString_forType_(html_str, AppKit.NSPasteboardTypeHTML)
        pb.setString_forType_(plain_str, AppKit.NSPasteboardTypeString)
        time.sleep(0.15)
        t.key(9, Quartz.kCGEventFlagMaskCommand)  # Cmd+V
        time.sleep(1.2)
    finally:
        pb.clearContents()
        if prev is not None:
            pb.setString_forType_(prev, AppKit.NSPasteboardTypeString)


def _still_has_token(text, tok):
    return re.search(r"(?<!\w)" + re.escape(tok) + r"(?!\w)", text) is not None


def _check_per_line_errors(body_text, per_line_bad):
    '''Check every seeded line individually; return list of (line_num, remaining_bad_tokens).'''
    by_num = {}
    for ln in norm(body_text).splitlines():
        m = re.match(r"Line (\d+):", ln.strip())
        if m:
            by_num[int(m.group(1))] = ln
    failures = []
    for num, bads in per_line_bad:
        ln = by_num.get(num)
        if ln is None:
            failures.append((num, ["<LINE MISSING>"]))
            continue
        still = [b for b in bads if _still_has_token(ln, b)]
        if still:
            failures.append((num, still))
    return failures


def _body_before_sig(text, sig_lines):
    for marker in ("v/r", "Best regards,", "Alex Morgan"):
        if marker in text:
            # Strip trailing whitespace/NBSPs belonging to the signature line itself (e.g. OWA's "\xa0\xa0v/r\xa0\xa0").
            return text.split(marker, 1)[0].rstrip("\u00a0 \t\n") + "\n"
    for sl in sig_lines:
        if sl.strip("\u00a0 ") and sl in text:
            return text.split(sl, 1)[0].rstrip("\u00a0 \t\n") + "\n"
    return text


def _sig_intact(before, after, sig_lines):
    checked = [ln for ln in sig_lines if ln.strip("\u00a0 ") and ln in before]
    return all(ln in after for ln in checked), len(checked)


def _has_any_nbsp(body_text):
    return "\u00a0" in body_text.strip("\n")


def _has_double_space(body_text):
    return any(s in body_text.strip("\n") for s in ("  ", " \u00a0", "\u00a0 ", "\u00a0\u00a0"))


def _list_info(ed):
    lists = [el for el in a.walk(ed, 0) if t.ax_get(el, "AXRole") == "AXList"]
    if not lists:
        return 0, 0
    items = [c for c in (t.ax_get(lists[0], "AXChildren") or []) if t.ax_get(c, "AXRole") in ("AXGroup", "AXListItem", "AXStaticText")]
    return len(lists), len(items)


# ------------------------------------------------------------------ background (--apply-bg) runner

def _run_bg(pid, mode="fixall", window=None, needle=None, sel_text=None, timeout=600):
    '''Run the installed write binary against a background window without stealing focus.'''
    cmd = [WRITE_BIN, "--apply-bg", str(pid), "--mode", mode]
    if window:
        cmd += ["--window", window]
    if needle:
        cmd += ["--needle", needle]
    if sel_text:
        cmd += ["--sel-text", sel_text]
    env = os.environ.copy()
    env["WRIT_LOG"] = "1"
    t0 = time.time()
    p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, env=env)
    elapsed = time.time() - t0
    for ln in reversed(p.stdout.splitlines()):
        ln = ln.strip()
        if ln.startswith("{") and ln.endswith("}"):
            res = _json.loads(ln)
            res["elapsed_s"] = round(elapsed, 2)
            return res
    return {"error": f"exit={p.returncode} stdout={p.stdout[:300]} stderr={p.stderr[:300]}", "elapsed_s": round(elapsed, 2)}


def _outlook_open(subject, lines, list_kind=None, background=True, use_paste=False):
    '''Open a scratch Outlook draft. When `use_paste` is set, opens empty body and pastes HTML.'''
    if use_paste:
        url = f"mailto:?subject={_quote(subject)}"
    else:
        url = f"mailto:?subject={_quote(subject)}&body={_quote((chr(13) + chr(10)).join(lines))}"
    cmd = ["open"] + (["-g"] if background else []) + ["-b", "com.microsoft.Outlook", url]
    subprocess.run(cmd, check=True)
    pid = a.pid_of("Microsoft Outlook")
    win, ed = a.wait_for(lambda: (lambda r: r if r[1] else None)(outlook_editor(pid, subject)), 25) or (None, None)
    if not ed:
        return pid, None, None
    time.sleep(1.2)
    if not background:
        bring_front(pid, ed)
        ok, r = AX.AXValueGetValue(t.ax_get(ed, "AXFrame"), AX.kAXValueCGRectType, None)
        if ok:
            t.click(r.origin.x + 40, r.origin.y + 12)
            time.sleep(0.5)
    if use_paste:
        t.select(ed, 0, 0)
        time.sleep(0.2)
        _paste_html(lines, list_kind=list_kind)
        time.sleep(1.0)
    elif list_kind in ("number", "bullet"):
        val = a.value(ed)
        last_line = lines[-1]
        end_idx = norm(val).find(norm(last_line))
        if end_idx >= 0:
            end_u16 = len(val[: end_idx + len(last_line)].encode("utf-16-le")) // 2
            t.select(ed, 0, end_u16)
            time.sleep(0.3)
            want_desc = "number list" if list_kind == "number" else "bullet list"
            for el in a.walk(win, 0):
                if t.ax_get(el, "AXRole") == "AXButton" and want_desc in (t.ax_get(el, "AXDescription") or "").lower():
                    AX.AXUIElementPerformAction(el, "AXPress")
                    time.sleep(0.8)
                    break
            t.select(ed, 0, 0)
            time.sleep(0.3)
    return pid, win, ed


def _outlook_find_window(pid, subject):
    app = AX.AXUIElementCreateApplication(pid)
    for w in t.ax_get(app, "AXWindows") or []:
        if (t.ax_get(w, "AXTitle") or "").startswith(subject):
            return w
    return None


def _outlook_discard(pid, subject, allow_front=False):
    '''Discard ONLY our test draft window (never touching operator drafts).'''
    win = _outlook_find_window(pid, subject)
    if not win:
        return True
    if allow_front:
        ns = AppKit.NSRunningApplication.runningApplicationWithProcessIdentifier_(pid)
        if ns and not ns.isActive():
            ns.activateWithOptions_(AppKit.NSApplicationActivateIgnoringOtherApps)
            time.sleep(0.5)
        AX.AXUIElementPerformAction(win, "AXRaise")
        AX.AXUIElementSetAttributeValue(win, "AXMain", True)
    else:
        AX.AXUIElementSetAttributeValue(win, "AXMain", True)
    time.sleep(0.35)
    for el in a.walk(win, 0):
        if t.ax_get(el, "AXRole") == "AXButton" and (t.ax_get(el, "AXDescription") or "").startswith("Discard"):
            AX.AXUIElementPerformAction(el, "AXPress")
            break
    for _ in range(18):
        time.sleep(0.35)
        win2 = _outlook_find_window(pid, subject)
        if not win2:
            return True
        sheet = [el for el in a.walk(win2, 0) if t.ax_get(el, "AXRole") == "AXButton" and t.ax_get(el, "AXTitle") == "Discard"]
        if sheet:
            AX.AXUIElementPerformAction(sheet[0], "AXPress")
            break
    for _ in range(12):
        time.sleep(0.3)
        if not _outlook_find_window(pid, subject):
            return True
    return False


def _mail_open(subject, lines, sig_lines, background=True, list_kind=None):
    '''Open a scratch Mail draft; when `list_kind` is set, prefixes 1.-N. or bullets.'''
    if list_kind == "number":
        body = [f"{i+1}. {l}" for i, l in enumerate(lines)]
    elif list_kind == "bullet":
        body = [f"• {l}" for l in lines]
    else:
        body = list(lines)
    all_lines = body + ["", ""] + list(sig_lines)
    content_str = "\n".join(all_lines)
    act = "\n    activate" if not background else ""
    script = (
        'on run argv\n'
        '  set subj to item 1 of argv\n'
        '  set bodyText to item 2 of argv\n'
        '  tell application "Mail"\n'
        f'    make new outgoing message with properties {{visible:true, subject:subj, content:bodyText}}{act}\n'
        '  end tell\n'
        'end run\n'
    )
    p = subprocess.run(["osascript", "-", subject, content_str], input=script, text=True, capture_output=True)
    if p.returncode != 0:
        print(f"WARN _mail_open osascript rc={p.returncode}: {p.stderr.strip()}")
    pid = a.pid_of("Mail")

    def find_mail_ed():
        if not pid:
            return None
        app = AX.AXUIElementCreateApplication(pid)
        for w in t.ax_get(app, "AXWindows") or []:
            if subject in (t.ax_get(w, "AXTitle") or ""):
                for c in a.walk(w, 0):
                    if t.ax_get(c, "AXRole") == "AXWebArea":
                        return c
        return None

    el = a.wait_for(find_mail_ed, 15, 0.4)
    if not background and el is not None:
        bring_front(pid, el)
        ok, r = AX.AXValueGetValue(t.ax_get(el, "AXFrame"), AX.kAXValueCGRectType, None)
        if ok:
            t.click(r.origin.x + 30, r.origin.y + 14)
            time.sleep(0.6)
    return pid, el


def _mail_discard(subject):
    a.osa(f'tell application "Mail" to close (every window whose name contains "{subject}") saving no')
    a.osa(f'tell application "Mail" to delete (every outgoing message whose subject is "{subject}")')
    a.osa(
        'tell application "Mail"\n'
        '  repeat with acc in accounts\n'
        '    repeat with mb in mailboxes of acc\n'
        '      if name of mb is "Drafts" or name of mb is "[Gmail]/Drafts" then\n'
        f'        try\n          delete (every message of mb whose subject is "{subject}")\n        end try\n'
        '      end if\n'
        '    end repeat\n'
        '  end repeat\n'
        'end tell'
    )
    time.sleep(0.5)


# ------------------------------------------------------------------ front-of-screen panel checks

PANEL_ERRORS = ("could not be made", "The fix did not", "The text changed", "Could not edit")


def _read_field_text(el):
    '''Read text preserving line breaks in Mail AXWebArea (where e2e_apps.value joins blocks
    without newlines) and returning AXValue directly for AXTextArea.'''
    if el is None:
        return ""
    if t.ax_get(el, "AXRole") == "AXWebArea":
        lines = []
        for c in a.walk(el, 0):
            if t.ax_get(c, "AXRole") == "AXStaticText":
                v = t.ax_get(c, "AXValue") or ""
                if v:
                    lines.append(v)
        if lines:
            return "\n".join(lines)
    return a.value(el)


def _panel_fix_all_and_verify(tag, pid, get_el, expect_min_planned=1, timeout=240, scoped=False):
    '''Run Fix all -> preview -> Apply through write's real assistant panel (app in front),
    waiting for the real `fix all applied:` log line (WITHOUT `[bg-test`) and checking that
    the panel shows no error message.'''
    a.close_assistant()
    t.wait(lambda: not t.assistant_visible(), 5)
    el = get_el()
    mark = t.log_size()
    fix_clicked = False
    for attempt in range(2):
        el = get_el()
        bring_front(pid, el)
        time.sleep(1.5)
        mark = t.log_size()
        if not a.open_assistant():
            if attempt == 0:
                a.close_assistant()
                time.sleep(0.8)
                continue
            t.check(f"{tag}: assistant opens", False)
            return None
        time.sleep(1.0)
        if t.press("Fix all", 15):
            fix_clicked = True
            break
        a.close_assistant()
        t.wait(lambda: not t.assistant_visible(), 4)
        time.sleep(1.0)
    if not fix_clicked:
        t.check(f"{tag}: Fix all button visible", False, str(sorted(t.write_buttons()))[:200])
        a.close_assistant()
        return None
    apply = a.wait_for(t.apply_button, timeout, 0.5)
    t.check(f"{tag}: Fix all preview ready", bool(apply), str(apply))
    if not apply:
        a.close_assistant()
        return None
    mark_apply = t.log_size()
    bring_front(pid, get_el())
    time.sleep(0.3)
    t.press(apply)
    pat = re.compile(r"^fix all applied: app=(\S+) role=(\S+) editor=(\S+) (\d+) changes, (\d+) made, (\d+) failed$", re.M)
    abort_pat = re.compile(r"^fix all aborted:", re.M)
    def _done_apply():
        s = t.log_since(mark_apply)
        m = pat.search(s)
        if m:
            return m
        if abort_pat.search(s):
            return "ABORTED"
        return None
    got_apply = a.wait_for(_done_apply, timeout, 0.4)
    applied_m = got_apply if (got_apply and got_apply != "ABORTED") else None
    time.sleep(1.2)
    panel_texts = " | ".join(sorted(t.write_texts()))
    panel_err = next((e for e in PANEL_ERRORS if e in panel_texts), None)
    t.check(f"{tag}: panel shows no error", panel_err is None, panel_err or "clean")
    plan_m = re.findall(r"^fix all: app=\S+ editor=\S+ (\d+) changes, (\d+) left$", t.log_since(mark), re.M)
    plan_changes, plan_remaining = (int(plan_m[-1][0]), int(plan_m[-1][1])) if plan_m else (0, -1)
    if applied_m:
        app_id, role, ed_kind, total, made, failed = (
            applied_m.group(1), applied_m.group(2), applied_m.group(3),
            int(applied_m.group(4)), int(applied_m.group(5)), int(applied_m.group(6)),
        )
    else:
        app_id, role, ed_kind, total, made, failed = "?", "?", "?", plan_changes, 0, -1
    t.check(
        f"{tag}: Fix all applied via panel ({made}/{total}, failed={failed}, plan_remaining={plan_remaining})",
        applied_m is not None and total >= expect_min_planned and made == total and failed == 0 and plan_remaining == 0,
        f"app={app_id} editor={ed_kind} log={applied_m.group(0) if applied_m else 'MISSING'}",
    )
    if scoped:
        sc_pat = re.compile(r"^assistant: (\d+) alerts, scope Some\(", re.M)
        def _scoped_zero():
            chunk = t.log_since(mark_apply)
            app_i = chunk.find("fix all applied:")
            if app_i < 0:
                return None
            post = chunk[app_i:]
            ms = sc_pat.findall(post)
            if ms and ms[-1] == "0":
                return "0"
            if "selection kept:" in post and "marks []" in post:
                return "0"
            return None
        sc_m = a.wait_for(_scoped_zero, 25, 0.4)
        if sc_m != "0":
            bring_front(pid, get_el())
            sc_m = a.wait_for(_scoped_zero, 10, 0.4)
        sc_all = sc_pat.findall(t.log_since(mark_apply))
        after_zero = sc_m == "0" or (bool(sc_all) and sc_all[-1] == "0")
        after_alerts_str = "0" if after_zero else (sc_all[-1] if sc_all else "?")
        t.check(f"{tag}: write re-check finds 0 alerts left in scope", after_zero, f"in-scope alerts={after_alerts_str}")
    else:
        asst_pat = re.compile(r"^assistant: (\d+) alerts, scope None$", re.M)
        def _whole_zero():
            x = t.latest_alerts(mark_apply)
            if x and x[0] == "0":
                return x
            am = asst_pat.findall(t.log_since(mark_apply))
            if am and am[-1] == "0":
                return ("0", "[]")
            return None
        recheck = a.wait_for(_whole_zero, 30, 0.5)
        if recheck is None:
            bring_front(pid, get_el())
            recheck = a.wait_for(_whole_zero, 15, 0.5) or t.latest_alerts(mark_apply)
        after_zero = recheck is not None and recheck[0] == "0"
        after_alerts_str = recheck[0] if recheck else "?"
        t.check(f"{tag}: write re-check finds 0 alerts left", after_zero, str(recheck)[:180])
    a.close_assistant()
    return {
        "app": app_id, "role": role, "editor": ed_kind,
        "planned": total, "made": made, "failed": failed,
        "plan_remaining": plan_remaining,
        "after_alerts": after_alerts_str,
        "after": _read_field_text(get_el()),
    }


def _panel_accept_one(tag, pid, get_el):
    '''Open assistant panel and press Accept on the first suggestion (app in front).'''
    a.close_assistant()
    t.wait(lambda: not t.assistant_visible(), 5)
    el = get_el()
    bring_front(pid, el)
    time.sleep(1.5)
    before = a.value(el)
    mark = t.log_size()
    if not a.open_assistant():
        t.check(f"{tag}: Accept — assistant opens", False)
        return None
    time.sleep(1.0)
    if not t.press("Accept", 15):
        t.check(f"{tag}: Accept button visible", False, str(sorted(t.write_buttons()))[:200])
        a.close_assistant()
        return None
    pat_b = re.compile(r"^bundle: app=\S+ role=\S+ editor=\S+ (\d+) edits, (\d+) made, (\d+) failed$", re.M)
    pat_a = re.compile(r"^apply: app=\S+ editor=\S+ .*?(?:matches=true|typed at)", re.M)
    a.wait_for(lambda: pat_b.search(t.log_since(mark)) or (a.value(get_el()) != before and pat_a.search(t.log_since(mark))), 45, 0.4)
    time.sleep(1.2)
    after = a.value(get_el())
    bm = pat_b.search(t.log_since(mark))
    panel_texts = " | ".join(sorted(t.write_texts()))
    panel_err = next((e for e in PANEL_ERRORS if e in panel_texts), None)
    ok = after != before and panel_err is None and (bm is None or int(bm.group(3)) == 0)
    detail = bm.group(0) if bm else f"changed={after != before}"
    t.check(f"{tag}: Accept changed text via panel (no error)", ok, detail)
    a.close_assistant()
    return {"before": before, "after": after, "bundle_log": detail}


def _select_substr_in_el(el, substr):
    '''Select `substr` (matching NBSP as space) in AXTextArea or Mail's AXWebArea.'''
    if t.ax_get(el, "AXRole") == "AXWebArea":
        v = _read_field_text(el)
        idx = norm(v).find(norm(substr))
        if idx < 0:
            return False
        for c in a.walk(el, 0):
            if t.ax_get(c, "AXRole") == "AXStaticText":
                cv = t.ax_get(c, "AXValue") or ""
                if norm(substr) in norm(cv):
                    if norm(cv).strip() == norm(substr).strip():
                        err, rng = AX.AXUIElementCopyParameterizedAttributeValue(c, "AXTextMarkerRangeForUIElement", c, None)
                        return err == 0 and AX.AXUIElementSetAttributeValue(el, "AXSelectedTextMarkerRange", rng) == 0
                    # Search near UTF-16 offset in both joined-with-newline and raw AXString coordinates
                    loc16 = len(v[:idx].encode("utf-16-le")) // 2
                    len16 = len(substr.encode("utf-16-le")) // 2
                    for delta in range(-12, 13):
                        e1, ma = AX.AXUIElementCopyParameterizedAttributeValue(el, "AXTextMarkerForIndex", max(0, loc16 + delta), None)
                        e2, mb = AX.AXUIElementCopyParameterizedAttributeValue(el, "AXTextMarkerForIndex", max(0, loc16 + len16 + delta), None)
                        if e1 == 0 and e2 == 0:
                            e3, r2 = AX.AXUIElementCopyParameterizedAttributeValue(el, "AXTextMarkerRangeForUnorderedTextMarkers", [ma, mb], None)
                            if e3 == 0:
                                e4, g2 = AX.AXUIElementCopyParameterizedAttributeValue(el, "AXStringForTextMarkerRange", r2, None)
                                if e4 == 0 and norm(g2 or "") == norm(substr):
                                    return AX.AXUIElementSetAttributeValue(el, "AXSelectedTextMarkerRange", r2) == 0
        return False
    v = a.value(el)
    idx = norm(v).find(norm(substr))
    if idx < 0:
        return False
    loc16 = len(v[:idx].encode("utf-16-le")) // 2
    len16 = len(substr.encode("utf-16-le")) // 2
    if t.select(el, loc16, len16):
        time.sleep(0.15)
        got = t.ax_get(el, "AXSelectedText") or ""
        if not got or norm(got) == norm(substr):
            return True
    # Chromium's AXSelectedTextRange omits block-element newlines present in AXValue;
    # locate `substr` directly via AXStringForRange so we select the exact right text.
    n = len(v.encode("utf-16-le")) // 2
    lo, hi = 0, n
    while lo < hi:
        mid = (lo + hi + 1) // 2
        rref = AX.AXValueCreate(AX.kAXValueCFRangeType, AX.CFRange(0, mid))
        err, _ = AX.AXUIElementCopyParameterizedAttributeValue(el, "AXStringForRange", rref, None)
        if err == 0:
            lo = mid
        else:
            hi = mid - 1
    rref = AX.AXValueCreate(AX.kAXValueCFRangeType, AX.CFRange(0, lo))
    err, full_sfr = AX.AXUIElementCopyParameterizedAttributeValue(el, "AXStringForRange", rref, None)
    if err == 0 and full_sfr:
        sidx = norm(full_sfr).find(norm(substr))
        if sidx >= 0:
            sloc16 = len(full_sfr[:sidx].encode("utf-16-le")) // 2
            if t.select(el, sloc16, len16):
                time.sleep(0.15)
                return True
    return False


def _panel_selection_fix_all(tag, pid, get_el, sel_sub, check_gone, timeout=120):
    '''Select `sel_sub`, verify write reads it as scope, run Fix all via panel, and verify
    EVERY character outside the selection is 100% byte-for-byte identical.'''
    a.close_assistant()
    t.wait(lambda: not t.assistant_visible(), 5)
    el = get_el()
    bring_front(pid, el)
    time.sleep(1.0)
    before = _read_field_text(el)
    pos = norm(before).find(norm(sel_sub))
    if pos < 0:
        t.check(f"{tag}: selection substring found in field", False, repr(sel_sub))
        return None
    raw_prefix = before[:pos]
    raw_suffix = before[pos + len(sel_sub):]
    mark0 = t.log_size()
    ok_sel = _select_substr_in_el(el, sel_sub)
    scope = a.wait_for(lambda: re.findall(r"^scope (Some\(\(\d+, \d+\)\))$", t.log_since(mark0), re.M), 8, 0.3)
    t.check(f"{tag}: selection recognized as scope", ok_sel and bool(scope), f"sel={ok_sel} scope={scope[-1:] if scope else []}")
    if not (ok_sel and scope):
        return None
    res = _panel_fix_all_and_verify(tag, pid, get_el, expect_min_planned=1, timeout=timeout, scoped=True)
    if not res:
        return None
    after = res["after"]
    prefix_ok = after.startswith(raw_prefix)
    suffix_ok = after.endswith(raw_suffix)
    mid_end = len(after) - len(raw_suffix) if raw_suffix else len(after)
    sel_mid = after[len(raw_prefix):mid_end]
    sel_fixed = all(not _still_has_token(norm(sel_mid), b) for b in check_gone)
    t.check(
        f"{tag}: selection fixed and outside 100% byte-identical",
        sel_fixed and prefix_ok and suffix_ok,
        f"sel_fixed={sel_fixed} prefix_eq={prefix_ok} suffix_eq={suffix_ok} snip={after[max(0,len(raw_prefix)-15):len(raw_prefix)+len(sel_sub)+15]!r}",
    )
    res["prefix_eq"] = prefix_ok
    res["suffix_eq"] = suffix_ok
    return res


def _verify_whole_result(app_name, label, before, res, sig_lines, expect_lines=None, bad_tokens=None, per_line_bad=None, list_check=None):
    '''Strict verification of a whole-text Fix all result (front or bg).'''
    after = res.get("after", "")
    body_after = _body_before_sig(after, sig_lines)
    if expect_lines is not None:
        got_lines = [ln for ln in body_after.splitlines() if ln.strip("\u00a0 ")]
        t.check(
            f"{app_name} [{label}]: exact 4 expected lines (plain spaces, zero NBSP)",
            got_lines == expect_lines,
            f"got={got_lines!r}" if got_lines != expect_lines else "EXACT MATCH",
        )
    if bad_tokens is not None:
        still = [b for b in bad_tokens if _still_has_token(norm(body_after), b)]
        t.check(f"{app_name} [{label}]: all errors gone", not still, f"still={still}" if still else "clean")
    if per_line_bad is not None:
        line_fails = _check_per_line_errors(body_after, per_line_bad)
        t.check(
            f"{app_name} [{label}]: every line 1..{len(per_line_bad)} error-free",
            not line_fails,
            f"{len(line_fails)} lines failed: {line_fails[:5]}" if line_fails else f"all {len(per_line_bad)} lines clean",
        )
    has_nbsp = _has_any_nbsp(body_after)
    has_ds = _has_double_space(body_after)
    t.check(
        f"{app_name} [{label}]: zero U+00A0 and zero double space in body",
        (not has_nbsp) and (not has_ds),
        f"nbsp={has_nbsp} double_space={has_ds} snip={body_after[:180]!r}",
    )
    sig_ok, sig_n = _sig_intact(before, after, sig_lines)
    t.check(f"{app_name} [{label}]: signature byte-identical", sig_ok and sig_n >= 2, f"{sig_n} sig lines")
    if list_check is not None:
        ok_l, detail_l = list_check(after)
        t.check(f"{app_name} [{label}]: list intact", ok_l, detail_l)
    res["body_after"] = body_after


# ------------------------------------------------------------------ 300-line large text (background)

def run_task419_large_300():
    '''Run the 300-line / 26,000+ char text (error on every line) in Outlook for Mac and Apple Mail.'''
    report = {}

    subj = "write 419 large-300 - discard"
    pid, win, ed = _outlook_open(subj, T419_LARGE_300, list_kind=None, background=False, use_paste=True)
    try:
        if not ed:
            t.check("Outlook [large-300]: draft opened", False)
        else:
            before = a.value(ed)
            sig = ["v/r"] + [ln for ln in before.split("v/r", 1)[-1].split("\n") if ln.strip("\u00a0 ")] if "v/r" in before else []
            t.check("Outlook [large-300]: seeded 300 lines (>25000 chars)", len(before) >= 25000, f"len={len(before)}")
            res = _run_bg(pid, mode="fixall", window=subj, timeout=600)
            t.check(
                f"Outlook [large-300]: Fix all ({res.get('made')}/{res.get('planned')}, failed={res.get('failed')}, rem={res.get('plan_remaining')}, {res.get('elapsed_s')}s)",
                "error" not in res and res.get("planned", 0) >= 300 and res.get("made") == res.get("planned") and res.get("failed") == 0 and res.get("plan_remaining") == 0 and res.get("after_fixable") == [],
                f"failed={res.get('failed_details', [])[:5]} after_fixable={res.get('after_fixable', [])[:5]}",
            )
            _verify_whole_result("Outlook", "large-300", before, res, sig, per_line_bad=T419_LARGE_300_PER_LINE)
            report["Outlook_large_300"] = {k: v for k, v in res.items() if k not in ("before", "after", "body_after")}
    finally:
        t.check("Outlook [large-300]: draft discarded", _outlook_discard(pid, subj, allow_front=True))

    subj_m = "write 419 mail large-300"
    pid_m, el_m = _mail_open(subj_m, T419_LARGE_300, OP_SIG, background=True)
    try:
        before_m = a.value(el_m) if el_m else ""
        t.check("Mail [large-300]: seeded 300 lines (>25000 chars)", len(before_m) >= 25000, f"len={len(before_m)}")
        res_m = _run_bg(pid_m, mode="fixall", window=subj_m, timeout=600)
        t.check(
            f"Mail [large-300]: Fix all ({res_m.get('made')}/{res_m.get('planned')}, failed={res_m.get('failed')}, rem={res_m.get('plan_remaining')}, {res_m.get('elapsed_s')}s)",
            "error" not in res_m and res_m.get("planned", 0) >= 300 and res_m.get("made") == res_m.get("planned") and res_m.get("failed") == 0 and res_m.get("plan_remaining") == 0 and res_m.get("after_fixable") == [],
            f"failed={res_m.get('failed_details', [])[:5]} after_fixable={res_m.get('after_fixable', [])[:5]}",
        )
        _verify_whole_result("Mail", "large-300", before_m, res_m, OP_SIG, per_line_bad=T419_LARGE_300_PER_LINE)
        report["Mail_large_300"] = {k: v for k, v in res_m.items() if k not in ("before", "after", "body_after")}
    finally:
        _mail_discard(subj_m)

    return report


# ------------------------------------------------------------------ Front-of-screen panel suite (ALL 4 APPS)

def _want_case(label):
    only = os.environ.get("TASK419_ONLY", "").strip()
    if not only:
        return True
    return label in {s.strip() for s in only.split(",") if s.strip()}


def run_task419_front_outlook():
    '''Front-of-screen panel pass in Outlook for Mac (all 8 cases, real login-agent panel).'''
    report = {}
    cases = [
        ("op-pre-list", T419_OP_PRE, "number", 4, T419_OP_EXPECTED, T419_OP_PRE_BAD, None, 1, True),
        ("op-after-list-nbsp", T419_OP_AFTER, "number", 4, T419_OP_EXPECTED, T419_OP_AFTER_BAD, None, 1, False),
        ("one-line", T419_ONELINE, None, 0, None, T419_ONELINE_BAD, None, 1, False),
        ("long-42-lines", T419_LONG, None, 0, None, None, T419_LONG_PER_LINE, 42, False),
        ("numbered-list-2", T419_NUM2, "number", 3, None, T419_NUM2_BAD, None, 1, False),
        ("bulleted-list", T419_BULLET, "bullet", 3, None, T419_BULLET_BAD, None, 1, False),
    ]
    for label, lines, list_kind, list_n, exp_lines, bad, per_line, min_p, do_accept in cases:
        if not _want_case(label):
            continue
        subj = f"write 419 front {label} - discard"
        use_paste = label in ("long-42-lines", "op-after-list-nbsp", "bulleted-list")
        pid, win, ed = _outlook_open(subj, lines, list_kind=list_kind, background=False, use_paste=use_paste)
        try:
            if not ed:
                t.check(f"Outlook [front {label}]: draft opened", False)
                continue
            get_ed = lambda s=subj, p=pid: outlook_editor(p, s)[1]
            before = a.value(ed)
            sig = ["v/r"] + [ln for ln in before.split("v/r", 1)[-1].split("\n") if ln.strip("\u00a0 ")] if "v/r" in before else []
            a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(0)), 25)
            if do_accept:
                report[f"{label}_accept"] = _panel_accept_one(f"Outlook [front {label}]", pid, get_ed)
                time.sleep(1.5)
            res = _panel_fix_all_and_verify(f"Outlook [front {label}]", pid, get_ed, expect_min_planned=min_p, timeout=240)
            if res:
                lcheck = (lambda _a, fn=get_ed, n=list_n: (lambda li: (li[0] >= 1 and li[1] >= n, f"lists={li[0]} items={li[1]}"))(_list_info(fn()))) if list_n else None
                _verify_whole_result("Outlook", f"front {label}", before, res, sig, expect_lines=exp_lines, bad_tokens=bad, per_line_bad=per_line, list_check=lcheck)
                report[label] = res
        finally:
            t.check(f"Outlook [front {label}]: draft discarded", _outlook_discard(pid, subj, allow_front=True))

    if _want_case("sel-list-double-space"):
        subj = "write 419 front sel-list - discard"
        pid, win, ed = _outlook_open(subj, T419_OP_AFTER, list_kind="number", background=False, use_paste=True)
        try:
            if ed:
                get_ed = lambda s=subj, p=pid: outlook_editor(p, s)[1]
                a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(0)), 25)
                report["sel-list-double-space"] = _panel_selection_fix_all(
                    "Outlook [front sel-list-double-space]", pid, get_ed, "before the  deadline", ["the  deadline"]
                )
        finally:
            t.check("Outlook [front sel-list-double-space]: draft discarded", _outlook_discard(pid, subj, allow_front=True))

    if _want_case("sel-long-line20"):
        subj = "write 419 front sel-long - discard"
        pid, win, ed = _outlook_open(subj, T419_LONG, list_kind=None, background=False, use_paste=True)
        try:
            if ed:
                get_ed = lambda s=subj, p=pid: outlook_editor(p, s)[1]
                a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(0)), 30)
                report["sel-long-line20"] = _panel_selection_fix_all(
                    "Outlook [front sel-long-line20]", pid, get_ed, T419_LONG_LINE20, ["the  seperate", "seperate", "occured", "an report"]
                )
        finally:
            t.check("Outlook [front sel-long-line20]: draft discarded", _outlook_discard(pid, subj, allow_front=True))

    return report


def run_task419_front_mail():
    '''Front-of-screen panel pass in Apple Mail (all 8 cases, real login-agent panel, typed path).'''
    report = {}
    exp_mail = [f"{i+1}. {l}" for i, l in enumerate(T419_OP_EXPECTED)]
    cases = [
        ("op-pre-list", T419_OP_PRE, "number", 4, exp_mail, T419_OP_PRE_BAD, None, 1, True),
        ("op-after-list-nbsp", T419_OP_AFTER, "number", 4, exp_mail, T419_OP_AFTER_BAD, None, 1, False),
        ("one-line", T419_ONELINE, None, 0, None, T419_ONELINE_BAD, None, 1, False),
        ("long-42-lines", T419_LONG, None, 0, None, None, T419_LONG_PER_LINE, 42, False),
        ("numbered-list-2", T419_NUM2, "number", 3, None, T419_NUM2_BAD, None, 1, False),
        ("bulleted-list", T419_BULLET, "bullet", 3, None, T419_BULLET_BAD, None, 1, False),
    ]
    for label, lines, list_kind, list_n, exp_lines, bad, per_line, min_p, do_accept in cases:
        if not _want_case(label):
            continue
        subj = f"write 419 front mail {label}"
        pid, el = _mail_open(subj, lines, OP_SIG, background=False, list_kind=list_kind)
        try:
            if not el:
                t.check(f"Mail [front {label}]: draft opened", False)
                continue
            get_el = lambda p=pid, s=subj: next(
                (c for w in (t.ax_get(AX.AXUIElementCreateApplication(p), "AXWindows") or [])
                 if s in (t.ax_get(w, "AXTitle") or "")
                 for c in a.walk(w, 0) if t.ax_get(c, "AXRole") == "AXWebArea"),
                None,
            )
            before = _read_field_text(el)
            a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(0)), 25)
            if do_accept:
                report[f"{label}_accept"] = _panel_accept_one(f"Mail [front {label}]", pid, get_el)
                time.sleep(1.5)
            res = _panel_fix_all_and_verify(f"Mail [front {label}]", pid, get_el, expect_min_planned=min_p, timeout=360)
            if res:
                if list_kind == "number":
                    lcheck = lambda after, n=list_n: (all(f"{i}. " in after for i in range(1, n + 1)), f"1.-{n}. plain space")
                elif list_kind == "bullet":
                    lcheck = lambda after, n=list_n: (after.count("• ") >= n, f"bullets={after.count('• ')}")
                else:
                    lcheck = None
                _verify_whole_result("Mail", f"front {label}", before, res, OP_SIG, expect_lines=exp_lines, bad_tokens=bad, per_line_bad=per_line, list_check=lcheck)
                report[label] = res
        finally:
            _mail_discard(subj)

    if _want_case("sel-list-double-space"):
        subj = "write 419 front mail sel-list"
        pid, el = _mail_open(subj, T419_OP_AFTER, OP_SIG, background=False, list_kind="number")
        try:
            if el:
                get_el = lambda p=pid, s=subj: next(
                    (c for w in (t.ax_get(AX.AXUIElementCreateApplication(p), "AXWindows") or [])
                     if s in (t.ax_get(w, "AXTitle") or "")
                     for c in a.walk(w, 0) if t.ax_get(c, "AXRole") == "AXWebArea"),
                    None,
                )
                a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(0)), 25)
                report["sel-list-double-space"] = _panel_selection_fix_all(
                    "Mail [front sel-list-double-space]", pid, get_el, "before the  deadline", ["the  deadline"]
                )
        finally:
            _mail_discard(subj)

    if _want_case("sel-long-line20"):
        subj = "write 419 front mail sel-long"
        pid, el = _mail_open(subj, T419_LONG, OP_SIG, background=False)
        try:
            if el:
                get_el = lambda p=pid, s=subj: next(
                    (c for w in (t.ax_get(AX.AXUIElementCreateApplication(p), "AXWindows") or [])
                     if s in (t.ax_get(w, "AXTitle") or "")
                     for c in a.walk(w, 0) if t.ax_get(c, "AXRole") == "AXWebArea"),
                    None,
                )
                a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(0)), 30)
                report["sel-long-line20"] = _panel_selection_fix_all(
                    "Mail [front sel-long-line20]", pid, get_el, T419_LONG_LINE20, ["the  seperate", "seperate", "occured", "an report"]
                )
        finally:
            _mail_discard(subj)

    return report


def _chrome_open_compose_tab(url, body_matchers):
    '''Open a new Chrome tab at `url` in window 1, bring Chrome to front, and locate the
    compose body AXTextArea.'''
    esc = url.replace('"', '\\"')
    script = (
        'tell application "Google Chrome"\n'
        '    activate\n'
        '    tell window 1\n'
        f'        make new tab at end of tabs with properties {{URL:"{esc}"}}\n'
        '        set active tab index to (count of tabs)\n'
        '    end tell\n'
        'end tell\n'
    )
    a.osa(script)
    pid = a.pid_of("Google Chrome")
    app = AX.AXUIElementCreateApplication(pid)

    def find_body():
        for w in t.ax_get(app, "AXWindows") or []:
            for el in a.walk(w, 0):
                if t.ax_get(el, "AXRole") == "AXTextArea":
                    desc = ((t.ax_get(el, "AXDescription") or "") + " " + (t.ax_get(el, "AXTitle") or "")).lower()
                    if any(m in desc for m in body_matchers):
                        return el
        return None

    el = a.wait_for(find_body, 30, 0.5)
    return pid, el, find_body


def _chrome_close_active_tab(url_substr):
    '''Close only the active tab of Chrome window 1 if its URL matches `url_substr`,
    dismissing any Chrome "Leave site?" alert that OWA may raise.'''
    script = (
        'tell application "Google Chrome"\n'
        '    if (count of windows) > 0 then\n'
        '        set u to URL of active tab of window 1\n'
        f'        if u contains "{url_substr}" then\n'
        '            close active tab of window 1\n'
        '        end if\n'
        '    end if\n'
        'end tell\n'
    )
    a.osa(script)
    time.sleep(0.5)
    pid = a.pid_of("Google Chrome")
    if pid:
        app = AX.AXUIElementCreateApplication(pid)
        for w in t.ax_get(app, "AXWindows") or []:
            if t.ax_get(w, "AXDescription") == "alert":
                for el in a.walk(w, 0):
                    if t.ax_get(el, "AXRole") == "AXButton" and t.ax_get(el, "AXTitle") == "Leave":
                        AX.AXUIElementPerformAction(el, "AXPress")
                        time.sleep(0.5)
                        break


def _chrome_discard_draft(pid, kind):
    '''Press the Discard draft button in Gmail or Outlook on the web.'''
    app = AX.AXUIElementCreateApplication(pid)
    wins = t.ax_get(app, "AXWindows") or []
    if kind == "gmail":
        for w in wins[:1]:
            for el in a.walk(w, 0):
                if t.ax_get(el, "AXRole") == "AXButton":
                    d = ((t.ax_get(el, "AXDescription") or "") + " " + (t.ax_get(el, "AXTitle") or "")).lower()
                    if "discard draft" in d:
                        AX.AXUIElementPerformAction(el, "AXPress")
                        time.sleep(1.0)
                        return True
        t.key(2, Quartz.kCGEventFlagMaskCommand | Quartz.kCGEventFlagMaskShift)
        time.sleep(1.0)
        return True
    else:
        for w in wins[:1]:
            for el in a.walk(w, 0):
                if t.ax_get(el, "AXRole") == "AXButton":
                    d = ((t.ax_get(el, "AXDescription") or "") + " " + (t.ax_get(el, "AXTitle") or "")).lower()
                    if d.strip() == "discard" or "discard draft" in d:
                        AX.AXUIElementPerformAction(el, "AXPress")
                        time.sleep(0.8)
                        for el2 in a.walk(w, 0):
                            if t.ax_get(el2, "AXRole") == "AXButton" and (t.ax_get(el2, "AXTitle") or "") in ("OK", "Discard"):
                                AX.AXUIElementPerformAction(el2, "AXPress")
                                time.sleep(0.8)
                                break
                        return True
        return False


def _run_task419_front_web(name, kind):
    '''Front-of-screen panel pass in Gmail or Outlook on the web (Chrome), all 8 cases.'''
    report = {}
    cases = [
        ("op-pre-list", T419_OP_PRE, "number", 4, T419_OP_EXPECTED, T419_OP_PRE_BAD, None, 1, True),
        ("op-after-list-nbsp", T419_OP_AFTER, "number", 4, T419_OP_EXPECTED, T419_OP_AFTER_BAD, None, 1, False),
        ("one-line", T419_ONELINE, None, 0, None, T419_ONELINE_BAD, None, 1, False),
        ("long-42-lines", T419_LONG, None, 0, None, None, T419_LONG_PER_LINE, 42, False),
        ("numbered-list-2", T419_NUM2, "number", 3, None, T419_NUM2_BAD, None, 1, False),
        ("bulleted-list", T419_BULLET, "bullet", 3, None, T419_BULLET_BAD, None, 1, False),
    ]
    matchers = ["message body"] if kind == "gmail" else ["message body", "press alt+f10"]
    url_sub = "mail.google.com" if kind == "gmail" else "outlook."

    def open_case(subj, lines, list_kind):
        if kind == "gmail":
            url = f"https://mail.google.com/mail/u/0/?view=cm&fs=1&su={_quote(subj)}"
        else:
            url = f"https://outlook.office365.us/mail/deeplink/compose?subject={_quote(subj)}"
        pid, el, find_body = _chrome_open_compose_tab(url, matchers)
        if not el:
            _chrome_close_active_tab(url_sub)
            time.sleep(1.0)
            pid, el, find_body = _chrome_open_compose_tab(url, matchers)
        if not el:
            return pid, None, find_body, [], 0
        time.sleep(1.5)
        sig_raw = a.value(el)
        sig = [ln for ln in sig_raw.splitlines() if ln.strip("\u00a0 ")]
        add_sig = None if len(sig) >= 2 else OP_SIG
        if add_sig:
            sig = OP_SIG
        AX.AXUIElementSetAttributeValue(el, "AXFocused", True)
        ok_f, rf = AX.AXValueGetValue(t.ax_get(el, "AXFrame"), AX.kAXValueCGRectType, None)
        if ok_f:
            t.click(rf.origin.x + 40, rf.origin.y + 18)
            time.sleep(0.3)
        t.select(el, 0, 0)
        time.sleep(0.3)
        mark_paste = t.log_size()
        _paste_html(lines, list_kind=list_kind, sig_lines=add_sig)
        time.sleep(1.2)
        return pid, find_body(), find_body, sig, mark_paste

    for label, lines, list_kind, list_n, exp_lines, bad, per_line, min_p, do_accept in cases:
        if not _want_case(label):
            continue
        subj = f"write 419 {kind} {label}"
        pid, el, find_body, sig, mark_paste = open_case(subj, lines, list_kind)
        try:
            if not el:
                t.check(f"{name} [front {label}]: compose body opened", False, "could not find compose body (check sign-in)")
                if label == "op-pre-list":
                    return report
                continue
            before = a.value(el)
            a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(mark_paste)), 30)
            if do_accept:
                report[f"{label}_accept"] = _panel_accept_one(f"{name} [front {label}]", pid, find_body)
                time.sleep(1.5)
            res = _panel_fix_all_and_verify(f"{name} [front {label}]", pid, find_body, expect_min_planned=min_p, timeout=420)
            if res:
                exp_adj = exp_lines
                if exp_lines is not None and before.lstrip().startswith("1. "):
                    exp_adj = [f"{i+1}. {l}" for i, l in enumerate(exp_lines)]
                lcheck = (lambda _a, fn=find_body, n=list_n: (lambda li: (li[0] >= 1 and li[1] >= n, f"lists={li[0]} items={li[1]}"))(_list_info(fn()))) if list_n else None
                _verify_whole_result(name, f"front {label}", before, res, sig, expect_lines=exp_adj, bad_tokens=bad, per_line_bad=per_line, list_check=lcheck)
                report[label] = res
        finally:
            if pid:
                _chrome_discard_draft(pid, kind)
            _chrome_close_active_tab(url_sub)

    if _want_case("sel-list-double-space"):
        subj = f"write 419 {kind} sel-list"
        pid, el, find_body, sig, mark_paste = open_case(subj, T419_OP_AFTER, "number")
        try:
            if el:
                a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(mark_paste)), 30)
                report["sel-list-double-space"] = _panel_selection_fix_all(
                    f"{name} [front sel-list-double-space]", pid, find_body, "before the  deadline", ["the  deadline"], timeout=120
                )
        finally:
            if pid:
                _chrome_discard_draft(pid, kind)
            _chrome_close_active_tab(url_sub)

    if _want_case("sel-long-line20"):
        subj = f"write 419 {kind} sel-long"
        pid, el, find_body, sig, mark_paste = open_case(subj, T419_LONG, None)
        try:
            if el:
                a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(mark_paste)), 30)
                report["sel-long-line20"] = _panel_selection_fix_all(
                    f"{name} [front sel-long-line20]", pid, find_body, T419_LONG_LINE20, ["the  seperate", "seperate", "occured", "an report"], timeout=120
                )
        finally:
            if pid:
                _chrome_discard_draft(pid, kind)
            _chrome_close_active_tab(url_sub)

    return report


def run_task419_front_all():
    '''Run the single compact front-of-screen panel pass across all 4 apps + 300-line tests.'''
    summary = {}
    summary["Large300"] = run_task419_large_300()
    summary["OutlookFront"] = run_task419_front_outlook()
    summary["MailFront"] = run_task419_front_mail()
    summary["GmailFront"] = _run_task419_front_web("Gmail", "gmail")
    summary["OutlookWebFront"] = _run_task419_front_web("Outlook on the web", "outlookweb")
    out_path = os.environ.get("E2E_JSON")
    if out_path:
        with open(out_path, "w") as f:
            _json.dump(summary, f, indent=2)


def run_task419_web_bounds():
    '''Verify write's underline marks sit on the right words on separate lines in multi-line
    Gmail and Outlook on the web (regression check for ChromiumOffsetMap in bounds_for).'''
    report = {}
    lines = [
        "Line one has a speling error right here.",
        "Line two has another mispelled word on this line.",
        "Line three also has a tomorow error near the end.",
    ]
    for name, kind, url, matchers, url_sub in [
        ("Gmail", "gmail", "https://mail.google.com/mail/u/0/?view=cm&fs=1&su=write+419+bounds+gmail", ["message body"], "mail.google.com"),
        ("Outlook on the web", "outlookweb", "https://outlook.office365.us/mail/deeplink/compose?subject=write%20419%20bounds%20owa", ["message body", "press alt+f10"], "outlook."),
    ]:
        pid, el, find_body = _chrome_open_compose_tab(url, matchers)
        try:
            if not el:
                t.check(f"{name} [bounds]: compose body opened", False)
                continue
            time.sleep(1.5)
            AX.AXUIElementSetAttributeValue(el, "AXFocused", True)
            ok_f, rf = AX.AXValueGetValue(t.ax_get(el, "AXFrame"), AX.kAXValueCGRectType, None)
            if ok_f:
                t.click(rf.origin.x + 40, rf.origin.y + 18)
                time.sleep(0.3)
            t.select(el, 0, 0)
            time.sleep(0.2)
            mark = t.log_size()
            _paste_html(lines, list_kind=None)
            time.sleep(2.5)
            marks_lines = a.wait_for(
                lambda: re.findall(r"^marks \[(.*)\]$", t.log_since(mark), re.M),
                20, 0.4,
            ) or []
            # Parse list of (idx, x, y, w, h)
            non_empty = [m for m in marks_lines if m.strip()]
            rects = []
            if non_empty:
                rects = [
                    (int(i), float(x), float(y), float(w), float(h))
                    for i, x, y, w, h in re.findall(r"\((\d+),\s*([\d.-]+),\s*([\d.-]+),\s*([\d.-]+),\s*([\d.-]+)\)", non_empty[-1])
                ]
            distinct_ys = sorted({round(r[2]) for r in rects})
            # Check that marks span >= 3 distinct vertical line y positions (monotonic, separated by >= 10px)
            y_spread_ok = len(distinct_ys) >= 3 and (distinct_ys[-1] - distinct_ys[0]) >= 20
            # Check widths are positive and realistic (not collapsed or shifted off-line)
            widths_ok = len(rects) >= 3 and all(r[3] >= 25.0 and r[4] >= 10.0 for r in rects[:3])
            t.check(
                f"{name} [bounds]: multi-line underline marks on distinct lines (not shifted)",
                y_spread_ok and widths_ok,
                f"rects={rects[:5]} distinct_ys={distinct_ys}",
            )
            report[kind] = {"rects": rects[:6], "distinct_ys": distinct_ys}
        finally:
            if pid:
                _chrome_discard_draft(pid, kind)
            _chrome_close_active_tab(url_sub)
    return report


def run_task419_bg_outlook_mail():
    '''Re-run background (--apply-bg) checks in Outlook for Mac and Apple Mail on final build.'''
    report = {}
    for label, lines, list_kind, exp_lines in [
        ("bg-op-pre", T419_OP_PRE, "number", T419_OP_EXPECTED),
        ("bg-op-after", T419_OP_AFTER, "number", T419_OP_EXPECTED),
    ]:
        subj = f"write 419 {label} - discard"
        pid, win, ed = _outlook_open(subj, lines, list_kind=list_kind, background=False, use_paste=(label == "bg-op-after"))
        try:
            if not ed:
                t.check(f"Outlook [{label}]: draft opened", False)
            else:
                before = a.value(ed)
                sig = ["v/r"] + [ln for ln in before.split("v/r", 1)[-1].split("\n") if ln.strip("\u00a0 ")] if "v/r" in before else []
                res = _run_bg(pid, mode="fixall", window=subj, timeout=180)
                t.check(
                    f"Outlook [{label}]: Fix all ({res.get('made')}/{res.get('planned')}, failed={res.get('failed')}, rem={res.get('plan_remaining')})",
                    "error" not in res and res.get("planned", 0) >= 10 and res.get("made") == res.get("planned") and res.get("failed") == 0 and res.get("plan_remaining") == 0 and res.get("after_fixable") == [],
                    f"failed={res.get('failed_details', [])[:3]} after_fixable={res.get('after_fixable', [])[:3]}",
                )
                lcheck = lambda _a, p=pid, s=subj: (lambda li: (li[0] >= 1 and li[1] >= 4, f"lists={li[0]} items={li[1]}"))(_list_info(outlook_editor(p, s)[1]))
                _verify_whole_result("Outlook", label, before, res, sig, expect_lines=exp_lines, list_check=lcheck)
                report[f"Outlook_{label}"] = res
        finally:
            t.check(f"Outlook [{label}]: draft discarded", _outlook_discard(pid, subj, allow_front=True))

        subj_m = f"write 419 mail {label}"
        pid_m, el_m = _mail_open(subj_m, lines, OP_SIG, background=True, list_kind=list_kind)
        try:
            before_m = _read_field_text(el_m)
            res_m = _run_bg(pid_m, mode="fixall", window=subj_m, timeout=180)
            exp_m = [f"{i+1}. {l}" for i, l in enumerate(exp_lines)]
            t.check(
                f"Mail [{label}]: Fix all ({res_m.get('made')}/{res_m.get('planned')}, failed={res_m.get('failed')}, rem={res_m.get('plan_remaining')})",
                "error" not in res_m and res_m.get("planned", 0) >= 10 and res_m.get("made") == res_m.get("planned") and res_m.get("failed") == 0 and res_m.get("plan_remaining") == 0 and res_m.get("after_fixable") == [],
                f"failed={res_m.get('failed_details', [])[:3]} after_fixable={res_m.get('after_fixable', [])[:3]}",
            )
            lcheck_m = lambda after: (all(f"{i}. " in after for i in range(1, 5)), "1.-4. plain space")
            _verify_whole_result("Mail", label, before_m, res_m, OP_SIG, expect_lines=exp_m, list_check=lcheck_m)
            report[f"Mail_{label}"] = res_m
        finally:
            _mail_discard(subj_m)
    return report


# ------------------------------------------------------------------ task 424 Slack & Teams suites

T424_ONELINE = ["Their going to finish the report becuase we was late and alot of people was waiting."]
T424_ONELINE_BAD = ["Their going", "becuase", "we was", "alot", "people was"]

T424_UNDERLINE_LINES = [
    "Line one has a speling error right here.",
    "Line two has another becuase mistake here.",
    "Line three also has a seperate issue now.",
]
T424_UNDERLINE_WORDS = ["speling", "becuase", "seperate"]

T424_AI_LINES = [
    "First paragraph stays untouched and exact.",
    "In order to make sure that we are completely ready for the meeting, we really need to review all of the notes very carefully right now.",
    "Third paragraph also stays completely untouched.",
]


def _pid_for_bundle(bundle_id):
    for app in AppKit.NSWorkspace.sharedWorkspace().runningApplications():
        if app.bundleIdentifier() == bundle_id:
            return app.processIdentifier()
    return None


def _chat_walk(el, depth=0, max_depth=45, budget=None):
    if budget is None:
        budget = [25000]
    if depth > max_depth or budget[0] <= 0:
        return
    budget[0] -= 1
    yield el
    for c in t.ax_get(el, "AXChildren") or []:
        yield from _chat_walk(c, depth + 1, max_depth, budget)


def _slack_find_editor(pid):
    app = AX.AXUIElementCreateApplication(pid)
    for w in t.ax_get(app, "AXWindows") or []:
        for el in _chat_walk(w):
            if t.ax_get(el, "AXRole") == "AXTextArea" and "ql-editor" in (t.ax_get(el, "AXDOMClassList") or []):
                return w, el
    return None, None


def _slack_open_self_dm():
    pid = _pid_for_bundle("com.tinyspeck.slackmacgap")
    if not pid:
        return None, None, None
    app = AX.AXUIElementCreateApplication(pid)
    wins = t.ax_get(app, "AXWindows") or []
    if not wins:
        return pid, None, None
    bring_front(pid, wins[0])
    AX.AXUIElementPerformAction(wins[0], "AXRaise")
    AX.AXUIElementSetAttributeValue(wins[0], "AXMain", True)
    time.sleep(0.8)
    w, ed = _slack_find_editor(pid)
    title = (t.ax_get(ed, "AXTitle") or "") if ed else ""
    if SELF_CHAT_NEEDLE not in title.lower():
        for _ in range(3):
            bring_front(pid, wins[0])
            row = next(
                (el for el in _chat_walk(wins[0])
                 if t.ax_get(el, "AXRole") == "AXRow" and "(you" in (t.ax_get(el, "AXTitle") or "").lower()),
                None,
            )
            if not row:
                time.sleep(0.5)
                continue
            AX.AXUIElementPerformAction(row, "AXScrollToVisible")
            time.sleep(0.25)
            ok, rf = AX.AXValueGetValue(t.ax_get(row, "AXFrame"), AX.kAXValueCGRectType, None)
            if ok:
                t.click(rf.origin.x + 120, rf.origin.y + rf.size.height / 2)
                time.sleep(1.0)
            def _got_self():
                ww, ee = _slack_find_editor(pid)
                if ee and SELF_CHAT_NEEDLE in (t.ax_get(ee, "AXTitle") or "").lower():
                    return (ww, ee)
                return None
            got = a.wait_for(_got_self, 5, 0.3)
            if got:
                w, ed = got
                break
        else:
            return pid, None, None
    return pid, w, ed


def _teams_find_editor(pid):
    app = AX.AXUIElementCreateApplication(pid)
    for w in t.ax_get(app, "AXWindows") or []:
        for el in _chat_walk(w):
            if t.ax_get(el, "AXRole") == "AXTextArea" and "type a message" in (t.ax_get(el, "AXDescription") or "").lower():
                return w, el
    return None, None


def _teams_open_self_chat():
    pid = _pid_for_bundle("com.microsoft.teams2")
    if not pid:
        return None, None, None
    bring_front(pid)
    time.sleep(0.8)
    app = AX.AXUIElementCreateApplication(pid)
    wins = t.ax_get(app, "AXWindows") or []
    if not wins:
        return pid, None, None
    wtitle = (t.ax_get(wins[0], "AXTitle") or "").lower()
    if SELF_CHAT_NEEDLE not in wtitle:
        chat_btn = next(
            (el for el in _chat_walk(wins[0])
             if t.ax_get(el, "AXRole") == "AXCheckBox" and (t.ax_get(el, "AXTitle") or "") == "Chat"),
            None,
        )
        if chat_btn:
            AX.AXUIElementPerformAction(chat_btn, "AXPress")
            time.sleep(1.2)
        row = a.wait_for(
            lambda: next(
                (el for el in _chat_walk(wins[0])
                 if t.ax_get(el, "AXRole") == "AXRow" and SELF_CHAT_NEEDLE in (t.ax_get(el, "AXTitle") or "").lower()),
                None,
            ),
            10, 0.4,
        )
        if not row:
            return pid, None, None
        ok, rf = AX.AXValueGetValue(t.ax_get(row, "AXFrame"), AX.kAXValueCGRectType, None)
        if ok:
            t.click(rf.origin.x + 80, rf.origin.y + rf.size.height / 2)
            time.sleep(1.8)
    got = a.wait_for(
        lambda: (lambda r: r if r[1] and SELF_CHAT_NEEDLE in (t.ax_get(r[0], "AXTitle") or "").lower() else None)(_teams_find_editor(pid)),
        15, 0.4,
    )
    if not got:
        return pid, None, None
    return pid, got[0], got[1]


def _chat_is_empty(ed, kind):
    v = (a.value(ed) or "").strip()
    if kind == "teams":
        return v in ("", "Type a message")
    return v == ""


def _chat_sent_count(win, kind):
    if not win:
        return 0
    if kind == "slack":
        return sum(
            1 for el in _chat_walk(win)
            if t.ax_get(el, "AXRole") == "AXGroup"
            and any("c-message_kit__background" in c or "c-virtual_list__item" in c for c in (t.ax_get(el, "AXDOMClassList") or []))
        )
    return sum(
        1 for el in _chat_walk(win)
        if t.ax_get(el, "AXRole") == "AXGroup"
        and any("fui-ChatMyMessage__body" in c or "fui-ChatMessage__body" in c for c in (t.ax_get(el, "AXDOMClassList") or []))
    )


def _chat_focus(pid, ed):
    bring_front(pid, ed)
    ok, rf = AX.AXValueGetValue(t.ax_get(ed, "AXFrame"), AX.kAXValueCGRectType, None)
    if ok:
        t.click(rf.origin.x + 36, rf.origin.y + 16)
        time.sleep(0.35)


def _chat_clear(pid, get_ed, kind):
    for _ in range(4):
        ed = get_ed()
        if not ed:
            return False
        if _chat_is_empty(ed, kind):
            return True
        _chat_focus(pid, ed)
        t.key(0, Quartz.kCGEventFlagMaskCommand)  # Cmd+A
        time.sleep(0.15)
        t.key(51)  # Backspace
        time.sleep(0.2)
        t.key(51)  # Extra Backspace to exit any empty list item
        t.release_modifiers()
        time.sleep(0.35)
    ed = get_ed()
    return bool(ed) and _chat_is_empty(ed, kind)


def _chat_paste(lines, list_kind=None):
    '''Paste text into Slack/Teams compose box without ever pressing plain Return.'''
    if list_kind in ("number", "bullet"):
        _paste_html(lines, list_kind=list_kind)
    else:
        # Use HTML <p> with explicit blank lines + plain text fallback
        pb = AppKit.NSPasteboard.generalPasteboard()
        prev = pb.stringForType_(AppKit.NSPasteboardTypeString)
        parts = []
        for l in lines:
            if l == "":
                parts.append("<p><br></p>")
            else:
                h = _html.escape(l).replace("\u00a0", "&nbsp;").replace("  ", " &nbsp;")
                parts.append(f"<p>{h}</p>")
        html_str = "".join(parts)
        plain_str = "\n".join(lines)
        try:
            pb.clearContents()
            pb.setString_forType_(html_str, AppKit.NSPasteboardTypeHTML)
            pb.setString_forType_(plain_str, AppKit.NSPasteboardTypeString)
            time.sleep(0.15)
            t.key(9, Quartz.kCGEventFlagMaskCommand)  # Cmd+V
            t.release_modifiers()
            time.sleep(1.2)
        finally:
            pb.clearContents()
            if prev is not None:
                pb.setString_forType_(prev, AppKit.NSPasteboardTypeString)


def _chat_list_info(ed):
    lists = [el for el in _chat_walk(ed, max_depth=12) if t.ax_get(el, "AXRole") == "AXList"]
    if not lists:
        return 0, 0
    items = [c for c in (t.ax_get(lists[0], "AXChildren") or []) if t.ax_get(c, "AXRole") in ("AXGroup", "AXListItem", "AXStaticText")]
    return len(lists), len(items)


def _chat_blank_count(ed, text):
    '''Count blank lines in AXValue, or (when Chromium collapses empty <p><br></p> out of AXValue)
    count vertical paragraph gaps > 1.7x line height between consecutive AXStaticText blocks.'''
    n = len(re.findall(r"\n[ \u00a0]*\n", text or ""))
    if n > 0:
        return n
    ys = []
    for el in _chat_walk(ed, max_depth=12):
        if t.ax_get(el, "AXRole") == "AXStaticText":
            v = (t.ax_get(el, "AXValue") or "").strip()
            if not v:
                continue
            ok, r = AX.AXValueGetValue(t.ax_get(el, "AXFrame"), AX.kAXValueCGRectType, None)
            if ok and r.size.height > 4:
                ys.append((r.origin.y, r.size.height))
    if len(ys) < 2:
        return 0
    gaps = 0
    for i in range(1, len(ys)):
        dy = ys[i][0] - ys[i - 1][0]
        lh = max(ys[i - 1][1], 14.0)
        if dy > lh * 1.7:
            gaps += 1
    return gaps


def _static_text_word_bounds(ed, word):
    for el in _chat_walk(ed, max_depth=12):
        if t.ax_get(el, "AXRole") == "AXStaticText":
            sv = t.ax_get(el, "AXValue") or ""
            idx = sv.find(word)
            if idx >= 0:
                u16_loc = len(sv[:idx].encode("utf-16-le")) // 2
                u16_len = len(word.encode("utf-16-le")) // 2
                rref = AX.AXValueCreate(AX.kAXValueCFRangeType, AX.CFRange(u16_loc, u16_len))
                err, bv = AX.AXUIElementCopyParameterizedAttributeValue(el, "AXBoundsForRange", rref, None)
                if err == 0 and bv:
                    ok, rect = AX.AXValueGetValue(bv, AX.kAXValueCGRectType, None)
                    if ok and rect.size.width > 0 and rect.size.height > 0:
                        return (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height)
    return None


def _parse_latest_marks(mark_log):
    lines = re.findall(r"^marks \[(.*)\]$", t.log_since(mark_log), re.M)
    non_empty = [m for m in lines if m.strip()]
    if not non_empty:
        return []
    return [
        (int(i), float(x), float(y), float(w), float(h))
        for i, x, y, w, h in re.findall(
            r"\((\d+),\s*([\d.-]+),\s*([\d.-]+),\s*([\d.-]+),\s*([\d.-]+)\)",
            non_empty[-1],
        )
    ]


def _want_case_424(label):
    only = os.environ.get("TASK424_ONLY", "").strip()
    if not only:
        return True
    return label in {s.strip() for s in only.split(",") if s.strip()}


def _run_task424_chat(name, kind):
    '''Full Task 424 screen suite for Slack or Microsoft Teams (self-DM / self-chat only).'''
    report = {}
    if kind == "slack":
        pid, win, ed = _slack_open_self_dm()
        get_win_ed = lambda: _slack_find_editor(pid)
    else:
        pid, win, ed = _teams_open_self_chat()
        get_win_ed = lambda: _teams_find_editor(pid)

    if not pid or not ed:
        t.check(f"{name}: self-chat compose box opened", False, f"pid={pid} ed={bool(ed)}")
        return report
    if not _chat_is_empty(ed, kind):
        t.check(f"{name}: self-chat compose box is empty (no operator draft)", False, repr(a.value(ed)[:80]))
        return report
    t.check(f"{name}: self-chat compose box ready and empty", True)
    get_ed = lambda: get_win_ed()[1]

    # Case 1: Underlines sit on AXBoundsForRange + click underline opens suggestion card + Accept
    if _want_case_424("underlines-and-card"):
        tag = f"{name} [underlines-and-card]"
        sent0 = _chat_sent_count(get_win_ed()[0], kind)
        try:
            _chat_focus(pid, get_ed())
            mark0 = t.log_size()
            _chat_paste(T424_UNDERLINE_LINES)
            marks = a.wait_for(lambda: (lambda m: m if len(m) >= 3 else None)(_parse_latest_marks(mark0)), 25, 0.4) or []
            matched = []
            details = []
            for word in T424_UNDERLINE_WORDS:
                wb = _static_text_word_bounds(get_ed(), word)
                hit = None
                if wb:
                    for m in marks:
                        if abs(m[1] - wb[0]) <= 6 and abs(m[2] - wb[1]) <= 6 and abs(m[3] - wb[2]) <= 10:
                            hit = (m, wb)
                            break
                matched.append(hit is not None)
                details.append(f"{word}:wb={tuple(round(v) for v in wb) if wb else None}/hit={hit[0][1:5] if hit else None}")
            t.check(f"{tag}: underlines match AXBoundsForRange on all 3 lines", all(matched), " ".join(details))

            # Click the first underline ("speling") to open the floating suggestion card and Accept
            wb0 = _static_text_word_bounds(get_ed(), "speling")
            card_fixed = False
            if wb0:
                mark_c = t.log_size()
                t.click(wb0[0] + wb0[2] / 2, wb0[1] + wb0[3] / 2)
                clicked = a.wait_for(lambda: "click on underline" in t.log_since(mark_c), 5, 0.2)
                has_chip = a.wait_for(lambda: t.write_buttons().get("spelling"), 5, 0.2)
                t.check(f"{tag}: clicking underline opens suggestion card", bool(clicked) and bool(has_chip), f"clicked={bool(clicked)} buttons={sorted(t.write_buttons())[:8]}")
                if has_chip:
                    t.press("spelling")
                    after1 = a.wait_for(lambda: (lambda v: v if "spelling" in v and "speling" not in v else None)(a.value(get_ed())), 10, 0.3) or a.value(get_ed())
                    card_fixed = "spelling" in after1 and "speling" not in after1
                    t.check(f"{tag}: Accept on single suggestion card fixed 'speling'", card_fixed, repr(after1[:100]))
            else:
                t.check(f"{tag}: clicking underline opens suggestion card", False, "no bounds for speling")

            # Also test Accept in the assistant panel on remaining error
            acc_res = _panel_accept_one(tag, pid, get_ed)
            after_now = a.value(get_ed())
            sent1 = _chat_sent_count(get_win_ed()[0], kind)
            t.check(f"{tag}: message stayed unsent in compose box", bool(after_now.strip()) and sent1 <= sent0, f"len={len(after_now)} sent {sent0}->{sent1}")
            report["underlines-and-card"] = {"marks_ok": all(matched), "card_fixed": card_fixed, "accept": bool(acc_res), "unsent": sent1 <= sent0}
        finally:
            cleared = _chat_clear(pid, get_ed, kind)
            t.check(f"{tag}: compose box cleared", cleared)

    # Whole-text Fix all cases: one-line, long-42-lines, numbered-list, bulleted-list
    cases = [
        ("one-line", T424_ONELINE, None, 0, T424_ONELINE_BAD, None, 3),
        ("long-42-lines", T419_LONG, None, 0, None, T419_LONG_PER_LINE, 42),
        ("numbered-list", T419_NUM2, "number", 3, T419_NUM2_BAD, None, 5),
        ("bulleted-list", T419_BULLET, "bullet", 3, T419_BULLET_BAD, None, 5),
    ]
    for label, lines, list_kind, list_n, bad, per_line, min_p in cases:
        if not _want_case_424(label):
            continue
        tag = f"{name} [{label}]"
        sent0 = _chat_sent_count(get_win_ed()[0], kind)
        try:
            _chat_focus(pid, get_ed())
            mark_p = t.log_size()
            _chat_paste(lines, list_kind=list_kind)
            time.sleep(0.8)
            before = a.value(get_ed())
            blanks_before = _chat_blank_count(get_ed(), before)
            a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(mark_p)), 30, 0.4)
            res = _panel_fix_all_and_verify(tag, pid, get_ed, expect_min_planned=min_p, timeout=420)
            if res:
                after = res["after"]
                if bad is not None:
                    still = [b for b in bad if _still_has_token(norm(after), b)]
                    t.check(f"{tag}: all errors gone", not still, f"still={still}" if still else "clean")
                if per_line is not None:
                    lfails = _check_per_line_errors(after, per_line)
                    t.check(f"{tag}: every line 1..{len(per_line)} error-free", not lfails, f"{len(lfails)} fails: {lfails[:5]}" if lfails else f"all {len(per_line)} lines clean")
                has_ds = _has_double_space(after)
                t.check(f"{tag}: zero double spaces left", not has_ds, f"double_space={has_ds}")
                if label == "long-42-lines":
                    blanks_after = _chat_blank_count(get_ed(), after)
                    t.check(f"{tag}: blank lines kept", blanks_after == blanks_before and blanks_before >= 3, f"before={blanks_before} after={blanks_after}")
                if list_n:
                    li = _chat_list_info(get_ed())
                    if list_kind == "number":
                        nums_ok = all(f"{i}." in after for i in range(1, list_n + 1))
                        t.check(f"{tag}: numbered list intact", li[0] >= 1 and li[1] >= list_n and nums_ok, f"lists={li[0]} items={li[1]} nums_ok={nums_ok}")
                    else:
                        t.check(f"{tag}: bulleted list intact", li[0] >= 1 and li[1] >= list_n, f"lists={li[0]} items={li[1]}")
                sent1 = _chat_sent_count(get_win_ed()[0], kind)
                t.check(f"{tag}: message stayed unsent in compose box", len(after.strip()) >= 20 and sent1 <= sent0, f"len={len(after)} sent {sent0}->{sent1}")
                report[label] = res
        finally:
            cleared = _chat_clear(pid, get_ed, kind)
            t.check(f"{tag}: compose box cleared", cleared)

    # Case 6: Selection inside the 42-line long text
    if _want_case_424("sel-long-line20"):
        tag = f"{name} [sel-long-line20]"
        sent0 = _chat_sent_count(get_win_ed()[0], kind)
        try:
            _chat_focus(pid, get_ed())
            mark_p = t.log_size()
            _chat_paste(T419_LONG)
            time.sleep(0.8)
            a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(mark_p)), 30, 0.4)
            cur_val = a.value(get_ed())
            line20 = next((ln for ln in cur_val.splitlines() if ln.startswith("Line 20:")), T419_LONG_LINE20)
            res = _panel_selection_fix_all(
                tag, pid, get_ed, line20, ["the  seperate", "seperate", "occured", "an report"], timeout=120
            )
            after_now = a.value(get_ed())
            sent1 = _chat_sent_count(get_win_ed()[0], kind)
            t.check(f"{tag}: message stayed unsent in compose box", len(after_now.strip()) > 1000 and sent1 <= sent0, f"len={len(after_now)} sent {sent0}->{sent1}")
            report["sel-long-line20"] = res
        finally:
            cleared = _chat_clear(pid, get_ed, kind)
            t.check(f"{tag}: compose box cleared", cleared)

    # Case 7: AI tool (Concise) on a selection inside a multi-line message
    if _want_case_424("ai-tool-selection"):
        tag = f"{name} [ai-tool-selection]"
        sent0 = _chat_sent_count(get_win_ed()[0], kind)
        try:
            _chat_focus(pid, get_ed())
            _chat_paste(T424_AI_LINES)
            time.sleep(0.8)
            ed = get_ed()
            before = a.value(ed)
            sel_sub = T424_AI_LINES[1]
            pos = norm(before).find(norm(sel_sub))
            raw_prefix = before[:pos] if pos >= 0 else ""
            raw_suffix = before[pos + len(sel_sub):] if pos >= 0 else ""
            mark0 = t.log_size()
            ok_sel = _select_substr_in_el(ed, sel_sub)
            scope = a.wait_for(lambda: re.findall(r"^scope (Some\(\(\d+, \d+\)\))$", t.log_since(mark0), re.M), 8, 0.3)
            t.check(f"{tag}: selection recognized as scope", ok_sel and bool(scope), f"sel={ok_sel} scope={scope[-1:] if scope else []}")
            if ok_sel and scope:
                a.close_assistant()
                t.wait(lambda: not t.assistant_visible(), 5)
                bring_front(pid, get_ed())
                if a.open_assistant():
                    time.sleep(0.8)
                    pressed = t.press_described("Make it concise")
                    t.check(f"{tag}: Concise AI tool triggered from rail", pressed)
                    if pressed:
                        rep_btn = a.wait_for(lambda: t.write_buttons().get("Replace selection"), 45, 0.5)
                        t.check(f"{tag}: Concise produced a replacement", bool(rep_btn), str(sorted(t.write_buttons()))[:120])
                        if rep_btn:
                            t.press("Replace selection")
                            after = a.wait_for(lambda: (lambda v: v if v != before else None)(a.value(get_ed())), 15, 0.4) or a.value(get_ed())
                            prefix_ok = after.startswith(raw_prefix)
                            suffix_ok = after.endswith(raw_suffix)
                            changed = after != before and norm(sel_sub) not in norm(after)
                            t.check(
                                f"{tag}: AI tool replaced selection and kept outside byte-identical",
                                changed and prefix_ok and suffix_ok,
                                f"changed={changed} prefix_eq={prefix_ok} suffix_eq={suffix_ok} after={after!r}",
                            )
                            sent1 = _chat_sent_count(get_win_ed()[0], kind)
                            t.check(f"{tag}: message stayed unsent in compose box", len(after.strip()) >= 20 and sent1 <= sent0, f"len={len(after)} sent {sent0}->{sent1}")
                            report["ai-tool-selection"] = {"before": before, "after": after, "prefix_eq": prefix_ok, "suffix_eq": suffix_ok, "unsent": sent1 <= sent0}
                a.close_assistant()
        finally:
            cleared = _chat_clear(pid, get_ed, kind)
            t.check(f"{tag}: compose box cleared", cleared)

    return report


RUNS = {
    "Task424Slack": lambda: _run_task424_chat("Slack", "slack"),
    "Task424Teams": lambda: _run_task424_chat("Teams", "teams"),
    "Task419FrontAll": run_task419_front_all,
    "Task419Large": run_task419_large_300,
    "Task419FrontOutlook": run_task419_front_outlook,
    "Task419FrontMail": run_task419_front_mail,
    "Task419FrontGmail": lambda: _run_task419_front_web("Gmail", "gmail"),
    "Task419FrontOutlookWeb": lambda: _run_task419_front_web("Outlook on the web", "outlookweb"),
    "Task419WebBounds": run_task419_web_bounds,
    "Task419BgOutlookMail": run_task419_bg_outlook_mail,
    "OutlookOp": run_outlook_operator,
    "MailOp": run_mail_operator,
    "OutlookWebOp": lambda: run_web_operator("Outlook on the web"),
    "GmailOp": lambda: run_web_operator("Gmail"),
    "Gmail": lambda: run_web("Gmail"),
    "OutlookWeb": lambda: run_web("Outlook on the web"),
    "TextEdit": run_textedit,
    "Notes": run_notes,
    "Mail": run_mail,
    "Outlook": run_outlook,
    "Safari": lambda: run_browser("Safari", "Safari"),
    "Chrome": lambda: run_browser("Google Chrome", "Google Chrome"),
    "Word": run_word,
}


def main():
    names = sys.argv[1:] or [
        n for n in RUNS
        if not n.startswith("Task419") and n not in ("Gmail", "OutlookWeb", "GmailOp", "OutlookWebOp")
    ]
    front = AppKit.NSWorkspace.sharedWorkspace().frontmostApplication()
    summary_out = {}
    try:
        for i, name in enumerate(names):
            use_sample(i + int(os.environ.get("E2E_SAMPLE", "0")))
            try:
                ret = RUNS[name]()
                if isinstance(ret, dict):
                    summary_out[name] = ret
            except Exception as e:
                t.check(f"{name}: ran without error", False, repr(e))
            a.close_assistant()
            t.release_modifiers()
    finally:
        t.release_modifiers()
        out_path = os.environ.get("E2E_JSON")
        if out_path and summary_out:
            with open(out_path, "w") as f:
                _json.dump(summary_out, f, indent=2)
        if front:
            front.activateWithOptions_(0)
    failed = [n for n, ok in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
