#!/usr/bin/env python3
"""Build write.exe for Windows 11 and package it as a per-user .msi installer.

Usage:
    python windows/scripts/build.py [--install] [--skip-build]
"""

import os
import shutil
import subprocess
import sys
from pathlib import Path

WIN_ROOT = Path(__file__).resolve().parent.parent
REPO_ROOT = WIN_ROOT.parent
ASSETS_DIR = WIN_ROOT / "assets"
DIST_DIR = WIN_ROOT / "dist"
WXS_PATH = WIN_ROOT / "installer" / "write.wxs"
RELEASE_DIR = WIN_ROOT / "target" / "release"
VERSION = "0.1.0.0"
MSI_NAME = "write-0.1.0-x64.msi"
MSI_PATH = DIST_DIR / MSI_NAME
INSTALL_EXE = Path(os.environ.get("LOCALAPPDATA", "")) / "Programs" / "write" / "write.exe"


def run(cmd, cwd=None):
    print("+", " ".join(str(c) for c in cmd), flush=True)
    subprocess.run([str(c) for c in cmd], cwd=str(cwd) if cwd else None, check=True)


def generate_icon():
    ASSETS_DIR.mkdir(parents=True, exist_ok=True)
    ico_path = ASSETS_DIR / "write.ico"
    src_png = REPO_ROOT / "macos" / "icon" / "icon.png"
    if not src_png.is_file():
        raise FileNotFoundError(f"Source icon not found: {src_png}")
    from PIL import Image

    img = Image.open(src_png).convert("RGBA")
    img.save(ico_path, format="ICO", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (256, 256)])
    print(f"Generated {ico_path}")
    return ico_path


def find_wix():
    if env_wix := os.environ.get("WIX_EXE"):
        p = Path(env_wix)
        if p.is_file():
            return p
    if on_path := shutil.which("wix"):
        return Path(on_path)
    raise FileNotFoundError("wix.exe not found. Set WIX_EXE or install WiX CLI.")


def stage_webview2_loader():
    dst = RELEASE_DIR / "WebView2Loader.dll"
    candidates = sorted(
        (RELEASE_DIR / "build").glob("webview2-com-sys-*/out/x64/WebView2Loader.dll"),
        key=lambda p: p.stat().st_mtime,
        reverse=True,
    )
    if not candidates:
        raise FileNotFoundError("x64 WebView2Loader.dll not found under target/release/build/")
    shutil.copy2(candidates[0], dst)
    print(f"Staged {dst} ({dst.stat().st_size:,} bytes)")


def build_binary():
    run(["cargo", "build", "--release"], cwd=WIN_ROOT)
    exe = RELEASE_DIR / "write.exe"
    if not exe.is_file():
        raise FileNotFoundError(f"Expected binary missing: {exe}")
    print(f"Built {exe} ({exe.stat().st_size:,} bytes)")
    stage_webview2_loader()


def wix_accept_eula_args(wix: Path) -> list[str]:
    try:
        res = subprocess.run([str(wix), "--version"], capture_output=True, text=True, timeout=10)
        ver = (res.stdout or res.stderr).strip()
        if ver and ver.split(".")[0].isdigit() and int(ver.split(".")[0]) >= 7:
            return ["--acceptEula", "wix7"]
    except Exception:
        pass
    return []


def build_msi():
    DIST_DIR.mkdir(parents=True, exist_ok=True)
    stage_webview2_loader()
    wix = find_wix()
    if MSI_PATH.exists():
        MSI_PATH.unlink()
    run(
        [
            wix,
            "build",
            *wix_accept_eula_args(wix),
            "-arch",
            "x64",
            "-d",
            f"ProductVersion={VERSION}",
            "-d",
            f"BuildDir={RELEASE_DIR}",
            "-d",
            f"AssetsDir={ASSETS_DIR}",
            "-o",
            MSI_PATH,
            WXS_PATH,
        ],
        cwd=WIN_ROOT,
    )
    print(f"Built MSI: {MSI_PATH} ({MSI_PATH.stat().st_size:,} bytes)")


def install_msi():
    # Stop any running instance cleanly so MSI can overwrite write.exe without reboot prompt.
    subprocess.run(["taskkill", "/F", "/IM", "write.exe"], capture_output=True)
    log_path = DIST_DIR / "msi-install.log"
    run(
        [
            "msiexec.exe",
            "/i",
            MSI_PATH,
            "/qn",
            "/norestart",
            "/l*v",
            log_path,
        ]
    )
    if not INSTALL_EXE.is_file():
        raise FileNotFoundError(f"Installed exe not found after MSI install: {INSTALL_EXE}")
    installed_dll = INSTALL_EXE.parent / "WebView2Loader.dll"
    if not installed_dll.is_file():
        raise FileNotFoundError(f"WebView2Loader.dll missing beside installed exe: {installed_dll}")
    print(f"Installed cleanly to {INSTALL_EXE} (with WebView2Loader.dll)")
    # Launch via explorer.exe so write.exe runs in the interactive desktop session
    # outside any parent job object and without stealing focus.
    subprocess.Popen(
        ["explorer.exe", str(INSTALL_EXE)],
        close_fds=True,
    )
    print("Launched installed write.exe in background")


def main():
    generate_icon()
    if "--skip-build" not in sys.argv:
        build_binary()
    build_msi()
    if "--install" in sys.argv:
        install_msi()


if __name__ == "__main__":
    main()
