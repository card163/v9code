#!/bin/sh
# Builds the guided macOS installer (V9-Code.pkg) around an already built "V9 Code.app":
#   ./assets/make-pkg.sh "target/V9 Code.app" dist/V9-Code.pkg [arm64|x86_64]
# The installer shows Introduction, License, Destination, Install and Summary pages, in English or Chinese.
# With INSTALLER_IDENTITY set (a "Developer ID Installer: ..." certificate in the keychain) the package is signed.
set -eu
cd "$(dirname "$0")/.."
APP="$1"
OUT="$2"
ARCH="${3:-$(uname -m)}"
case "$ARCH" in aarch64) ARCH=arm64 ;; esac
VERSION="${V9_VERSION:-$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# payload: only the app; pkgbuild copies it to /Applications (or ~/Applications for "install for me only")
mkdir -p "$WORK/root" "$WORK/res"
ditto --norsrc --noextattr --noqtn "$APP" "$WORK/root/V9 Code.app"
xattr -cr "$WORK/root" 2>/dev/null || true
cp -R assets/pkg/resources/. "$WORK/res/"
cp LICENSE "$WORK/res/license.txt"

pkgbuild --root "$WORK/root" --component-plist assets/pkg/component.plist \
  --identifier dev.v9code.client.pkg --version "$VERSION" --install-location /Applications \
  ${INSTALLER_IDENTITY:+--sign "$INSTALLER_IDENTITY" --timestamp} \
  "$WORK/V9-Code-component.pkg"

sed -e "s/@VERSION@/$VERSION/g" -e "s/@ARCH@/$ARCH/g" assets/pkg/distribution.xml > "$WORK/distribution.xml"
mkdir -p "$(dirname "$OUT")"
productbuild --distribution "$WORK/distribution.xml" --resources "$WORK/res" --package-path "$WORK" \
  ${INSTALLER_IDENTITY:+--sign "$INSTALLER_IDENTITY" --timestamp} \
  "$OUT"
echo "built $OUT"
