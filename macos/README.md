# WriteApp (`write`) for macOS

Native Rust macOS implementation of **WriteApp** (`write`) — a system-wide writing assistant built with AppKit, the macOS Accessibility API (`AXUIElement`), WebKit text markers, and `NSSpellChecker`.

All macOS source files live under `macos/` (including the shared 93-rule `src/ruleset.json` and `src/prompts/editor.txt` used by both macOS and Windows 11). For the complete day-to-day usage walkthrough covering underlines, Fix all, Humanizer voices, Tone detector, Ask AI, and Settings, see the [main README](../README.md).

---

## 1. Prerequisites

1. **macOS 13 (Ventura) or newer.**
2. **Xcode Command Line Tools:**
   ```sh
   xcode-select --install
   ```
3. **Rust toolchain (1.85+ / edition 2024)** via [rustup.rs](https://rustup.rs/):
   ```sh
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

---

## 2. Build & Install

```sh
git clone https://github.com/lortiz5122/WriteApp.git
cd WriteApp/macos

# 1. Run offline unit tests
cargo test

# 2. Build /Applications/write.app, install the login LaunchAgent, and launch write
./scripts/install.sh
```

What `./scripts/install.sh` does:
- Builds the release app bundle at `macos/dist/write.app` and copies it to `/Applications/write.app`.
- Installs `~/Library/LaunchAgents/io.write.app.plist` so `write` starts automatically when you sign in (and restarts if it crashes, while **Quit** from the menu bar keeps it closed until next login).
- Launches `write` immediately.

> **Quick test build without installing the LaunchAgent:**
> ```sh
> ./scripts/build.sh --run
> ```

---

## 3. First-Launch Setup (Accessibility Permission)

1. Open **System Settings → Privacy & Security → Accessibility**.
2. Enable **`write`** (if it is not listed yet, click **`+`** and add `/Applications/write.app`).
3. Verify the circular **`w`** icon appears in the top-right **macOS menu bar**.
4. Open any writing app (Notes, TextEdit, Mail, Safari, Chrome, Word, Slack, Teams) and type a sentence with a typo—within ~0.5 seconds you should see a colored underline and the floating pill.

> **Keeping Accessibility permission across rebuilds:** `build.sh` signs the app with the local certificate `writ-dev` if present (override with `WRIT_SIGN_IDENTITY="Your Cert"`), falling back to ad-hoc signing otherwise. Creating a self-signed Code Signing certificate named `writ-dev` in **Keychain Access** prevents macOS from invalidating your Accessibility permission each time you rebuild.

---

## 4. Configuring AI Backends

Offline checking (`NSSpellChecker` + built-in grammar/style rules + 93-rule `ruleset.json`) works immediately with no API key. To enable AI proofreading, Fix all coherence checks, Humanizer voices, Tone detector, and Ask AI, click the **`w`** menu bar icon → **Settings... → Account**:

- **API keys:**
  - **Experiential (API key):** Pick **Experiential (API key)**, choose your model and **Reasoning effort**, click **Enter key**, and paste your key. Stored securely in **macOS Keychain** (`io.write.app.experiential`), never written to `settings.json` or logged. Also reads `WRITE_EXPLABS_API_KEY` or `EXPLABS_API_KEY`.
  - **Anthropic (API key):** Pick **Anthropic (API key)**, then set `ANTHROPIC_API_KEY` in your environment or click **Open settings file** to add `"api_key"` (and optional `"base_url"`) in `~/Library/Application Support/io.write.app/settings.json` (saved with `0600` permissions).
- **Local CLI subscriptions (`claude` or `agy`):**
  1. Install and sign in to **`claude`** (Claude Code) or **`agy`** (Antigravity / Gemini) in Terminal first, and confirm it responds (`claude --version` / `claude -p "OK"` or `agy --version` / `agy models`).
  2. In **Settings → Account**, choose **Claude CLI (subscription)** or **`agy` CLI (subscription)** and pick your model.
  3. If status shows **Not found**, click **Set path** and paste the output of `which claude` or `which agy`.
- **Offline-only mode:** Toggle **Use the AI model for rewrites, tones and proofreading** off under **Settings → Customization → Generative AI**.

---

## 5. Shortcuts, Menu Bar & CLI

| Action | Shortcut / Menu |
| --- | --- |
| Open docked Assistant | `Control+G` (or menu bar → **Open write**) |
| Rewrite highlighted selection | `Control+Shift+.` (or click the floating selection button) |
| Close floating card | `Escape` |
| Pause or disable in current app | Menu bar **`w`** → **Turn off write in \<App\>** (permanent or **for 1 hour**) |
| Settings (Customization / Account / Block List) | Menu bar **`w`** → **Settings...** |
| Command-line mode | `/Applications/write.app/Contents/MacOS/write --fixall path/to/draft.txt` or `--voice 0` |

*(On macOS, `Control+G` yields automatically if another app already holds that shortcut.)*

---

## 6. Troubleshooting, Logs & Uninstall

- **Accessibility stops working after rebuilding:** Toggle `write` off and on in **System Settings → Privacy & Security → Accessibility**, or reset the grant in Terminal and relaunch:
  ```sh
  tccutil reset Accessibility io.write.app
  ```
- **Terminals & password fields:** `Terminal`, `iTerm2`, and secure password fields are intentionally skipped.
- **Settings file:** `~/Library/Application Support/io.write.app/settings.json`
- **Logs:** `~/Library/Logs/io.write.app.log` (set `WRIT_LOG=1` for verbose debug output)
- **Uninstall:**
  ```sh
  launchctl bootout "gui/$UID/io.write.app" 2>/dev/null || true
  rm -f "$HOME/Library/LaunchAgents/io.write.app.plist"
  rm -rf /Applications/write.app
  ```
  *(Optional: remove `~/Library/Application Support/io.write.app` to delete saved preferences.)*
