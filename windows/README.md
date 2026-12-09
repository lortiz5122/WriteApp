# WriteApp (`write`) for Windows 11

Native Rust Windows 11 implementation of **WriteApp** (`write`) — a system-wide writing assistant built with Win32, Windows UI Automation (`IUIAutomation`), Windows `ISpellChecker`, and Microsoft Edge WebView2.

All Windows source files, build scripts, E2E tests, and the per-user `.msi` installer definition live under `windows/`, sharing the 93-rule `macos/src/ruleset.json` and `macos/src/prompts/editor.txt` with macOS. For the complete day-to-day usage walkthrough covering underlines, Fix all, Humanizer voices, Tone detector, Ask AI, and Settings, see the [main README](../README.md).

---

## 1. Prerequisites

1. **Windows 11 (64-bit / x64).**
   - **Microsoft Edge WebView2 Runtime** is pre-installed on Windows 11 (used for the docked Assistant panel and Settings window). If missing, install the [Evergreen WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/).
2. **Rust toolchain (1.85+ / edition 2024)** with Visual Studio C++ Build Tools (MSVC) — install from [rustup.rs](https://rustup.rs/).
3. **For `.msi` packaging (recommended):**
   - **Python 3** + `Pillow`:
     ```powershell
     pip install pillow
     ```
   - **WiX Toolset v4+ (including WiX v7)** — install [WiX Toolset](https://wixtoolset.org/) (e.g., `dotnet tool install --global wix`) and ensure `wix` is on your `PATH` (or set `WIX_EXE` to the full path of `wix.exe`). `build.py` automatically passes `--acceptEula wix7` on WiX v7+.

---

## 2. Build, Package `.msi` & Install

Open **PowerShell** and run:

```powershell
git clone https://github.com/lortiz5122/WriteApp.git
cd WriteApp\windows

# 1. Run offline unit tests
cargo test

# 2a. Build release write.exe and package windows\dist\write-0.1.0-x64.msi
python scripts\build.py

# 2b. Or build, package, silently install the per-user MSI (no admin UAC prompt), and launch write
python scripts\build.py --install
```

**What the per-user `.msi` installs (no administrator elevation required):**
- Binary & WebView2 loader: `%LOCALAPPDATA%\Programs\write\write.exe` and `WebView2Loader.dll`
- Start Menu shortcut: **write**
- Startup entry: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\write` (can be toggled off anytime in **Settings → Customization → Launch at startup**)

You can also double-click `windows\dist\write-0.1.0-x64.msi` to install interactively.

> **Building without WiX:** `cargo build --release` builds `windows\target\release\write.exe`. Make sure `WebView2Loader.dll` (from `windows\target\release\build\webview2-com-sys-*\out\x64\`) sits beside `write.exe` when running it directly; `python scripts\build.py` handles this automatically.

### Verify Installation
1. Look in the **Windows system tray** (bottom-right taskbar, or click the **`^`** overflow chevron) for the teal circular **`w`** icon.
2. Right-click the icon to see the tray menu (*Open write*, *Show while writing*, *Settings...*, *Quit*).
3. Open Notepad, Word, Outlook, Edge, Chrome, Slack, or Teams and type a sentence with a typo—within ~0.5 seconds you should see a color-coded underline and the floating pill.

---

## 3. Configuring AI Backends

Offline checking (Windows `ISpellChecker` COM API + built-in grammar/style rules + shared 93-rule `ruleset.json`) works immediately out of the box with no API key. To enable AI proofreading, Fix all coherence checks, Humanizer voices, Tone detector, and Ask AI, right-click the **`w`** tray icon → **Settings... → Account**:

- **API keys:**
  - **Experiential (API key):** Pick **Experiential (API key)**, choose your model and **Reasoning effort**, click **Enter key**, paste your key, and click **Save**. Stored securely in **Windows Credential Manager** (`io.write.app.experiential`), never logged or written to `settings.json`. Also reads `WRITE_EXPLABS_API_KEY` or `EXPLABS_API_KEY`.
  - **Anthropic (API key):** Pick **Anthropic (API key)**, then set the `ANTHROPIC_API_KEY` environment variable or click **Open** next to **Settings file** to add `"api_key"` (and optional `"base_url"`) in `%APPDATA%\io.write.app\settings.json`.
- **Local CLI subscriptions (`claude` or `agy`):**
  1. Install and sign in to **`claude`** (Claude Code) or **`agy`** (Antigravity / Gemini) in PowerShell / Windows Terminal first, and confirm it responds (`claude --version` / `claude -p "OK"` or `agy --version` / `agy models`).
  2. In **Settings → Account**, choose **Claude CLI (subscription)** or **`agy` CLI (subscription)** and select your model. WriteApp runs the CLI hidden (`CREATE_NO_WINDOW`) so no terminal window flashes.
  3. If status shows **Not found**, click **Set path** and paste the full path returned by `where.exe claude` or `where.exe agy`.
- **Offline-only mode:** Toggle **Use the AI model for rewrites, tones and proofreading** off under **Settings → Customization → Generative AI**.

---

## 4. Shortcuts, System Tray & Platform Differences

| Action | Windows 11 |
| --- | --- |
| Open docked Assistant | `Ctrl+Alt+G` (or tray → **Open write**) |
| Rewrite highlighted selection | `Ctrl+Shift+.` (or click the floating selection button) |
| Close floating card | `Escape` |
| Pause or disable in current app | Tray **`w`** → **Turn off write in \<App\>** (permanent or **for 1 hour**) |
| Settings (Customization / Account / Block List) | Tray **`w`** → **Settings...** |
| Command-line mode | `write.exe --fixall path\to\draft.txt` or `--voice 0` |

### Key Differences from macOS
- **Global shortcut:** Uses `Ctrl+Alt+G` (instead of macOS `Control+G`) so it never conflicts with standard Windows `Ctrl+G` Go-To / Find-Next shortcuts.
- **No Accessibility prompt required:** Uses Windows UI Automation (`IUIAutomation`) and Win32 Edit/RichEdit messages directly.
- **Storage & startup:** Settings live in `%APPDATA%\io.write.app\settings.json`; API keys are stored in **Windows Credential Manager** (`io.write.app.experiential`); startup uses `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\write` (toggleable in Settings).
- **Spelling & UI:** Uses Windows `ISpellChecker` (`en-US`, sharing your Windows user dictionary) and a modern Edge WebView2 UI for the Assistant panel and Settings window.
- **Skipped apps:** Automatically skips terminal/console apps (`WindowsTerminal.exe`, `cmd.exe`, `powershell.exe`, `pwsh.exe`, `conhost.exe`, `mintty.exe`, `alacritty.exe`, `wezterm-gui.exe`) and never reads password fields.

---

## 5. Verification, Troubleshooting & Uninstall

- **Run off-screen E2E verification** against installed `write.exe` (does not steal focus):
  ```powershell
  python tests\e2e_win.py
  ```
- **Assistant or Settings window doesn't open:** Verify the **Microsoft Edge WebView2 Runtime** is installed, and if running a manual `cargo build --release`, ensure `WebView2Loader.dll` is in the same folder as `write.exe`.
- **Logs:** `%LOCALAPPDATA%\io.write.app\write.log` (set `WRIT_LOG=1` when running from a terminal for stderr output).
- **Uninstall:** Remove **write** from **Windows Settings → Apps → Installed apps** (or run `msiexec /x windows\dist\write-0.1.0-x64.msi`). Optionally delete `%APPDATA%\io.write.app` and `%LOCALAPPDATA%\io.write.app` to clear saved settings and logs.
