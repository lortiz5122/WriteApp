#!/usr/bin/env python3
"""Task 435: does write still detect text right after a wake, an unlock or a long idle?

Run with the project venv (pyobjc):  ../.venv/bin/python scripts/e2e_wake.py [step ...]
Steps (default: apps):
  raise   - make one tick raise the Objective-C exception that used to stop write for good,
            then check TextEdit
  stop    - stop write's poll timer (a dead timer, as after a long idle), then check TextEdit
            once the watchdog has restarted it
  apps    - check detection in TextEdit, Mail, Outlook, Gmail, Outlook on the web, Slack, Teams
  <App>   - only that app (TextEdit Mail Outlook Gmail OutlookWeb Slack Teams)

Each app gets a scratch field (a new document, an unsent message or draft, or the self chat's
message box) holding a faulty sentence; the check passes when write logs a new analysis with
suggestions for it. Scratch items are discarded without saving or sending; nothing is ever
sent in Slack or Teams (no Return key); modifier keys are released; the app that was in
front gets focus back. Prints its results with EST times.
"""

import os
import subprocess
import sys
import time
from urllib.parse import quote

import AppKit

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import e2e_apps as a  # noqa: E402
import e2e_scope as S  # noqa: E402
import e2e_textedit as t  # noqa: E402

TEXT = "Their is a eror in this sentense. We was late becuase of the meeting."
SUBJECT = "write 435 wake test - discard"
WORDS = ("eror", "sentense", "becuase", "We was", "Their is")


def est():
    return subprocess.run(["date", "+%H:%M:%S %Z"], env={"TZ": "America/New_York"},
                          capture_output=True, text=True).stdout.strip()


def detected(mark, timeout=30):
    """A new analysis with at least one suggestion, logged after `mark`."""
    def ours():
        # Only an analysis of the test sentence counts, not one of another field in front.
        x = t.latest_alerts(mark)
        return x if x and x[0] != "0" and any(w in x[1] for w in WORDS) else None
    return a.wait_for(ours, timeout, 0.5)


def report(name, mark):
    hit = detected(mark)
    t.check(f"{est()} {name}: write detects the text", hit, f"alerts={hit[0]}" if hit else "no new analysis in 30 s")
    return hit


# ---------------------------------------------------------------- one scratch field per app

def run_textedit():
    mark = t.log_size()
    doc = a.osa('tell application "TextEdit"\nactivate\nset d to make new document with properties '
                f'{{text:"{TEXT}"}}\nreturn name of d\nend tell')
    time.sleep(1.0)
    try:
        if not doc:
            t.check(f"{est()} TextEdit: scratch document opened", False)
            return
        report("TextEdit", mark)
    finally:
        if doc:
            a.osa(f'tell application "TextEdit" to close (every document whose name is "{doc}") saving no')


def run_mail():
    mark = t.log_size()
    pid, el = S._mail_open(SUBJECT, [TEXT], [], background=False)
    try:
        if el is None:
            t.check(f"{est()} Mail: scratch message opened", False)
            return
        report("Mail", mark)
    finally:
        S._mail_discard(SUBJECT)


def run_outlook():
    mark = t.log_size()
    pid, win, ed = S._outlook_open(SUBJECT, [TEXT], background=False)
    try:
        if ed is None:
            t.check(f"{est()} Outlook: scratch draft opened", False)
            return
        report("Outlook", mark)
    finally:
        if pid:
            S._outlook_discard(pid, SUBJECT, allow_front=True)


def run_web(kind):
    name = "Gmail" if kind == "gmail" else "Outlook on the web"
    if kind == "gmail":
        url = f"https://mail.google.com/mail/u/0/?view=cm&fs=1&su={quote(SUBJECT)}"
        matchers, url_sub = ["message body"], "mail.google.com"
    else:
        url = f"https://outlook.office365.us/mail/deeplink/compose?subject={quote(SUBJECT)}"
        matchers, url_sub = ["message body", "press alt+f10"], "outlook."
    pid, el, find_body = S._chrome_open_compose_tab(url, matchers)
    try:
        if not el:
            t.check(f"{est()} {name}: compose opened", False, "compose body not found (signed in?)")
            return
        time.sleep(1.5)
        S.bring_front(pid, el)
        ok, r = a.AX.AXValueGetValue(t.ax_get(el, "AXFrame"), a.AX.kAXValueCGRectType, None)
        if ok:
            t.click(r.origin.x + 40, r.origin.y + 18)
            time.sleep(0.3)
        t.select(el, 0, 0)
        mark = t.log_size()
        S._paste_html([TEXT])
        t.release_modifiers()
        report(name, mark)
    finally:
        if pid:
            S._chrome_discard_draft(pid, kind)
            S._chrome_close_active_tab(url_sub)


