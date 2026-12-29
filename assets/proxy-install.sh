#!/usr/bin/env bash
# V9 proxy installer. It ships as install.sh inside the v9-proxy-… archive, next to the v9-proxy binary.
#
#   ./install.sh                  install v9-proxy and the Claude and ChatGPT (Codex) ACP adapters,
#                                 make a random token and start the proxy as a service
#   ./install.sh --no-claude      skip the Claude adapter
#   ./install.sh --no-codex       skip the ChatGPT / Codex adapter
#   ./install.sh --no-service     do not set up a service; only print the command to run
#   ./install.sh --port 9765      listen port (default: a random free port 20000-59999; an existing
#                                 setting is kept on a re-run)
#   ./install.sh --no-firewall    do not touch the local firewall (by default, as root, the port is
#                                 opened in ufw, firewalld or iptables if one is active)
#   ./install.sh --token <TOKEN>  use this token instead of a random one (16+ characters)
#   ./install.sh --new-token      make a new random token even if one exists
#   ./install.sh --upgrade        also upgrade adapters that are already installed
#   ./install.sh --uninstall      stop and remove the service (config, binary and adapters stay)
#   ./install.sh --uninstall --purge   ... and delete the binary, the token and the agents file
#
# Advanced: --name NAME (service, binary and config name; default v9-proxy), --prefix DIR (npm prefix
#   and bin directory), --user NAME (the account the service runs as, root installs only; default v9).
#
# As root on Linux: a system service (systemd), run as the user "v9" (made if missing), binaries in
#   /usr/local/bin, config in /etc/NAME.env and /etc/NAME.agents.
# As a normal user: a systemd user service on Linux or a launchd agent on macOS, binaries in
#   ~/.local/bin, config in ~/.config/NAME/.
# Settings already in the env file (allow list, max connections, ...) are kept.
set -euo pipefail

CLAUDE_PKG="@agentclientprotocol/claude-agent-acp"
CODEX_PKG="@agentclientprotocol/codex-acp"

say() { printf '\033[1m==> %s\033[0m\n' "$*"; }
warn() { printf '\033[33mwarning:\033[0m %s\n' "$*" >&2; }
die() { printf '\033[31merror:\033[0m %s\n' "$*" >&2; exit 1; }

want_claude=1; want_codex=1; want_service=1; want_fw=1; new_token=0; uninstall=0; purge=0; upgrade=0
port=""; token=""; name="v9-proxy"; prefix=""; svc_user="v9"
while [ $# -gt 0 ]; do
  case "$1" in
    --no-claude) want_claude=0 ;;
    --no-codex|--no-chatgpt) want_codex=0 ;;
    --no-service) want_service=0 ;;
    --no-firewall) want_fw=0 ;;
    --new-token) new_token=1 ;;
    --uninstall) uninstall=1 ;;
    --purge) purge=1 ;;
    --upgrade) upgrade=1 ;;
    --port) shift; [ $# -gt 0 ] || die "--port needs a number"; port="$1" ;;
    --token) shift; [ $# -gt 0 ] || die "--token needs a value"; token="$1" ;;
    --name) shift; [ $# -gt 0 ] || die "--name needs a value"; name="$1" ;;
    --prefix) shift; [ $# -gt 0 ] || die "--prefix needs a directory"; prefix="$1" ;;
    --user) shift; [ $# -gt 0 ] || die "--user needs a name"; svc_user="$1" ;;
    -h|--help) sed -n '2,/^set -e/p' "$0" | sed '$d' | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
  shift
done
[ -z "$port" ] || case "$port" in *[!0-9]*) die "bad port: $port" ;; esac
case "$name" in ''|*[!A-Za-z0-9._-]*) die "bad --name: $name" ;; esac
[ -z "$token" ] || [ "${#token}" -ge 16 ] || die "the token must be at least 16 characters"

here="$(cd "$(dirname "$0")" && pwd)"
os="$(uname -s)"
case "$os" in Linux|Darwin) ;; *) die "unsupported system: $os (Linux and macOS only)" ;; esac

