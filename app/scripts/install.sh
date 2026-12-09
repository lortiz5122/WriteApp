#!/bin/zsh
# Install write.app to /Applications and run it as a login agent: it starts at login and is
# restarted if it crashes, but Quit from the menu bar keeps it quit until the next login.
set -euo pipefail
cd "$(dirname "$0")/.."

./scripts/build.sh

# Stop the agent first so launchd does not restart the old copy while it is replaced.
launchctl bootout "gui/$UID/io.write.app" 2>/dev/null || true
pkill -x write 2>/dev/null || true
sleep 0.5

rm -rf "/Applications/write.app"
cp -R dist/write.app /Applications/write.app

AGENT="$HOME/Library/LaunchAgents/io.write.app.plist"
cat > "$AGENT" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>io.write.app</string>
  <key>Program</key><string>/Applications/write.app/Contents/MacOS/write</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key>
  <dict><key>SuccessfulExit</key><false/></dict>
  <key>ProcessType</key><string>Interactive</string>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
  <key>StandardErrorPath</key><string>/tmp/write.err.log</string>
  <key>EnvironmentVariables</key>
  <dict><key>WRIT_LOG</key><string>1</string></dict>
</dict>
</plist>
PLIST

launchctl bootstrap "gui/$UID" "$AGENT"
launchctl kickstart "gui/$UID/io.write.app"
echo "installed /Applications/write.app and loaded agent io.write.app"
