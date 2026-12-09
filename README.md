# write

**A free, open-source, system-wide writing assistant for macOS and Windows 11.**

`write` brings a Grammarly-style desktop writing experience to every app you write in—live color-coded underlines, a floating count pill, a docked Assistant panel, one-click Fix All with diff previews, Humanizer voices, tone rewrites, and offline proofreading—built in native Rust with **no subscription paywall**. Bring your own API key or use an existing local CLI subscription (`claude` or `agy`).

> **Free to use, grab, fork, and contribute.** MIT licensed.

---

## Highlights

- **System-wide across desktop apps** — Works directly inside your existing editors, browsers, mail clients, and chat apps:
  - **macOS:** Uses the native Accessibility API and WebKit text markers (tested in TextEdit, Notes, Apple Mail, Outlook, Safari, Chrome, Microsoft Word, Slack, and Teams).
  - **Windows 11:** Uses Windows UI Automation (`IUIAutomation`) and Win32 Edit/RichEdit APIs (works in Notepad, Word, Outlook, Chrome, Edge, Slack, Teams, and classic Win32 editors).
  - Automatically skips terminals/consoles (`Terminal`, `iTerm`, `WindowsTerminal.exe`, `cmd.exe`, `powershell.exe`, `pwsh.exe`, etc.) and **never reads password fields**.
- **Live color-coded underlines** — Transparent click-through overlays track scrolling, window moves, and edits in real time:
  - **Red** — Correctness (spelling, grammar, punctuation, agreement, tense, articles, confused words)
  - **Blue** — Clarity (wordiness, passive voice, filler, hedging, readability)
  - **Amber** — Delivery (tone, jargon, clichés, undermining or harsh phrasing)
  - **Green** — Engagement (weak intensifiers, repetition, sentence variety)
- **Draggable floating pill & selection button** — Non-focus-stealing overlays that stay out of your way and remember where you drag them:
  - **Floating pill:** Sits beside the active text field with an issue count (red) or a clean check mark (green).
  - **Selection button:** Appears next to highlighted text for instant scoped fixes and rewrites.
- **Docked Assistant panel** — A 450 × 700 side panel docked to the right edge of your screen (native AppKit on macOS, modern Edge WebView2 on Windows 11) with:
  - Category tabs (*Correctness*, *Clarity*, *Engagement*, *Delivery*)
  - Click-to-accept suggestion cards, bundled per-sentence fixes, *Dismiss*, *Add to dictionary*, and *Undo*
  - Right-hand tool rail with hover tips on every icon
- **Fix All with visual diff preview** — Shows every edit inline (old words struck through, replacements in bold) before changing a single character. Re-checks iteratively until clean, fixes paragraph-level coherence and logical flow, and lists ambiguous details under **"Still needs you"** instead of inventing facts.
- **Selection-scoped editing** — Highlight any passage to narrow underlines, counts, Fix All, and AI tools exclusively to your selection.
- **Email signature & quoted-reply protection** — Automatically detects and leaves email signatures (`-- `, sign-offs like `Best regards,`, contact blocks, Gmail `gmail_signature`, Outlook `Signature`) and quoted reply threads (`From: ... Sent: ...`, `On ... wrote:`) completely untouched.
- **Offline proofreading + 93-rule engine** — Runs locally with zero network dependency using the OS native spell checker (`NSSpellChecker` on macOS, `ISpellChecker` COM on Windows—sharing your OS user dictionary) plus a built-in grammar/style engine and the shared 93-rule house rule set (`macos/src/ruleset.json`) with configurable style profiles (`formal`, `informal`, `academic`, `business`, `email`, `creative`, `technical`, `legal`).
- **Humanizer voices** — Rewrite paragraph by paragraph in 5 built-in voices (*The Humanizer*, *The Precisionist*, *The Everyday Voice*, *The Executive*, *The Scholar*) or *Describe a voice*, reviewing each paragraph with Accept, Dismiss, and Accept All.
- **Full AI writing toolkit** — Ask AI (custom instruction), Tone detector, Paraphrase, Humanize, Translate, Explain it, Summarize, Expand, Improve, Professional, Confident, Friendly, Diplomatic, Concise, Formal, Casual, Writing Ideas, and Review for issues.
- **Settings & per-app Block List** — 3-tab Settings window (*Customization*, *Account*, *Block List*) with instant live updates, category toggles, "Show while writing", per-app permanent disable or 1-hour pause from the menu bar / system tray, and Launch at startup.

---

## Keyboard Shortcuts & CLI Modes