# system mode: root on Linux. Everything else is per-user.
if [ "$(id -u)" -eq 0 ] && [ "$os" = Linux ]; then mode=system; else mode=user; fi
[ "$(id -u)" -ne 0 ] || [ "$os" != Darwin ] || die "on macOS run this as your normal user, not root (it installs a launchd agent)"

if [ "$mode" = system ]; then
  prefix="${prefix:-/usr/local}"
  env_file="/etc/$name.env"
  agents_file="/etc/$name.agents"
  unit_file="/etc/systemd/system/$name.service"
  conf_dir="/etc"
else
  prefix="${prefix:-$HOME/.local}"
  conf_dir="${XDG_CONFIG_HOME:-$HOME/.config}/$name"
  env_file="$conf_dir/env"
  agents_file="$conf_dir/agents"
  unit_file="$HOME/.config/systemd/user/$name.service"
fi
bin_dir="$prefix/bin"
label="com.v9.$name"
plist="$HOME/Library/LaunchAgents/$label.plist"

# ---- ports and the firewall
port_busy() { # 0 when something listens on this TCP port
  if command -v ss >/dev/null; then ss -ltn 2>/dev/null | awk '{print $4}' | grep -q ":$1$"
  elif command -v lsof >/dev/null; then lsof -iTCP:"$1" -sTCP:LISTEN >/dev/null 2>&1
  else return 1; fi
}
random_port() {
  local p
  while :; do
    p=$(( (RANDOM * 32768 + RANDOM) % 40000 + 20000 ))
    port_busy "$p" || { echo "$p"; return; }
  done
}
# fw_open / fw_close PORT: act on the first active local firewall; print what was done.
# Returns 0 when a firewall handled it, 1 when none is active (nothing to do), 2 on failure.
fw_apply() { # open|close port
  local act="$1" p="$2"
  [ "$mode" = system ] || return 1
  if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -q "^Status: active"; then
    if [ "$act" = open ]; then ufw allow "$p/tcp" >/dev/null && echo "ufw: allowed $p/tcp" || return 2
    else ufw delete allow "$p/tcp" >/dev/null 2>&1 && echo "ufw: removed the rule for $p/tcp" || true; fi
    return 0
  fi
  if command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
    if [ "$act" = open ]; then
      firewall-cmd --permanent --add-port="$p/tcp" >/dev/null && firewall-cmd --reload >/dev/null && echo "firewalld: opened $p/tcp" || return 2
    else
      firewall-cmd --permanent --remove-port="$p/tcp" >/dev/null 2>&1 && firewall-cmd --reload >/dev/null 2>&1 && echo "firewalld: closed $p/tcp" || true
    fi
    return 0
  fi
  # plain iptables: only when the INPUT chain filters (policy DROP/REJECT or any rule)
  if command -v iptables >/dev/null && iptables -S INPUT >/dev/null 2>&1 \
     && { iptables -S INPUT | grep -qE '^-P INPUT (DROP|REJECT)' || [ "$(iptables -S INPUT | grep -c '^-A')" -gt 0 ]; }; then
    if [ "$act" = open ]; then
      iptables -C INPUT -p tcp --dport "$p" -j ACCEPT 2>/dev/null || iptables -I INPUT 1 -p tcp --dport "$p" -j ACCEPT || return 2
      echo "iptables: allowed $p/tcp"
    else
      while iptables -D INPUT -p tcp --dport "$p" -j ACCEPT 2>/dev/null; do :; done
      echo "iptables: removed the rule for $p/tcp"
    fi
    if command -v netfilter-persistent >/dev/null; then netfilter-persistent save >/dev/null 2>&1 || true
    elif [ -d /etc/iptables ]; then iptables-save > /etc/iptables/rules.v4 2>/dev/null || true
    elif [ -f /etc/sysconfig/iptables ]; then iptables-save > /etc/sysconfig/iptables 2>/dev/null || true
    else echo "iptables: the rule is not saved across reboots (no netfilter-persistent found)"; fi
    return 0
  fi
  return 1
}

