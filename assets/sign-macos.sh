#!/bin/sh
# Signs and notarizes macOS builds in CI: ./assets/sign-macos.sh "V9 Code.app" [extra binaries...]
# Reads the same repository secrets as the V8 project:
#   APPLE_CERTIFICATE           base64 of the Developer ID Application .p12
#   APPLE_CERTIFICATE_PASSWORD  its password
#   APPLE_ID, APPLE_PASSWORD (an app-specific password), APPLE_TEAM_ID  for notarization
# Optional, for a signed guided installer (.pkg), which needs a "Developer ID Installer" certificate:
#   APPLE_INSTALLER_CERTIFICATE (base64 of its .p12; omit it when APPLE_CERTIFICATE holds it too),
#   APPLE_INSTALLER_CERTIFICATE_PASSWORD (omit when it is the same password)
# Set PKG_OUT=path/to/V9-Code.pkg (and PKG_ARCH) to also build, sign and notarize the installer.
set -eu
APP="$1"
shift
TMP="${RUNNER_TEMP:-/tmp}"
KC="$TMP/v9-build.keychain-db"
KCPW="$(uuidgen)"

echo "$APPLE_CERTIFICATE" | base64 --decode > "$TMP/cert.p12"
security create-keychain -p "$KCPW" "$KC"
security set-keychain-settings -lut 21600 "$KC"
security unlock-keychain -p "$KCPW" "$KC"
security import "$TMP/cert.p12" -P "$APPLE_CERTIFICATE_PASSWORD" -A -t cert -f pkcs12 -k "$KC"
security set-key-partition-list -S apple-tool:,apple: -k "$KCPW" "$KC" > /dev/null
# make the new keychain visible to codesign, next to the existing ones
security list-keychains -d user -s "$KC" $(security list-keychains -d user | sed 's/"//g')
rm -f "$TMP/cert.p12"

IDENTITY="$(security find-identity -v -p codesigning "$KC" | grep "Developer ID Application" | head -1 | sed -E 's/.*"(.+)".*/\1/')"
if [ -z "$IDENTITY" ]; then
  echo "no 'Developer ID Application' identity in APPLE_CERTIFICATE" >&2
  exit 1
fi
echo "signing as: $IDENTITY"

# hardened runtime needs this entitlement before the microphone may be used
ENT="$TMP/v9.entitlements"
cat > "$ENT" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.device.audio-input</key><true/></dict></plist>
PLIST
# the bundled Playwright runtime (Node and Chromium): every Mach-O inside is signed first, innermost first. V8 and
# Chromium need JIT and unsigned executable memory under the hardened runtime.
JIT="$TMP/jit.entitlements"
cat > "$JIT" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>com.apple.security.cs.allow-jit</key><true/>
<key>com.apple.security.cs.allow-unsigned-executable-memory</key><true/>
<key>com.apple.security.cs.disable-library-validation</key><true/>
</dict></plist>
PLIST
if [ -d "$APP/Contents/Resources/playwright" ]; then
  find "$APP/Contents/Resources/playwright" -type f | while read -r f; do
    if file "$f" | grep -q "Mach-O"; then
      codesign --force --options runtime --timestamp --entitlements "$JIT" --sign "$IDENTITY" "$f"
    fi
  done
fi
codesign --force --options runtime --timestamp --sign "$IDENTITY" "$APP/Contents/MacOS/v9-helper"
codesign --force --options runtime --timestamp --entitlements "$ENT" --sign "$IDENTITY" "$APP"
for f in "$@"; do
  codesign --force --options runtime --timestamp --sign "$IDENTITY" "$f"
done
codesign --verify --deep --strict "$APP"

# notarize: Apple scans what was signed; the app then gets its ticket stapled
notarize() {
  out="$(xcrun notarytool submit "$1" --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" --wait 2>&1)" || true
  echo "$out"
  echo "$out" | grep -q "status: Accepted" || { echo "notarization was not accepted: $1" >&2; exit 1; }
}
ditto -c -k --keepParent "$APP" "$TMP/notarize-app.zip"
notarize "$TMP/notarize-app.zip"
xcrun stapler staple "$APP"
for f in "$@"; do
  # a bare command-line tool cannot carry a ticket, but Gatekeeper finds it online once Apple has accepted it
  ditto -c -k --keepParent "$f" "$TMP/notarize-tool.zip"
  notarize "$TMP/notarize-tool.zip"
done

# the guided installer, around the app that was just signed and stapled
if [ -n "${PKG_OUT:-}" ]; then
  if [ -n "${APPLE_INSTALLER_CERTIFICATE:-}" ]; then
    echo "$APPLE_INSTALLER_CERTIFICATE" | base64 --decode > "$TMP/installer.p12"
    security import "$TMP/installer.p12" -P "${APPLE_INSTALLER_CERTIFICATE_PASSWORD:-$APPLE_CERTIFICATE_PASSWORD}" -A -t cert -f pkcs12 -k "$KC"
    security set-key-partition-list -S apple-tool:,apple: -k "$KCPW" "$KC" > /dev/null
    rm -f "$TMP/installer.p12"
  fi
  INSTALLER_IDENTITY="$(security find-identity -v "$KC" | grep "Developer ID Installer" | head -1 | sed -E 's/.*"(.+)".*/\1/')"
  if [ -n "$INSTALLER_IDENTITY" ]; then
    echo "signing the installer as: $INSTALLER_IDENTITY"
    export INSTALLER_IDENTITY
  else
    echo "no 'Developer ID Installer' identity: the installer is built unsigned (the app inside is still signed)" >&2
  fi
  "$(dirname "$0")/make-pkg.sh" "$APP" "$PKG_OUT" "${PKG_ARCH:-}"
  if [ -n "$INSTALLER_IDENTITY" ]; then
    notarize "$PKG_OUT"
    xcrun stapler staple "$PKG_OUT"
  fi
fi

security delete-keychain "$KC"
echo "signed and notarized"
