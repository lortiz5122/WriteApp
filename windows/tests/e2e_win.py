#!/usr/bin/env python3
"""Off-screen, zero-focus-stealing end-to-end verification of the installed Windows write.exe.

Creates a hidden Win32 Edit control in a helper subprocess (never shown on screen, never steals
focus), then drives the installed write.exe against it to verify:
  1. Installed executable, version, Start Menu shortcut, and HKCU Run startup entry exist.
  2. Live tray process is running cleanly.
  3. Offline rules + Windows ISpellChecker detect spelling, grammar, article, and spacing errors.
  4. --apply-bg --mode fixall fixes errors in the hidden Win32 Edit control while leaving the
     email signature completely untouched.
  5. --apply-bg --mode selection restricts edits strictly to the selected substring.
  6. --apply-bg --mode accept applies only the first sentence bundle.

Usage:
    python windows/tests/e2e_win.py [--exe <path>]
"""

import ctypes
import ctypes.wintypes as wt
import json
import os
import subprocess
import sys
import time
import winreg
from pathlib import Path

DEFAULT_EXE = Path(os.environ.get("LOCALAPPDATA", "")) / "Programs" / "write" / "write.exe"

HELPER_CODE = r'''
import ctypes, ctypes.wintypes as wt, os, sys, time

user32 = ctypes.windll.user32
kernel32 = ctypes.windll.kernel32
kernel32.GetModuleHandleW.argtypes = [wt.LPCWSTR]
kernel32.GetModuleHandleW.restype = wt.HMODULE
user32.DefWindowProcW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
user32.DefWindowProcW.restype = ctypes.c_ssize_t
user32.CreateWindowExW.argtypes = [
    wt.DWORD, wt.LPCWSTR, wt.LPCWSTR, wt.DWORD,
    ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
    wt.HWND, wt.HMENU, wt.HINSTANCE, wt.LPVOID,
]
user32.CreateWindowExW.restype = wt.HWND
hinst = kernel32.GetModuleHandleW(None)

WS_OVERLAPPEDWINDOW = 0x00CF0000
WS_CHILD = 0x40000000
WS_VISIBLE = 0x10000000
ES_MULTILINE = 0x0004
ES_AUTOVSCROLL = 0x0040

WNDPROC = ctypes.WINFUNCTYPE(ctypes.c_ssize_t, wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM)

class WNDCLASSW(ctypes.Structure):
    _fields_ = [
        ("style", wt.UINT), ("lpfnWndProc", WNDPROC), ("cbClsExtra", ctypes.c_int),
        ("cbWndExtra", ctypes.c_int), ("hInstance", wt.HINSTANCE), ("hIcon", wt.HICON),
        ("hCursor", wt.HANDLE), ("hbrBackground", wt.HBRUSH),
        ("lpszMenuName", wt.LPCWSTR), ("lpszClassName", wt.LPCWSTR),
    ]

@WNDPROC
def proc(hwnd, msg, wp, lp):
    if msg == 0x0002:
        user32.PostQuitMessage(0)
        return 0
    return user32.DefWindowProcW(hwnd, msg, wp, lp)

cls = "WriteWinE2EHiddenHost"
wc = WNDCLASSW()
wc.lpfnWndProc = proc
wc.hInstance = hinst
wc.lpszClassName = cls
user32.RegisterClassW(ctypes.byref(wc))

title = sys.argv[1]
text_file = sys.argv[2]
ready_file = sys.argv[3]
text = open(text_file, "r", encoding="utf-8").read()

# Hidden (never WS_VISIBLE on top-level window -> zero focus stealing, zero screen flash!)
top = user32.CreateWindowExW(0, cls, title, WS_OVERLAPPEDWINDOW, -32000, -32000, 600, 400, None, None, hinst, None)
edit = user32.CreateWindowExW(0, "EDIT", text, WS_CHILD | WS_VISIBLE | ES_MULTILINE | ES_AUTOVSCROLL, 0, 0, 580, 360, top, wt.HMENU(101), hinst, None)
assert top and edit, f"CreateWindowExW failed: top={top} edit={edit} err={ctypes.get_last_error()}"

open(ready_file, "w").write(str(os.getpid()))

msg = wt.MSG()
while user32.GetMessageW(ctypes.byref(msg), 0, 0, 0) > 0:
    user32.TranslateMessage(ctypes.byref(msg))
    user32.DispatchMessageW(ctypes.byref(msg))
'''


def check(name, ok, detail=""):
    status = "PASS" if ok else "FAIL"
    print(f"[{status}] {name}" + (f" ({detail})" if detail else ""))
    if not ok:
        raise AssertionError(f"{name}: {detail}")


