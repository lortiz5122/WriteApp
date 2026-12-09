#!/bin/zsh
# Build write.app. Usage: scripts/build.sh [--run]
set -euo pipefail

cd "$(dirname "$0")/.."
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"

cargo build --release

APP="dist/write.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/write "$APP/Contents/MacOS/write"
cp Info.plist "$APP/Contents/Info.plist"
cp AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"

# Stable self-signed identity keeps the Accessibility grant across rebuilds.
IDENTITY="${WRIT_SIGN_IDENTITY:-writ-dev}"
if security find-identity -v -p codesigning 2>/dev/null | grep -q "$IDENTITY"; then
  codesign --force --deep --sign "$IDENTITY" --identifier io.write.app "$APP"
else
  codesign --force --deep --sign - --identifier io.write.app "$APP"
fi

echo "built $APP"
if [[ "${1:-}" == "--run" ]]; then
  pkill -x write 2>/dev/null || true
  open "$APP"
fi
