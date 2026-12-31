#!/bin/bash
# Stages the offline Playwright runtime the client drives its browser with:
#   ./assets/bundle-playwright.sh DEST [--no-browser]
# DEST/node(.exe)                   Node.js, verified against nodejs.org's SHASUMS256.txt
# DEST/node_modules/playwright-core pinned version, no postinstall download
# DEST/browsers/chromium_headless_shell-*   Playwright's own Chromium (skipped with --no-browser: Windows reuses browser/chrome.exe)
# Run it on the platform it is for (the release runners are native). macOS: DEST is Contents/Resources/playwright.
set -euo pipefail
DEST="$1"
NO_BROWSER="${2:-}"
NODE_VERSION="${V9_NODE_VERSION:-v22.12.0}"
PLAYWRIGHT_VERSION="${V9_PLAYWRIGHT_VERSION:-1.66.1}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)  NODE_NAME="node-$NODE_VERSION-darwin-arm64"; EXT=tar.gz ;;
  Darwin-x86_64) NODE_NAME="node-$NODE_VERSION-darwin-x64"; EXT=tar.gz ;;
  Linux-x86_64)  NODE_NAME="node-$NODE_VERSION-linux-x64"; EXT=tar.xz ;;
  MINGW*|MSYS*|CYGWIN*) NODE_NAME="node-$NODE_VERSION-win-x64"; EXT=zip ;;
  *) echo "unsupported platform $(uname -s)-$(uname -m)" >&2; exit 1 ;;
esac

BASE="https://nodejs.org/dist/$NODE_VERSION"
curl -fsSL "$BASE/$NODE_NAME.$EXT" -o "$WORK/node.$EXT"
curl -fsSL "$BASE/SHASUMS256.txt" -o "$WORK/SHASUMS256.txt"
WANT="$(grep " $NODE_NAME.$EXT\$" "$WORK/SHASUMS256.txt" | cut -d' ' -f1)"
GOT="$( (sha256sum "$WORK/node.$EXT" 2>/dev/null || shasum -a 256 "$WORK/node.$EXT") | cut -d' ' -f1)"
[ -n "$WANT" ] && [ "$WANT" = "$GOT" ] || { echo "Node.js archive SHA-256 mismatch" >&2; exit 1; }

rm -rf "$DEST"
mkdir -p "$DEST"
case "$EXT" in
  zip) 7z x -y "$WORK/node.zip" -o"$WORK" > /dev/null; cp "$WORK/$NODE_NAME/node.exe" "$DEST/node.exe" ;;
  *)   tar -xf "$WORK/node.$EXT" -C "$WORK"; cp "$WORK/$NODE_NAME/bin/node" "$DEST/node"; chmod 755 "$DEST/node" ;;
esac
cp "$WORK/$NODE_NAME/LICENSE" "$DEST/NODE-LICENSE.txt"

# playwright-core only: no browser download at install time; npm comes from the runner's own Node
(cd "$DEST" && echo '{"name":"v9-playwright","private":true}' > package.json \
  && PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm install --no-audit --no-fund --omit=dev "playwright-core@$PLAYWRIGHT_VERSION" \
  && rm -f package-lock.json)

if [ "$NO_BROWSER" != "--no-browser" ]; then
  PLAYWRIGHT_BROWSERS_PATH="$DEST/browsers" "$DEST/node" "$DEST/node_modules/playwright-core/cli.js" install chromium-headless-shell
  ls "$DEST/browsers" | grep -q '^chromium_headless_shell-' || { echo "Chromium was not staged" >&2; exit 1; }
  # ffmpeg is only for recording video
  rm -rf "$DEST/browsers/.links" "$DEST"/browsers/ffmpeg-*
fi
echo "staged Playwright $PLAYWRIGHT_VERSION with Node $NODE_VERSION in $DEST"
