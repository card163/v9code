#!/bin/sh
# Builds the static Linux binary and replaces it on the server, then restarts the service.
# First-time server setup (user, database, .env, systemd unit) is in platform/README.md.
#
#   ./deploy/deploy.sh root@host        (or set V9P_DEPLOY_HOST)
set -eu
HOST="${1:-${V9P_DEPLOY_HOST:-}}"
[ -n "$HOST" ] || { echo "usage: $0 root@host (or set V9P_DEPLOY_HOST)" >&2; exit 2; }
cd "$(dirname "$0")/.."

# Homebrew's cargo has no musl standard library; the rustup toolchain does.
if command -v rustup >/dev/null 2>&1; then
  PATH="$(dirname "$(rustup which cargo)"):$PATH"
  export PATH
fi
cargo zigbuild --release --target x86_64-unknown-linux-musl
BIN=target/x86_64-unknown-linux-musl/release/v9-platform

scp -q "$BIN" "$HOST:/opt/v9-platform/v9-platform.new"
ssh "$HOST" 'set -e
  chmod 755 /opt/v9-platform/v9-platform.new
  mv /opt/v9-platform/v9-platform.new /opt/v9-platform/v9-platform
  systemctl restart v9-platform
  sleep 2
  systemctl is-active v9-platform
  curl -fsS http://127.0.0.1:8780/healthz; echo'