| Action | macOS | Windows 11 |
| --- | --- | --- |
| Open docked Assistant | `Control+G` | `Ctrl+Alt+G` |
| Open selection rewrite card | `Control+Shift+.` | `Ctrl+Shift+.` |
| Close floating card | `Escape` | `Escape` |

*(On macOS, `Control+G` yields automatically if another app already holds that shortcut. On Windows, `Ctrl+Alt+G` avoids conflicting with standard `Ctrl+G` Go-To / Find-Next shortcuts.)*

You can also run `write` on a text file from the command line:

```sh
# Run Fix All on a file and print the result
write --fixall path/to/draft.txt

# Run a Humanizer voice (0-4) on a file
write --voice 0 path/to/draft.txt
```

---

## AI Backends (API Keys & CLI Subscriptions)

Offline spelling and rule-based checking work out of the box with no account or key. For AI proofreading, Fix All coherence checks, tone rewrites, Humanizer voices, Ask AI, and reviews, open **Settings → Account** and choose one of four backends:

| Backend | Type | How it authenticates | Default model |
| --- | --- | --- | --- |
| **Claude CLI (`claude`)** | Local CLI subscription | Uses your signed-in local Claude Code CLI (`claude`) | `sonnet` (`opus`, `haiku`, or model IDs) |
| **`agy` CLI (`agy`)** | Local CLI subscription | Uses your signed-in local Antigravity / Gemini CLI (`agy`) | `gemini-4-neon-low` (auto-discovers models via `agy models`) |
| **Anthropic (`anthropic`)** | API key | `ANTHROPIC_API_KEY` env var or `api_key` in `settings.json` (`https://api.anthropic.com`, or custom `base_url`) | `claude-sonnet-5-5` |
| **Experiential / OpenAI-compatible (`experiential`)** | API key | macOS Keychain / Windows Credential Manager (`io.write.app.experiential`), `WRITE_EXPLABS_API_KEY`, `EXPLABS_API_KEY`, or `experiential_api_key` | `gemini-4-neon` (configurable `experiential_base_url` & reasoning effort) |

### Important: How Subscription-Based Backends Work

Subscription-based backends (**Claude CLI** and **`agy` CLI**) do **not** sign in to your account inside `write` or handle OAuth directly. Instead, `write` invokes the local **`claude`** or **`agy`** CLI tool on your machine (running in isolated/no-tool mode, with no console window flashed on Windows).

**Before selecting a CLI subscription backend in `write`, you must:**

1. **Install the CLI tool** (`claude` for Claude Code, or `agy` for Antigravity/Gemini) on your machine.
2. **Sign in and configure it in your terminal** using your active subscription.
3. **Verify it works from your shell** (for example, `claude --version` or `agy models`) so its credentials are active.
4. Open `write` → **Settings → Account**, pick **Claude CLI (subscription)** or **`agy` CLI (subscription)**, and pick your model.
   - `write` automatically searches standard user, Homebrew, Cargo, npm, and `PATH` locations. If your CLI lives somewhere custom, set the binary path override directly in **Settings → Account**.

### Switching Backends or Setting API Keys

- **In the UI:** Open **Settings → Account** from the menu bar (macOS) or system tray (Windows) to switch providers, pick a model, set a CLI binary path, or paste an API key (saved directly to macOS Keychain or Windows Credential Manager).
- **Via `settings.json`:**
  - macOS: `~/Library/Application Support/io.write.app/settings.json`
  - Windows: `%APPDATA%\io.write.app\settings.json`
  - Optional style profiles: set `"profile": "formal"` or comma-separated values such as `"email,technical"` to activate style rules in `ruleset.json`.

---

## Build & Install

### Prerequisites