# ---- uninstall
if [ "$uninstall" -eq 1 ]; then
  if [ "$os" = Darwin ]; then
    launchctl bootout "gui/$(id -u)" "$plist" 2>/dev/null || true
    rm -f "$plist"
  elif [ "$mode" = system ]; then
    systemctl disable --now "$name.service" 2>/dev/null || true
    rm -f "$unit_file"
    systemctl daemon-reload 2>/dev/null || true
  else
    systemctl --user disable --now "$name.service" 2>/dev/null || true
    rm -f "$unit_file"
    systemctl --user daemon-reload 2>/dev/null || true
  fi
  say "Service $name removed"
  old_listen="$(sed -n 's/^V9_LISTEN=//p' "$env_file" 2>/dev/null | head -1)"
  if [ -n "$old_listen" ] && [ "$want_fw" -eq 1 ]; then fw_apply close "${old_listen##*:}" || true; fi
  if [ "$purge" -eq 1 ]; then
    rm -f "$bin_dir/$name" "$env_file" "$agents_file"
    [ "$mode" = system ] || rmdir "$conf_dir" 2>/dev/null || true
    say "Deleted $bin_dir/$name, $env_file and $agents_file"
  else
    echo "  $bin_dir/$name and $env_file are left in place (--purge removes them). The adapters stay installed."
  fi
  exit 0
fi

# ---- the binary
[ -f "$here/v9-proxy" ] || die "v9-proxy not found next to install.sh (extract the whole archive first)"
mkdir -p "$bin_dir"
say "Installing v9-proxy to $bin_dir/$name"
install -m 755 "$here/v9-proxy" "$bin_dir/$name.new" && mv -f "$bin_dir/$name.new" "$bin_dir/$name"
[ "$os" != Darwin ] || xattr -d com.apple.quarantine "$bin_dir/$name" 2>/dev/null || true

# ---- the ACP adapters (npm)
agents=()
install_adapter() { # package, command
  local pkg="$1" cmd="$2" log
  if [ "$upgrade" -eq 0 ] && [ -x "$bin_dir/$cmd" ]; then
    say "$cmd is already installed (--upgrade to update it)"
  else
    say "Installing $pkg"
    log="$(mktemp)"
    npm install -g --prefix "$prefix" "$pkg" >"$log" 2>&1 || { cat "$log" >&2; rm -f "$log"; die "could not install $pkg"; }
    rm -f "$log"
  fi
  [ -x "$bin_dir/$cmd" ] || die "$cmd is missing after the install"
}
if [ "$want_claude" -eq 1 ] || [ "$want_codex" -eq 1 ]; then
  command -v npm >/dev/null || die "npm (Node.js 18+) is needed for the Claude and ChatGPT adapters. Install Node.js from https://nodejs.org, or use --no-claude --no-codex"
  node_major="$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)"
  [ "$node_major" -ge 18 ] || die "Node.js 18 or newer is needed (found $(node -v 2>/dev/null || echo none))"
  export PATH="$bin_dir:$PATH"
fi
if [ "$want_claude" -eq 1 ]; then install_adapter "$CLAUDE_PKG" claude-agent-acp; agents+=("Claude=claude-agent-acp"); fi
if [ "$want_codex" -eq 1 ]; then install_adapter "$CODEX_PKG" codex-acp; agents+=("Codex=codex-acp"); fi

# ---- the service account (system mode)
run_home="$HOME"
if [ "$mode" = system ]; then
  if ! id "$svc_user" >/dev/null 2>&1; then
    say "Creating the user $svc_user"
    useradd --system --create-home --home-dir "/home/$svc_user" --shell /usr/sbin/nologin "$svc_user"
  fi
  run_home="$(getent passwd "$svc_user" | cut -d: -f6)"
  mkdir -p "$run_home/work"
  chown "$svc_user":"$(id -gn "$svc_user")" "$run_home" "$run_home/work"
else
  mkdir -p "$conf_dir"; chmod 700 "$conf_dir"
