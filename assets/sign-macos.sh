#!/bin/sh
# Signs and notarizes macOS builds in CI: ./assets/sign-macos.sh "V9 Code.app" [extra binaries...]
# Reads the same repository secrets as the V8 project:
#   APPLE_CERTIFICATE           base64 of the Developer ID Application .p12
#   APPLE_CERTIFICATE_PASSWORD  its password
#   APPLE_ID, APPLE_PASSWORD (an app-specific password), APPLE_TEAM_ID  for notarization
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

security delete-keychain "$KC"
echo "signed and notarized"