- **Rust toolchain** (edition 2024 — Rust 1.85+ via [rustup](https://rustup.rs/))
- **macOS:** macOS 13+ with Xcode Command Line Tools (`xcode-select --install`)
- **Windows 11:**
  - Microsoft Edge WebView2 Runtime (pre-installed on Windows 11)
  - For `.msi` packaging: Python 3 + `pillow` (`pip install pillow`) and [WiX Toolset v4+](https://wixtoolset.org/) (`wix` on `PATH` or `WIX_EXE`)

### macOS

```sh
git clone https://github.com/lortiz5122/WriteApp.git
cd WriteApp/macos

# Run offline unit tests
cargo test

# Build /Applications/write.app and install the LaunchAgent (starts at login)
./scripts/install.sh
```

On first launch, grant **Accessibility** permission to `write` in **System Settings → Privacy & Security → Accessibility** so it can read focused text fields and place underlines.

- To rebuild and run without reinstalling the LaunchAgent: `./scripts/build.sh --run`
- Tip: To keep your macOS Accessibility grant across rebuilds, create a local code-signing certificate (default name `writ-dev`, or pass `WRIT_SIGN_IDENTITY="Your Cert"`). Without one, `build.sh` falls back to ad-hoc signing.
- To reset the Accessibility permission prompt: `tccutil reset Accessibility io.write.app`
- Logs: `~/Library/Logs/io.write.app.log` (set `WRIT_LOG=1` when debugging)

### Windows 11

```powershell
git clone https://github.com/lortiz5122/WriteApp.git
cd WriteApp\windows

# Run offline unit tests
cargo test

# Option A: Build write.exe directly (no WiX required)
cargo build --release

# Option B: Build release write.exe and package a per-user .msi installer
python scripts\build.py

# Option C: Build, package, silently install per-user MSI (no UAC admin prompt), and launch
python scripts\build.py --install
```

The per-user `.msi` (`windows/dist/write-0.1.0-x64.msi`) installs cleanly to `%LOCALAPPDATA%\Programs\write\write.exe` without requiring administrator elevation, adds a Start Menu shortcut, and registers startup under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\write` (toggleable in Settings).

- Logs: `%LOCALAPPDATA%\io.write.app\write.log`

---

## Privacy & Local-First Design

- **100% offline capable:** Spelling and the local 93-rule engine run completely on-device. You can turn off AI models anytime in **Settings → Customization**.
- **No `write` cloud or telemetry:** `write` does not run a central server or collect analytics. When AI is enabled, text is sent only to the provider or local CLI you configure.
- **Sensitive contexts excluded:** Password fields and terminal/console apps are skipped automatically; email signatures and quoted replies are excluded from checks and rewrites.
- **OS-native credential storage:** API keys entered in Settings are stored in **macOS Keychain** or **Windows Credential Manager**, never logged.

---

## Project Layout

```text
WriteApp/
├── macos/                   # macOS native Rust app (AppKit + Accessibility API)
│   ├── src/
│   │   ├── ax.rs, axweb.rs  # Accessibility & WebKit text-marker bridge
│   │   ├── rules.rs         # Offline engine (NSSpellChecker + grammar/style checks)
│   │   ├── ruleset.json     # Shared 93-rule house rule set (used by macOS & Windows)
│   │   ├── ruleset.rs       # Offline pattern/list rule evaluator
│   │   ├── llm.rs           # AI backends (API keys + local claude / agy CLIs)
│   │   ├── fixall.rs        # Iterative Fix All engine & diff preview builder
│   │   ├── mail.rs          # Email signature & quoted-reply boundary detection
│   │   ├── overlay.rs       # Transparent click-through underline windows
│   │   ├── card.rs          # Floating suggestion card & docked Assistant panel
│   │   ├── pill.rs, selbtn.rs, drag.rs, hovertip.rs
│   │   ├── prefs.rs, settings.rs, statusbar.rs
│   │   └── prompts/editor.txt
│   └── scripts/             # build.sh, install.sh, and macOS E2E scripts
└── windows/                 # Windows 11 native Rust app (Win32 + UI Automation + WebView2)
    ├── src/
    │   ├── uia.rs, apply.rs # Windows UI Automation & Win32 Edit/RichEdit bridge
    │   ├── rules.rs, ruleset.rs, llm.rs, fixall.rs, mail.rs
    │   ├── overlay.rs, card.rs, pill.rs, selbtn.rs, drag.rs, hovertip.rs
    │   ├── prefs.rs, settings.rs, statusbar.rs, webui.rs
    │   └── ui/              # WebView2 Assistant & Settings HTML/CSS/JS
    ├── installer/write.wxs  # Per-user WiX v4+ MSI definition
    ├── scripts/build.py     # Release build + MSI packager/installer
    └── tests/e2e_win.py     # Off-screen Windows E2E test harness
```

---

## Free to Use, Grab, and Contribute

`write` is built to be **free to use, grab, customize, and improve together**:

- **Use it & fork it:** Clone it, build it for your own workflow, customize `macos/src/ruleset.json` or `macos/src/prompts/editor.txt`, or add your favorite AI backend.
- **Report bugs & request features:** Open an issue on [GitHub Issues](https://github.com/lortiz5122/WriteApp/issues/new).
- **Contribute pull requests:** PRs are welcome! Great areas to help include new AI providers (e.g., Ollama, OpenAI, direct Gemini API), additional rules/locales, Linux support, app-specific accessibility fixes, and UI polish.
  - Before opening a PR, please run `cargo test` in `macos/` (on macOS) and/or `windows/` (on Windows).

---

## License

Released under the [MIT License](LICENSE).