fi

# ---- the agents file
if [ "${#agents[@]}" -gt 0 ]; then
  { echo "# one NAME=COMMAND per line; written by install.sh"; printf '%s\n' "${agents[@]}"; } > "$agents_file"
  chmod 644 "$agents_file"
else
  warn "no adapter chosen: the proxy starts with its default agent (claude-agent-acp), which must be on PATH"
fi

# ---- the env file: set our keys, keep every other line
umask 077
touch "$env_file"; chmod 600 "$env_file"
get_kv() { sed -n "s/^$1=//p" "$env_file" | head -1; }
set_kv() { # key value
  local tmp; tmp="$(mktemp)"
  { grep -v "^$1=" "$env_file" || true; echo "$1=$2"; } > "$tmp"
  cat "$tmp" > "$env_file"; rm -f "$tmp"
}
if [ -z "$token" ]; then
  old_token="$(get_kv V9_TOKEN)"
  if [ -n "$old_token" ] && [ "$new_token" -eq 0 ]; then
    token="$old_token"
    say "Keeping the existing token (--new-token replaces it)"
  else
    token="$( (LC_ALL=C tr -dc 'A-Za-z0-9' < /dev/urandom | head -c 40) 2>/dev/null || true )"
    [ "${#token}" -ge 32 ] || token="$(openssl rand -hex 24)"
    say "Generated a random token"
  fi
fi
set_kv V9_TOKEN "$token"
if [ -n "$port" ]; then set_kv V9_LISTEN "0.0.0.0:$port"
elif [ -z "$(get_kv V9_LISTEN)" ]; then
  port="$(random_port)"; set_kv V9_LISTEN "0.0.0.0:$port"; say "Picked the random port $port"
fi
listen="$(get_kv V9_LISTEN)"; port="${listen##*:}"
[ ! -f "$agents_file" ] || set_kv V9_AGENTS_FILE "$agents_file"
[ -n "$(get_kv V9_CWD)" ] || set_kv V9_CWD "$run_home/work"
[ -n "$(get_kv PATH)" ] || set_kv PATH "$bin_dir:/usr/local/bin:/usr/bin:/bin:/opt/homebrew/bin"

# ---- the service
started=0
if [ "$want_service" -eq 1 ]; then
  if [ "$os" = Darwin ]; then
    mkdir -p "$(dirname "$plist")" "$conf_dir"
    envxml=""
    while IFS='=' read -r k v; do
      [ -n "$k" ] || continue
      v="$(printf '%s' "$v" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g')"
      envxml="$envxml<key>$k</key><string>$v</string>"
    done < "$env_file"
    cat > "$plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>$label</string>
<key>ProgramArguments</key><array><string>$bin_dir/$name</string></array>
<key>EnvironmentVariables</key><dict>$envxml</dict>
<key>RunAtLoad</key><true/><key>KeepAlive</key><true/>
<key>StandardOutPath</key><string>$conf_dir/$name.log</string>
<key>StandardErrorPath</key><string>$conf_dir/$name.log</string>
</dict></plist>
EOF
    chmod 600 "$plist"
    launchctl bootout "gui/$(id -u)" "$plist" 2>/dev/null || true
    if launchctl bootstrap "gui/$(id -u)" "$plist"; then
      started=1
      sleep 2
      launchctl print "gui/$(id -u)/$label" 2>/dev/null | grep -q "state = running" || warn "the launchd job is not running; see $conf_dir/$name.log"
    else
      warn "launchctl could not load $plist"
    fi
  elif [ "$mode" = system ]; then
    command -v systemctl >/dev/null || die "systemctl not found; re-run with --no-service"
    cat > "$unit_file" <<EOF
[Unit]
Description=V9 proxy (ACP agents over WebSocket)
After=network-online.target
Wants=network-online.target

[Service]
User=$svc_user
Group=$(id -gn "$svc_user")
WorkingDirectory=$run_home/work
EnvironmentFile=$env_file
ExecStart=$bin_dir/$name
Restart=on-failure
RestartSec=3
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths=$run_home
PrivateTmp=yes