def run_hidden_case(exe: Path, title: str, text: str, extra_args: list[str]) -> dict:
    import tempfile

    with tempfile.TemporaryDirectory(prefix="write-win-e2e-") as td:
        txt_path = Path(td) / "input.txt"
        ready_path = Path(td) / "ready.txt"
        cfg_path = Path(td) / "settings.json"
        txt_path.write_text(text, encoding="utf-8")
        # Force deterministic offline rules in E2E (zero live API or CLI calls).
        cfg_path.write_text(json.dumps({"ai": False}), encoding="utf-8")
        helper = subprocess.Popen(
            [sys.executable, "-c", HELPER_CODE, title, str(txt_path), str(ready_path)],
            creationflags=0x08000000,
        )
        try:
            for _ in range(50):
                if ready_path.exists():
                    break
                time.sleep(0.05)
            assert ready_path.exists(), "hidden Win32 Edit host did not start"
            pid = int(ready_path.read_text().strip())
            env = os.environ.copy()
            env["WRITE_SETTINGS_PATH"] = str(cfg_path)
            res = subprocess.run(
                [str(exe), "--apply-bg", str(pid), "--window", title, *extra_args],
                capture_output=True,
                text=True,
                env=env,
                timeout=30,
            )
            assert res.returncode == 0, f"write.exe rc={res.returncode} stdout={res.stdout} stderr={res.stderr}"
            return json.loads(res.stdout.strip())
        finally:
            helper.terminate()
            try:
                helper.wait(timeout=5)
            except Exception:
                helper.kill()


def main():
    exe = DEFAULT_EXE
    if "--exe" in sys.argv:
        exe = Path(sys.argv[sys.argv.index("--exe") + 1])

    check("Installed write.exe exists", exe.is_file(), str(exe))

    ver = subprocess.run([str(exe), "--version"], capture_output=True, text=True, timeout=10)
    check("--version succeeds", ver.returncode == 0 and "write " in ver.stdout, ver.stdout.strip())

    # Verify write.exe launches cleanly from another working directory (no WebView2Loader.dll error)
    ver_sys32 = subprocess.run(
        [str(exe), "--version"],
        cwd=r"C:\Windows\System32",
        capture_output=True,
        text=True,
        timeout=10,
    )
    check(
        "--version succeeds from C:\\Windows\\System32 (no DLL error)",
        ver_sys32.returncode == 0 and "write " in ver_sys32.stdout,
        ver_sys32.stdout.strip(),
    )

    # Verify Start Menu shortcut and HKCU Run startup registry entry
    start_menu = Path(os.environ.get("APPDATA", "")) / "Microsoft" / "Windows" / "Start Menu" / "Programs" / "write" / "write.lnk"
    check("Start Menu shortcut installed", start_menu.is_file(), str(start_menu))

    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run") as k:
        run_val, _ = winreg.QueryValueEx(k, "write")
    check("HKCU Run startup entry registered", str(exe).lower() in run_val.lower(), run_val)

    # Verify live background process is running
    tl = subprocess.run(["tasklist", "/FI", "IMAGENAME eq write.exe"], capture_output=True, text=True)
    check("Installed write.exe tray process running", "write.exe" in tl.stdout)

    # Verify offline rule engine + Windows ISpellChecker via --rules
    r = subprocess.run([str(exe), "--rules"], capture_output=True, text=True, timeout=15)
    check("--rules detects offline spelling & grammar", r.returncode == 0 and "becuase" in r.stdout and "Their going" in r.stdout)

    # End-to-end Case 1: Fix all with email signature protection (AI off -> pure offline rules, zero API calls)
    sample_sig = (
        "Their going too the store becuase we was late.\r\n"
        "It is a apple and a hour later we could of left.\r\n"
        "\r\n"
        "Warm Regards,\r\n"
        "\r\n"
        "Alex Morgan\r\n"
        "Operations Manager\r\n"
        "Office: 555-019-2834 Ext. 104\r\n"
        "alex.morgan@example.com | www.example.com"
    )
    out1 = run_hidden_case(exe, "write-e2e-fixall", sample_sig, ["--mode", "fixall"])
    check("Hidden Fix all applied edits cleanly", out1["failed"] == 0 and out1["made"] >= 5, f"made={out1['made']} failed={out1['failed']}")
    check("Hidden Fix all corrected body errors", "They're going to the store because we were late." in out1["after"], out1["after"].splitlines()[0])
    check("Hidden Fix all left email signature untouched", out1["after"].endswith("alex.morgan@example.com | www.example.com"))

    # End-to-end Case 2: Selection scoping (only fixes inside selected sentence, leaves other sentence alone)
    two_lines = "Their going too the store.\r\nWe was late becuase of traffic."
    out2 = run_hidden_case(exe, "write-e2e-sel", two_lines, ["--mode", "selection", "--sel-text", "Their going too the store."])
    check("Selection scope fixed selected line", out2["failed"] == 0 and out2["after"].startswith("They're going to the store."))
    check("Selection scope left unselected line untouched", out2["after"].endswith("We was late becuase of traffic."))

    # End-to-end Case 3: Accept single sentence bundle
    out3 = run_hidden_case(exe, "write-e2e-accept", two_lines, ["--mode", "accept"])
    check("Accept applied first sentence bundle", out3["failed"] == 0 and out3["made"] >= 1 and out3["after"].endswith("We was late becuase of traffic."))

    print("\nALL WINDOWS E2E VERIFICATION CHECKS PASSED.")


if __name__ == "__main__":
    main()
