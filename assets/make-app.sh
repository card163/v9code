#!/bin/sh
# Builds "V9 Code.app" (macOS) with the app icon: ./assets/make-app.sh [path/to/v9-client]
# Default binary: target/release/v9-client (cargo build --release -p v9-client).
set -e
cd "$(dirname "$0")/.."
BIN="${1:-target/release/v9-client}"
VERSION="${V9_VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
APP="target/V9 Code.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/v9-client"
cp assets/v9.icns "$APP/Contents/Resources/v9.icns"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>V9 Code</string>
  <key>CFBundleDisplayName</key><string>V9 Code</string>
  <key>CFBundleIdentifier</key><string>dev.v9code.client</string>
  <key>CFBundleExecutable</key><string>v9-client</string>
  <key>CFBundleIconFile</key><string>v9</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>V9 Code uses the microphone for voice input.</string>
</dict></plist>
PLIST
echo "built $APP"
