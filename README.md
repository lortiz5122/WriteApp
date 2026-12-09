# WriteApp (`write`)

**A free, open-source, system-wide writing assistant for macOS and Windows 11.**

`WriteApp` (installed as **`write`**) brings a Grammarly-style desktop writing experience to almost every app you type in—live color-coded underlines, a floating issue-count pill, a docked Assistant panel, one-click **Fix all** with inline diff previews, Humanizer voices, tone detection, and custom AI rewrites—built in native Rust with **no subscription paywall**.

Offline spell checking and grammar/style checking work immediately out of the box with **zero API keys and no internet connection**. When you want AI-powered proofreading and rewrites, connect your own API key or reuse an existing local CLI subscription (`claude` or `agy`).

> **Free to use, grab, fork, and contribute.** Released under the MIT License.

---

## Contents

- [1. What WriteApp Does & How It Works](#1-what-writeapp-does--how-it-works)
- [2. Installation](#2-installation)
  - [macOS](#macos)
  - [Windows 11](#windows-11)
- [3. Configuring AI Backends](#3-configuring-ai-backends)
  - [Option A: API Keys](#option-a-api-keys)
  - [Option B: Existing AI Subscriptions via Local CLI (`claude` or `agy`)](#option-b-existing-ai-subscriptions-via-local-cli-claude-or-agy)
  - [Option C: Offline-Only Mode](#option-c-offline-only-mode)
- [4. How to Use WriteApp Day-to-Day](#4-how-to-use-writeapp-day-to-day)
  - [Typing in Any App (Underlines & Floating Pill)](#typing-in-any-app-underlines--floating-pill)
  - [Reviewing Suggestions, Adding Words, Undo & Fix All](#reviewing-suggestions-adding-words-undo--fix-all)
  - [Using the Assistant Panel & AI Tools](#using-the-assistant-panel--ai-tools)
  - [Targeted Edits on Highlighted Text](#targeted-edits-on-highlighted-text)
  - [Managing Settings, Block List & Tray / Menu Bar](#managing-settings-block-list--tray--menu-bar)
  - [Keyboard Shortcuts & Command-Line Mode](#keyboard-shortcuts--command-line-mode)
- [5. Troubleshooting & Privacy](#5-troubleshooting--privacy)
- [Project Layout](#project-layout)
- [Contributing & License](#contributing--license)

---

## 1. What WriteApp Does & How It Works

WriteApp runs quietly in your menu bar (macOS) or system tray (Windows 11) and checks your text wherever you type—email clients, documents, web browsers, and chat apps.

It uses a **two-layer engine**:

1. **Always-on Offline Layer (no account, no API key, no internet required)**
   - **Native OS spell checking:** Uses `NSSpellChecker` on macOS and the Windows `ISpellChecker` COM API on Windows 11, sharing your system user dictionary so words you add stay recognized across apps.
   - **Built-in grammar/style engine + 93-rule house rule set** (`macos/src/ruleset.json`, shared by both platforms): Catches grammar, punctuation, confused words, wordiness, passive voice, hedging, clichés, weak intensifiers, and repetition locally in milliseconds.
   - Supports optional style profiles in `settings.json` (`formal`, `informal`, `academic`, `business`, `email`, `creative`, `technical`, `legal`).

2. **Optional AI Layer (bring your own API key or local CLI subscription)**
   - Deep proofreading and multi-sentence coherence checks inside **Fix all**.
   - **Humanizer** (5 built-in natural voices + custom voice descriptions), **Tone detector**, **Paraphraser**, **Translate**, **Explain it**, **Summarize**, **Expand**, **AI Rewriter (`Improve`)**, tone adjustments (*Professional*, *Confident*, *Friendly*, *Diplomatic*, *Formal*, *Casual*), **Writing ideas**, **Editor review**, and **AI Chat (`Ask AI`)**.

**Where it works:**
- **macOS:** Uses the macOS Accessibility API (`AXUIElement`) and WebKit text markers (tested in TextEdit, Notes, Apple Mail, Outlook, Safari, Chrome, Microsoft Word, Slack, and Teams).
- **Windows 11:** Uses Windows UI Automation (`IUIAutomation`) and Win32 Edit/RichEdit APIs (works in Notepad, Microsoft Word, Outlook, Chrome, Edge, Slack, Teams, and classic Win32 editors).
- **Automatically excluded:** Terminal/console apps and password fields are never read or underlined. Email signatures and quoted reply threads are automatically detected and left untouched.

---

## 2. Installation

Both macOS and Windows builds are compiled locally from source with Rust. See [`macos/README.md`](macos/README.md) or [`windows/README.md`](windows/README.md) for platform-specific notes.

### macOS

#### Prerequisites
1. **macOS 13 (Ventura) or newer.**
2. **Xcode Command Line Tools** — install in Terminal:
   ```sh
   xcode-select --install
   ```
3. **Rust toolchain (1.85+ / Rust 2024 edition)** — install from [rustup.rs](https://rustup.rs/):
   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```
   Restart your terminal (or run `source "$HOME/.cargo/env"`) and confirm `rustc --version` prints `1.85.0` or higher.

#### Build & Install
```sh
git clone https://github.com/lortiz5122/WriteApp.git
cd WriteApp/macos

# 1. Run offline unit tests to verify the build environment
cargo test

# 2. Build /Applications/write.app, install the login LaunchAgent, and start write
./scripts/install.sh
```

> **Quick local run without installing LaunchAgent:** Run `./scripts/build.sh --run` to build `dist/write.app` and launch it directly.

#### First Launch: Grant macOS Accessibility Permission
macOS requires explicit Accessibility permission before `write` can read focused text fields and draw underlines:

1. Open **System Settings → Privacy & Security → Accessibility**.
2. Click the **`+`** button if `write` is not already listed, select **`/Applications/write.app`**, and toggle the switch **On**.
3. If macOS already prompted you on launch, clicking **Open System Settings** takes you straight to this screen.

> **Tip for developers who rebuild frequently:** macOS ties Accessibility grants to an app's code signature. Create a local self-signed code-signing certificate named `writ-dev` in Keychain Access (or set `WRIT_SIGN_IDENTITY="Your Cert"` before building) so your Accessibility permission survives rebuilds. Without one, `build.sh` falls back to ad-hoc signing.

#### Verify It's Running
Look at the top-right **macOS menu bar** for the circular **`w`** icon. Click it to see quick actions (*Open write*, *Show while writing*, *Settings...*, *Quit*).

---

### Windows 11

#### Prerequisites
1. **Windows 11 (64-bit / x64).**
   - **Microsoft Edge WebView2 Runtime** is pre-installed on Windows 11 (used for the Assistant panel and Settings window). If it was removed, install the [Evergreen WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/).
2. **Rust toolchain (1.85+ / Rust 2024 edition)** with the **MSVC C++ Build Tools** — install via [rustup.rs](https://rustup.rs/) (the installer guides you through installing the Visual Studio C++ Build Tools if missing).
3. **For building the `.msi` installer (recommended):**
   - **Python 3** with `Pillow`:
     ```powershell
     pip install pillow
     ```
   - **WiX Toolset v4+ (including WiX v7)** — install [WiX Toolset](https://wixtoolset.org/) (for example via `dotnet tool install --global wix`) and make sure `wix` is on your `PATH` (or set the `WIX_EXE` environment variable to the full path of `wix.exe`). The build script automatically handles WiX v7 EULA acceptance.

#### Build & Install (Per-User `.msi` — No Admin UAC Prompt)
Open **PowerShell** and run:

```powershell
git clone https://github.com/lortiz5122/WriteApp.git
cd WriteApp\windows

# 1. Run offline unit tests
cargo test

# 2a. Build release write.exe and package windows\dist\write-0.1.0-x64.msi
python scripts\build.py

# 2b. Or build, package, silently install per-user MSI (no admin prompt), and launch write
python scripts\build.py --install
```

**What the `.msi` installer does:**
- Installs cleanly to `%LOCALAPPDATA%\Programs\write\write.exe` (together with `WebView2Loader.dll`) with **no administrator UAC prompt required**.
- Adds a **write** shortcut to your **Start Menu**.
- Registers automatic startup at sign-in under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\write` (you can turn this off anytime in **Settings → Customization → Launch at startup**).
- You can also install manually by double-clicking `windows\dist\write-0.1.0-x64.msi`.

> **Building `write.exe` without WiX:** You can run `cargo build --release` directly to produce `windows\target\release\write.exe`. Note that `WebView2Loader.dll` (generated under `windows\target\release\build\webview2-com-sys-*\out\x64\`) must be copied next to `write.exe` for the WebView2 UI to open; `python scripts\build.py` handles this automatically.

#### Verify It's Running
1. Look in the **Windows system tray** (bottom-right corner of the taskbar, or click the **`^`** hidden icons chevron) for the teal circular **`w`** icon.
2. Right-click the icon to confirm the menu (*Open write*, *Show while writing*, *Settings...*, *Quit*).
3. Open **Settings → Customization** to verify **Launch at startup** is enabled if you want `write` to start automatically when you sign in to Windows.

---

## 3. Configuring AI Backends

You can use WriteApp with **API keys**, with an **existing local CLI subscription**, or **completely offline**. To configure or switch backends at any time:

1. Click the **`w`** icon in your **menu bar** (macOS) or **system tray** (Windows 11).
2. Click **Settings...** → open the **Account** tab.
3. Every change saves immediately and applies on the next check—no restart needed.

| Backend (`AI service` picker) | Type | How it authenticates | Default model |
| --- | --- | --- | --- |
| **Experiential (API key)** | API key | Saved in macOS Keychain / Windows Credential Manager (`io.write.app.experiential`), or `WRITE_EXPLABS_API_KEY` / `EXPLABS_API_KEY` env var | `gemini-4-neon` (configurable reasoning effort) |
| **Anthropic (API key)** | API key | `ANTHROPIC_API_KEY` env var, or `api_key` in `settings.json` (`https://api.anthropic.com` or custom `base_url`) | `claude-sonnet-5-5` |
| **Claude CLI (subscription)** | Local CLI | Uses your already-signed-in local Claude Code CLI (`claude`) | `sonnet` (`opus`, `haiku`, or model IDs) |
| **`agy` CLI (subscription)** | Local CLI | Uses your already-signed-in local Antigravity / Gemini CLI (`agy`) | `gemini-4-neon-low` (auto-discovers models via `agy models`) |

---

### Option A: API Keys

#### Experiential / OpenAI-Compatible API Key (via Settings UI)
1. Open **Settings → Account**.
2. Set **AI service** to **Experiential (API key)**.
3. Pick your **Model** (default: `gemini-4-neon`) and **Reasoning effort** (`Minimal`, `Low`, `Medium`, or `High`).
4. Next to **Experiential API key**, click **Enter key** (or **Change**), paste your API key, and click **Save**.
5. **Secure storage:** Your key is saved directly to **macOS Keychain** (`io.write.app.experiential`) or **Windows Credential Manager** (`io.write.app.experiential`)—never logged and never written into `settings.json`.
   - *(Optional advanced config)* You can also set the `WRITE_EXPLABS_API_KEY` or `EXPLABS_API_KEY` environment variable, or set `experiential_base_url` in `settings.json` to point at an OpenAI-compatible HTTPS endpoint (or `http://localhost` / `http://127.0.0.1` for a local model server).

#### Anthropic API Key
1. Open **Settings → Account**.
2. Set **AI service** to **Anthropic (API key)** and pick your **Model** (default: `claude-sonnet-5-5`).
3. Supply your Anthropic API key in either of two ways:
   - **Environment variable (recommended):** Set `ANTHROPIC_API_KEY` in your user environment.
   - **Settings file:** Click **Open** / **Open settings file** in **Settings → Account**, add `"api_key": "your-anthropic-key"` (and optional `"base_url"` for a custom HTTPS or localhost proxy), and save:
     - macOS: `~/Library/Application Support/io.write.app/settings.json` (saved with `0600` owner-only permissions)
     - Windows: `%APPDATA%\io.write.app\settings.json`
4. Re-open **Settings → Account** and confirm **API key** reads **Set**.

---

### Option B: Existing AI Subscriptions via Local CLI (`claude` or `agy`)

If you already pay for a **Claude** subscription (via Claude Code CLI) or an **Antigravity / Gemini** subscription (via `agy` CLI), you do **not** need a separate API key.

> **Important:** WriteApp does **not** sign in to your account inside the app or handle OAuth logins. Instead, WriteApp runs the local `claude` or `agy` CLI installed on your computer (in non-interactive, text-only mode with tools/MCP disabled, and with no console window flashed on Windows).

**Follow these steps in order:**

1. **Install the CLI tool** on your computer:
   - For Claude: install **Claude Code** (`claude`).
   - For Gemini / Antigravity: install **`agy`**.
2. **Sign in to the CLI in your terminal** (Terminal.app on macOS; PowerShell or Windows Terminal on Windows) using your active subscription.
3. **Verify it responds from your shell** before configuring WriteApp:
   ```sh
   # If using Claude CLI:
   claude --version
   claude -p "Reply with OK"

   # If using agy CLI:
   agy --version
   agy models
   ```
   Make sure the command succeeds without asking you to log in.
4. **Select the CLI backend in WriteApp:**
   - Open **Settings → Account**.
   - Set **AI service** to **Claude CLI (subscription)** or **`agy` CLI (subscription)**.
   - Confirm the status line under **Claude CLI** / **`agy` CLI** says **Found (...)**.
   - Pick your preferred **Model** from the **Model** dropdown.
5. **If WriteApp says "Not found":**
   - Find the executable's full path in your terminal (`which claude` / `which agy` on macOS, or `where.exe claude` / `where.exe agy` on Windows).
   - Click **Set path** in **Settings → Account**, paste the full path, and click **Save**.

---

### Option C: Offline-Only Mode

Want purely local, zero-network proofreading with no API key and no CLI?

1. **Works immediately:** Out of the box, WriteApp automatically runs native OS spell checking + the built-in grammar/style engine + the 93-rule house rule set even if no API key or CLI is configured.
2. **To explicitly disable all AI features:** Open **Settings → Customization**, scroll to **Generative AI**, and switch **Use the AI model for rewrites, tones and proofreading** **Off**.
   - All offline underlines, suggestion cards, **Add to dictionary**, **Undo**, and offline **Fix all** fixes continue working locally with zero network requests.

---

## 4. How to Use WriteApp Day-to-Day

### Typing in Any App (Underlines & Floating Pill)

1. Click into any text field—an email in Apple Mail or Outlook, a document in Word, a message in Slack or Teams, a form in Chrome/Edge/Safari, or a draft in Notes/TextEdit/Notepad—and start typing.
2. About **half a second** after you pause typing, WriteApp checks your text and draws **transparent, click-through underlines** beneath issues:
   - **Red** — **Correctness** (spelling, grammar, punctuation, agreement, tense, articles, confused words)
   - **Blue** — **Clarity** (wordiness, passive voice, filler, hedging, readability)
   - **Amber** — **Delivery** (tone, formality, jargon, clichés, harsh phrasing)
   - **Green** — **Engagement** (weak intensifiers, repetition, vocabulary, sentence variety)
3. Look near the edge of your text field for the **floating pill**:
   - Shows a **red number** when suggestions are available, or a **green checkmark** when your text looks clean.
   - It never steals keyboard focus while you type.
   - **Drag it anywhere** around the text field and WriteApp remembers your preferred position.

---

### Reviewing Suggestions, Adding Words, Undo & Fix All

1. **Open a suggestion:** Click directly on any **colored underline** in your text, or click the **floating pill**. The **Assistant panel** opens docked to the right edge of your screen.
2. **Filter by category:** At the top of the **Proofread** tab, use the filter pills (**All**, **Grammar** / **Correctness**, **Clarity**, **Delivery**, **Engagement**) to focus on one category at a time.
3. **Accept or dismiss a card:**
   - Click any collapsed item in the list to expand it.
   - Review the inline diff (removed words struck through, replacement highlighted) and short explanation.
   - Click **Accept** (or an alternative suggestion button) to apply the edit right inside your app, or click **Dismiss** to ignore it for this session.
4. **Add a word to your dictionary:** For a spelling suggestion on a valid name, acronym, or custom term, click the **`···`** (More options) button on the card and choose **Add to dictionary**. It saves to your OS user dictionary so it won't be flagged again.
5. **Undo a change:** Right after applying an edit, an **Undo** link appears at the top of the list—click it to revert the last change immediately.
6. **Use Fix all (with preview & email protection):**
   - Click **Fix all (N)** in the top-right corner of the Assistant panel.
   - WriteApp prepares a full pass (running offline fixes plus—when AI is enabled—paragraph-level coherence and flow checks) and shows a **visual diff preview** before altering a single character.
   - If a sentence is ambiguous (for example, an unclear pronoun where only you know who "they" refers to), WriteApp refuses to guess and lists it under **Still needs you** instead.
   - **Email protection:** Signatures (`-- `, `Best regards,`, contact blocks, Gmail/Outlook signatures) and quoted reply chains (`From: ... Sent: ...`, `On ... wrote:`) are detected automatically and never modified.
   - Click **Apply all N changes** to apply, or **Cancel** to leave your text untouched.

---

### Using the Assistant Panel & AI Tools

You can open the docked **Assistant panel** anytime in three ways:
- Press **`Control+G`** (macOS) or **`Ctrl+Alt+G`** (Windows 11).
- Click the **floating pill** next to your text field.
- Click the **`w`** icon in the menu bar / system tray → **Open write**.

Inside the panel:
- **Proofread** and **Strengthen writing** tabs sit at the top, along with a live **Writing quality** meter and word count.
- The **right-hand tool rail** gives one-click access to every writing tool (hover any icon to see its name and description):

| Tool | What it does |
| --- | --- |
| **AI Chat (`Ask AI`)** | Type any custom instruction about your draft (e.g., *"make this shorter and friendlier"*, *"turn into 3 bullet points"*) and press **Enter**. |
| **write (`Proofread`)** | View category-filtered suggestion cards and run **Fix all**. |
| **Paraphraser** | Reword your passage while keeping the same meaning and facts. |
| **Tone detector** | Shows the top 1–3 tones readers are likely to perceive (requires 3+ words), plus one-click **Adjust tone** chips (*Professional*, *Confident*, *Friendly*, *Diplomatic*, *Formal*, *Casual*). |
| **Humanizer** | Rewrites paragraph by paragraph in 5 built-in voices—**The Humanizer** *(Reduce AI score)*, **The Precisionist**, **The Everyday Voice**, **The Executive**, **The Scholar**—or type any custom style under **Describe a voice**. Review each paragraph with **Accept**, **Dismiss**, or **Accept all**. |
| **AI Rewriter (`Improve`)** | Tightens clarity, flow, and word choice while preserving your meaning. |
| **Make it concise** | Cuts wordiness and filler without losing key facts. |
| **Expand** | Elaborates with clearer explanation and detail without inventing facts. |
| **Summarize** | Distills your passage into a brief summary of the main points. |
| **Translate** | Translates your text into Spanish, French, German, Portuguese, Japanese, Chinese, or any language you type. |
| **Explain it** | Gives a plain-English explanation of what the passage means and unpacks jargon or hard phrasing (without rewriting your text). |
| **Professional / Friendly** | One-click tone rewrites right from the rail. |
| **Writing ideas** | Lists concrete editorial suggestions on what to add, cut, or sharpen. |
| **Editor review** | Highlights substantive issues a careful human editor would raise. |

On any rewrite result, click **Replace text** to update your app directly, **Copy** to copy the result to your clipboard, or pick a **Try another** chip to iterate.

---

### Targeted Edits on Highlighted Text

When you only want to check or rewrite a single sentence or paragraph instead of the whole document:

1. **Highlight** the text you want to edit in any app.
2. Either click the small **selection button** that floats next to your highlight, or press **`Control+Shift+.`** (macOS) / **`Ctrl+Shift+.`** (Windows 11).
3. WriteApp automatically narrows underlines, suggestion counts, **Fix all**, **Humanizer**, **Tone detector**, **Translate**, and **Ask AI** strictly to your highlighted selection (you'll see *"Scoped to your highlighted selection."* in the panel).

---

### Managing Settings, Block List & Tray / Menu Bar

#### Quick Controls (Menu Bar on macOS / System Tray on Windows)
Click the **`w`** icon anytime to:
- **Turn off write in \<Current App\>** — permanently disables WriteApp in that app (switches to **Turn on write in \<Current App\>** when blocked).
- **Turn off write in \<Current App\> for 1 hour** — pauses checking in that app for 60 minutes, then resumes automatically (even if you restart).
- **Open write** — opens the docked Assistant panel.
- **Show while writing** — shows or hides the floating pill beside text fields.
- **Settings...** — opens the 3-tab Settings window.
- **Give Feedback** / **Report issue** — opens GitHub Issues.
- **Quit** — exits WriteApp cleanly (stays closed until you launch it again or sign in next).

#### The 3-Tab Settings Window
- **Customization:**
  - **Check my writing** — master switch for underlines and suggestions across all apps.
  - **Suggestions** — independently toggle **Correctness**, **Clarity**, **Delivery**, and **Engagement**.
  - **Show while writing** — show/hide the floating pill.
  - **Shortcuts** — reference for your platform's global shortcuts.
  - **Launch at startup** — toggle auto-start on Windows (shows LaunchAgent status on macOS).
  - **Generative AI** — toggle **Use the AI model for rewrites, tones and proofreading** on or off.
- **Account:**
  - Switch **AI service**, choose **Model**, configure **Reasoning effort** (Experiential), enter/change your **API key** or **CLI path**, and click **Open** / **Open settings file** to edit `settings.json` directly (for example, to set `"profile": "email,technical"`).
- **Block List:**
  - Shows every app you permanently disabled or paused for 1 hour (with minutes remaining).
  - Click **Turn on** next to any app, or click **Turn on all** to re-enable everything.

---

### Keyboard Shortcuts & Command-Line Mode

| Action | macOS | Windows 11 |
| --- | --- | --- |
| Open docked Assistant | `Control+G` | `Ctrl+Alt+G` |
| Rewrite highlighted selection | `Control+Shift+.` | `Ctrl+Shift+.` |
| Close floating card | `Escape` | `Escape` |

*(On macOS, `Control+G` yields automatically if another app already holds it. On Windows, `Ctrl+Alt+G` avoids conflicting with standard `Ctrl+G` Go-To / Find-Next shortcuts.)*

You can also run `write` on a plain text file from your terminal:

```sh
# Run Fix all on a file and print the corrected text
write --fixall path/to/draft.txt

# Run a Humanizer voice (0 = Humanizer, 1 = Precisionist, 2 = Everyday, 3 = Executive, 4 = Scholar)
write --voice 0 path/to/draft.txt
```

---

## 5. Troubleshooting & Privacy

### Common Questions & Fixes

- **Underlines are not appearing when I type:**
  - Pause for ~0.5 seconds after typing so the check settles.
  - Open the menu bar / tray menu and make sure the app isn't paused or disabled, and verify **Settings → Customization → Check my writing** is **On**.
  - **Terminals and password fields are skipped automatically** by design (`Terminal`, `iTerm2`, `WindowsTerminal.exe`, `cmd.exe`, `powershell.exe`, `pwsh.exe`, `conhost.exe`, `mintty.exe`, `alacritty.exe`, `wezterm-gui.exe`, and any password/secure input field).
  - Some custom canvas-rendered or GPU-drawn editors (like remote desktop viewers or games) do not expose text to the OS Accessibility / UI Automation APIs.
- **macOS: WriteApp can't read text after a rebuild or update:**
  - Open **System Settings → Privacy & Security → Accessibility**, toggle `write` off and back on (or remove and re-add `/Applications/write.app`).
  - If macOS still won't re-prompt, run `tccutil reset Accessibility io.write.app` in Terminal and relaunch `write`.
  - Use a persistent local signing certificate (`writ-dev`) to prevent rebuilds from resetting the grant.
- **Windows 11: Assistant or Settings window doesn't open:**
  - Confirm **Microsoft Edge WebView2 Runtime** is installed (pre-installed on Windows 11; otherwise install the [Evergreen Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/)).
  - If you built manually with `cargo build --release` instead of `python scripts\build.py`, verify `WebView2Loader.dll` is in the same folder as `write.exe`.
- **CLI backend (`claude` or `agy`) says "Not found" or returns an error:**
  - Open a terminal and test `claude --version` / `claude -p "hi"` or `agy --version` / `agy models` to confirm the CLI is installed and signed in.
  - If the CLI is installed in a non-standard directory not on the default GUI `PATH`, find it with `which` (macOS) or `where.exe` (Windows) and paste the full path via **Settings → Account → Set path**.
- **Checking logs for debugging:**
  - **macOS:** `~/Library/Logs/io.write.app.log` (set `WRIT_LOG=1` for verbose output)
  - **Windows 11:** `%LOCALAPPDATA%\io.write.app\write.log` (set `WRIT_LOG=1` when launching from a console for stderr output)

### Privacy & Security

- **100% offline capable:** Native OS spelling and the 93-rule grammar/style engine run completely on your device. Turn off **Generative AI** in **Settings → Customization** anytime to block all AI calls.
- **No WriteApp servers or telemetry:** WriteApp runs no backend service and collects zero analytics. When AI is enabled, text is sent only to the provider endpoint or local CLI you explicitly configure.
- **Sensitive fields protected:** Password/secure fields and terminal/console windows are never read. Email signatures and quoted replies are excluded from checks and rewrites.
- **Secure credential storage & transport:** API keys entered in Settings are stored in **macOS Keychain** or **Windows Credential Manager**, never logged. Remote API endpoints enforce **HTTPS** (plaintext `http://` is permitted only for `localhost` / `127.0.0.1` / `[::1]`).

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

## Contributing & License

`WriteApp` is built to be **free to use, grab, customize, and improve together**:

- **Use it & fork it:** Clone it, customize `macos/src/ruleset.json` or `macos/src/prompts/editor.txt`, or add new AI backends.
- **Report bugs & request features:** Open an issue on [GitHub Issues](https://github.com/lortiz5122/WriteApp/issues/new).
- **Contribute pull requests:** PRs are welcome (new AI providers like Ollama/OpenAI/direct Gemini API, additional rules/locales, Linux support, app-specific accessibility fixes, UI polish). Please run `cargo test` in `macos/` and/or `windows/` before opening a PR.

Released under the [MIT License](LICENSE).
