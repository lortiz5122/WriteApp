# write for macOS

Native Rust macOS implementation of `write` — a system-wide writing assistant built with AppKit,
the macOS Accessibility API (`AXUIElement`), WebKit text markers, and `NSSpellChecker`.

All macOS files live under `macos/` (including the shared `src/ruleset.json` and
`src/prompts/editor.txt`), while the Windows 11 implementation lives under `windows/`.

## Build & Install

```sh
cd macos

# Run offline unit tests
cargo test

# Build /Applications/write.app and install the LaunchAgent (starts at login)
./scripts/install.sh

# Rebuild and run without reinstalling the LaunchAgent
./scripts/build.sh --run
```

## Permissions & Logs

- Grant **Accessibility** permission to `write` in **System Settings → Privacy & Security → Accessibility**.
- To preserve the Accessibility grant across rebuilds, create a local code-signing certificate
  (default name `writ-dev`, or pass `WRIT_SIGN_IDENTITY="Your Cert"`).
- Reset Accessibility prompt if needed: `tccutil reset Accessibility io.write.app`
- Settings: `~/Library/Application Support/io.write.app/settings.json`
- Logs: `~/Library/Logs/io.write.app.log` (set `WRIT_LOG=1` for verbose output)
