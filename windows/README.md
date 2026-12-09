# write for Windows 11

Native Rust Windows 11 port of `write` — a system-wide writing assistant with live underlines,
a draggable floating pill and selection button, a docked Assistant panel, and a Grammarly-style
Settings window.

All macOS files live under `macos/`, and every Windows source file, build script, test harness,
and `.msi` installer definition lives under `windows/`.

## Features (macOS Parity)

- **System-wide live checking (UI Automation + Win32 Edit/RichEdit):** reads the focused text
  field across Notepad, Word, Outlook, Chrome, Edge, Slack, Teams, and classic Win32 editors;
  automatically skips terminal/console apps (`WindowsTerminal.exe`, `cmd.exe`, `powershell.exe`,
  `pwsh.exe`, etc.) and never reads password fields.
- **Offline engine:** built-in Windows `ISpellChecker` COM API (`en-US`, sharing Windows' native
  user dictionary for *Add to dictionary*), built-in grammar/clarity/delivery/engagement checks,
  and the repo's shared 93-rule `macos/src/ruleset.json`.
- **AI backends:** supports all four backends from macOS `write` — **Experiential gateway**
  (`gemini-4-neon`, key stored in Windows Credential Manager `io.write.app.experiential` or
  `WRITE_EXPLABS_API_KEY` / `EXPLABS_API_KEY`), **Anthropic Messages API**, local **`agy` CLI**
  subscription, and local **`claude` CLI** subscription (run hidden via `CREATE_NO_WINDOW`).
- **Transparent click-through underlines:** per-pixel alpha layered overlay using the exact
  Grammarly palette (`#ED8A81` Correctness, `#3D98E5` Clarity, `#F4C14E` Delivery, `#8CD15F`
  Engagement). Click any underline to open it in the assistant.
- **Draggable floating pill & selection button:** non-activating layered buttons that never steal
  focus and remember their dragged offset per field.
- **Docked Assistant (`Ctrl+Alt+G`) & Selection Rewrite (`Ctrl+Shift+.`):** Review suggestions
  with category tabs, Accept/Dismiss/Add to dictionary, Undo, Fix all preview (with *Still needs
  you*), Email signature & quoted reply protection, Humanizer (all 5 voices + custom voice),
  Ask AI, Tone detector, Translate, Paraphrase, Explain, Summarize, Expand, Improve, Professional,
  Confident, Friendly, Concise, Writing ideas, and Review for issues.
- **System Tray & Settings (`%APPDATA%\io.write.app\settings.json`):** Turn off in current app
  (permanently or for 1 hour), Open write, Show while writing, 3-tab Settings window
  (Customization, Account, Block List), and Launch at Windows startup (`HKCU\...\Run\write`).

## Build, Package MSI & Install

```powershell
# Run offline unit tests
cd windows
cargo test

# Build release write.exe and package windows/dist/write-0.1.0-x64.msi
python scripts\build.py

# Build, package, silently install per-user MSI (no UAC), and launch
python scripts\build.py --install

# Run off-screen, zero-focus-stealing E2E verification against installed write.exe
python tests\e2e_win.py
```

## Platform Differences from macOS

- **Global shortcuts:** `Ctrl+Alt+G` opens the assistant (avoiding Windows' `Ctrl+G` Go-To /
  Find-Next shortcut); `Ctrl+Shift+.` opens the selection rewrite panel.
- **Credential & settings storage:** Settings live in `%APPDATA%\io.write.app\settings.json`;
  API keys are stored in Windows Credential Manager (`io.write.app.experiential`) instead of
  macOS Keychain; logs write to `%LOCALAPPDATA%\io.write.app\write.log`.
- **Installer & startup:** Per-user WiX `.msi` installs cleanly to
  `%LOCALAPPDATA%\Programs\write\write.exe` without requiring administrator UAC elevation, creates
  a Start Menu shortcut, and registers `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\write`.
- **Spelling & accessibility:** Uses Windows' native `ISpellChecker` COM API instead of
  `NSSpellChecker` and Windows UI Automation (`IUIAutomation`) + Win32 Edit/RichEdit messages
  instead of macOS Accessibility (`AXUIElement`) / WebKit text markers.