[Install]
WantedBy=multi-user.target
EOF
    systemctl daemon-reload
    systemctl enable "$name.service" >/dev/null 2>&1 || true
    if systemctl restart "$name.service"; then
      started=1
      sleep 2
      systemctl is-active --quiet "$name.service" || warn "the service is not running; see: journalctl -u $name -n 50"
    else
      warn "systemd could not start $name; see: journalctl -u $name -n 50"
    fi
  else
    if command -v systemctl >/dev/null && systemctl --user show-environment >/dev/null 2>&1; then
      mkdir -p "$(dirname "$unit_file")"
      cat > "$unit_file" <<EOF
[Unit]
Description=V9 proxy (ACP agents over WebSocket)
After=network-online.target

[Service]
EnvironmentFile=$env_file
ExecStart=$bin_dir/$name
Restart=on-failure
RestartSec=3

[Install]
WantedBy=default.target
EOF
      systemctl --user daemon-reload
      systemctl --user enable "$name.service" >/dev/null 2>&1 || true
      if systemctl --user restart "$name.service"; then
        started=1
        sleep 2
        systemctl --user is-active --quiet "$name.service" || warn "the service is not running; see: journalctl --user -u $name -n 50"
      else
        warn "systemd could not start $name"
      fi
      loginctl enable-linger "$USER" 2>/dev/null || warn "to keep it running after you log out: sudo loginctl enable-linger $USER"
    else
      warn "no systemd user session here; start it by hand (command below)"
    fi
  fi
fi

# ---- the firewall (this machine) ; the cloud security group is the user's to open
fw_note=""
if [ "$want_fw" -eq 1 ]; then
  if [ "$mode" = system ]; then
    if out="$(fw_apply open "$port")"; then say "Firewall: $out"
    else
      rc=$?
      if [ "$rc" -eq 1 ]; then say "No active local firewall found (ufw, firewalld, iptables): nothing to open on this machine"
      else warn "the firewall rule for port $port could not be added; add it yourself"; fw_note=1; fi
    fi
  else
    fw_note=1
  fi
fi

# ---- summary
ip="$( (hostname -I 2>/dev/null | awk '{print $1}') || true )"
[ -n "$ip" ] || ip="$( (ipconfig getifaddr en0 2>/dev/null) || true )"
[ -n "$ip" ] || ip="<this-machine-ip>"
echo
say "Done"
echo "  Address : ws://$ip:$port/"
echo "  Token   : $token"
echo "  Agents  : ${agents[*]:-claude-agent-acp}"
echo "  Config  : $env_file (mode 600)"
echo
echo "Add the address and token in the V9 client's Settings."
echo
printf '\033[1m!! Open TCP port %s in your security policy.\033[0m\n' "$port"
echo "   If this is a cloud server (Alibaba Cloud, AWS, Tencent Cloud, ...), add an inbound rule for TCP $port in the"
echo "   instance's security group; the script cannot do that. Restrict the source to your own IPs if you can."
[ -z "$fw_note" ] || echo "   Also open it in this machine's firewall, e.g.: ufw allow $port/tcp   or   firewall-cmd --permanent --add-port=$port/tcp && firewall-cmd --reload"
[ "$os" != Darwin ] || echo "   macOS may ask to allow incoming connections for $name the first time a client connects."
echo
if [ "$mode" = system ]; then
  echo "Sign the agents in as the user $svc_user: su -s /bin/bash $svc_user -c 'claude'  and  codex login  (or set ANTHROPIC_API_KEY / OPENAI_API_KEY in $env_file)."
else
  echo "Sign the agents in on this machine first: run 'claude' (or set ANTHROPIC_API_KEY) and 'codex login' (or set OPENAI_API_KEY)."
fi
if [ "$started" -eq 0 ]; then
  echo
  echo "Run by hand:"
  echo "  set -a; . $env_file; set +a; $bin_dir/$name"
fi