def run_chat(kind):
    name = "Slack" if kind == "slack" else "Teams"
    opened = t.log_size()  # write analyses the box as soon as the app comes to the front
    pid, win, ed = S._slack_open_self_dm() if kind == "slack" else S._teams_open_self_chat()
    find = (lambda: S._slack_find_editor(pid)[1]) if kind == "slack" else (lambda: S._teams_find_editor(pid)[1])
    if not ed:
        t.check(f"{est()} {name}: self chat message box found", False)
        return
    if not S._chat_is_empty(ed, kind):
        # Someone's draft is in the box: never change or clear it. Detection of that draft counts.
        draft = S.a.value(ed)
        hit = a.wait_for(lambda: (lambda x: x if x and x[0] != "0" else None)(t.latest_alerts(opened)), 30, 0.5)
        t.check(f"{est()} {name}: write detects the draft already in the box (left unchanged)",
                hit and S.a.value(find()) == draft, f"alerts={hit[0]}" if hit else "no new analysis in 30 s")
        return
    sent_before = S._chat_sent_count(win, kind)
    try:
        S._chat_focus(pid, ed)
        mark = t.log_size()
        S._chat_paste([TEXT])
        t.release_modifiers()
        report(name, mark)
    finally:
        S._chat_clear(pid, find, kind)
        t.release_modifiers()
        time.sleep(0.5)
        sent_after = S._chat_sent_count(win, kind)
        # The rendered message count moves as the list scrolls; the real proof is that the test
        # sentence is nowhere in the window once the box is empty.
        box = find()
        leaked = any("a eror in this" in (t.ax_get(c, "AXValue") or "") for c in S._chat_walk(win)
                     if t.ax_get(c, "AXRole") == "AXStaticText")
        t.check(f"{est()} {name}: nothing sent, message box cleared", not leaked and S._chat_is_empty(box, kind),
                f"test sentence in conversation: {leaked}; rendered messages {sent_before} -> {sent_after}")


RUNS = {
    "TextEdit": run_textedit,
    "Mail": run_mail,
    "Outlook": run_outlook,
    "Gmail": lambda: run_web("gmail"),
    "OutlookWeb": lambda: run_web("owa"),
    "Slack": lambda: run_chat("slack"),
    "Teams": lambda: run_chat("teams"),
}


# ---------------------------------------------------------------- simulated failures

def step_raise():
    mark = t.log_size()
    open("/tmp/writ-raise-once", "w").close()
    caught = a.wait_for(lambda: "exception caught" in t.log_since(mark) or None, 5, 0.2)
    t.check(f"{est()} raise: write caught the exception and kept checking", caught,
            [l for l in t.log_since(mark).splitlines() if "exception" in l][-1:] if caught else "no log line")
    run_textedit()


def step_stop():
    mark = t.log_size()
    open("/tmp/writ-stop-timer", "w").close()
    rearmed = a.wait_for(lambda: "re-armed" in t.log_since(mark) or None, 30, 0.5)
    lines = [l for l in t.log_since(mark).splitlines() if "test:" in l or "watchdog" in l]
    t.check(f"{est()} stop: the watchdog restarted the stopped timer", rearmed, " | ".join(lines))
    run_textedit()


def main():
    steps = sys.argv[1:] or ["apps"]
    front = AppKit.NSWorkspace.sharedWorkspace().frontmostApplication()
    print(f"start {est()}")
    try:
        for step in steps:
            names = list(RUNS) if step == "apps" else [step]
            for name in names:
                try:
                    {"raise": step_raise, "stop": step_stop}.get(name, RUNS.get(name, lambda: None))()
                except Exception as e:  # one app failing must not stop the others
                    t.check(f"{name}: ran without error", False, repr(e))
                t.release_modifiers()
    finally:
        t.release_modifiers()
        if front:
            front.activateWithOptions_(0)
    failed = [n for n, ok in t.results if not ok]
    print(f"\n{len(t.results) - len(failed)}/{len(t.results)} passed  (end {est()})")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
