#!/bin/sh
# Builds "V9 Code.app" (macOS) with the app icon: ./assets/make-app.sh [path/to/v9-client]
# Default binary: target/release/v9-client (cargo build --release -p v9-client).
set -e
cd "$(dirname "$0")/.."
BIN="${1:-target/release/v9-client}"
VERSION="${V9_VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
APP="target/V9 Code.app"
if [ "$BIN" = "target/debug/v9-client" ]; then
    APP="target/debug/V9 Code.app"
fi
if [ "${2:-}" = "--local-run" ]; then
    APP="$(dirname "$BIN")/V9 Code.app"
else
    rm -rf "$APP"
fi
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
EXE="$APP/Contents/MacOS/V9 Code"
cp "$BIN" "$EXE.tmp.$$"
mv -f "$EXE.tmp.$$" "$EXE"
HELPER="$(dirname "$BIN")/v9-helper"
cp "$HELPER" "$APP/Contents/MacOS/v9-helper.tmp.$$"
mv -f "$APP/Contents/MacOS/v9-helper.tmp.$$" "$APP/Contents/MacOS/v9-helper"
cp assets/v9.icns "$APP/Contents/Resources/v9.icns"
# the agent's browser: Node, playwright-core and Chromium, so nothing is downloaded on first use (releases set this)
if [ "${V9_BUNDLE_PLAYWRIGHT:-}" = 1 ]; then
    ./assets/bundle-playwright.sh "$APP/Contents/Resources/playwright"
fi
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>V9 Code</string>
  <key>CFBundleDisplayName</key><string>V9 Code</string>
  <key>CFBundleIdentifier</key><string>dev.v9code.client</string>
  <key>CFBundleExecutable</key><string>V9 Code</string>
  <key>CFBundleIconFile</key><string>v9</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>V9 Code uses the microphone for voice input.</string>
</dict></plist>
PLIST
# A local build is only signed by the linker (ad hoc, no Info.plist bound, identifier "v9_client-<hash>"): macOS then
# refuses every notification ("Desktop notification failed"). Sign the whole bundle ad hoc under its own identifier.
# (A release is signed afterwards by its own workflow, which replaces this.)
if [ "$APP" = "target/debug/V9 Code.app" ] || [ "${2:-}" = "--local-run" ]; then
    codesign --force --deep --sign - --identifier dev.v9code.client "$APP"
fi
echo "built $APP"
