#!/bin/sh
# AgentMesh installer for Linux, macOS and Raspberry Pi (on Windows: install.cmd).
#   ./install.sh          guided: system, prerequisites, AI CLIs, PATH, optional node service
#   ./install.sh <cli|all> unattended: build and set up that CLI (all: the installed ones)
set -eu
cd "$(dirname "$0")"

CLIS="claude copilot opencode gemini qwen codex cursor kiro droid"

ask() { # ask <question> <default>: answer in REPLY
  printf '%s [%s] ' "$1" "$2"
  read -r REPLY || REPLY=""
  [ -n "$REPLY" ] || REPLY="$2"
}
confirm() { # confirm <question> [y|n]
  ask "$1 (y/n)" "${2:-y}"
  case "$REPLY" in y | Y | yes) return 0 ;; *) return 1 ;; esac
}
have() { command -v "$1" >/dev/null 2>&1; }
die() { echo "$*" >&2; exit 1; }

npm_package() {
  case "$1" in
    claude) echo @anthropic-ai/claude-code ;;
    copilot) echo @github/copilot ;;
    opencode) echo opencode-ai ;;
    gemini) echo @google/gemini-cli ;;
    qwen) echo @qwen-code/qwen-code ;;
    codex) echo @openai/codex ;;
    *) echo "" ;;
  esac
}
# Program on PATH; Cursor, Kiro and Droid by their config folder.
installed() {
  case "$1" in
    cursor) [ -d "$HOME/.cursor" ] ;;
    kiro) [ -d "$HOME/.kiro" ] ;;
    droid) [ -d "$HOME/.factory" ] ;;
    *) have "$1" ;;
  esac
}
git_ok() {
  have git || return 1
  v=$(git version | awk '{print $3}')
  major=$(echo "$v" | cut -d. -f1)
  minor=$(echo "$v" | cut -d. -f2)
  [ "${major:-0}" -gt 2 ] || { [ "${major:-0}" -eq 2 ] && [ "${minor:-0}" -ge 38 ]; }
}

interactive=true
target="all"
if [ $# -gt 1 ]; then
  echo "Usage: $0 [cli|all]" >&2
  exit 2
elif [ $# -eq 1 ]; then
  interactive=false
  target="$1"
fi

# --- 1. System -------------------------------------------------------------
case "$(uname -s)" in
  Darwin) detected=2 ;;
  Linux)
    if grep -Eqs '^(ID|ID_LIKE)=.*(debian|ubuntu|raspbian)' /etc/os-release; then
      detected=3
    elif grep -Eqs '^(ID|ID_LIKE)=.*(fedora|rhel|centos)' /etc/os-release; then
      detected=4
    elif grep -Eqs '^(ID|ID_LIKE)=.*arch' /etc/os-release; then
      detected=5
    else
      detected=6
    fi
    ;;
  *) die "Unsupported system $(uname -s): on Windows run install.cmd." ;;
esac
os=$detected
if $interactive; then
  echo "AgentMesh installer"
  echo ""
  echo "System:"
  echo "  1) Windows"
  echo "  2) macOS"
  echo "  3) Linux: Debian, Ubuntu, Raspberry Pi OS"
  echo "  4) Linux: Fedora, RHEL"
  echo "  5) Linux: Arch"
  echo "  6) Linux: other (install git, a C compiler and curl yourself)"
  ask "Choose" "$detected"
  os=$REPLY
  case "$os" in
    1) die "On Windows, open the AgentMesh folder and double-click install.cmd." ;;
    2 | 3 | 4 | 5 | 6) ;;
    *) die "Unknown choice: $os" ;;
  esac
  if [ "$os" = 2 ] && [ "$detected" != 2 ]; then
    die "This machine is not a Mac: choose 3-6."
  elif [ "$os" != 2 ] && [ "$detected" = 2 ]; then
    die "This machine is a Mac: choose 2."
  fi
fi

# --- 2. Prerequisites: git >= 2.38, a C compiler, Rust ----------------------
if ! git_ok || ! have cc || ! have curl; then
  case "$os" in
    2) pkg_cmd="xcode-select --install" ;;
    3) pkg_cmd="sudo apt-get update && sudo apt-get install -y git build-essential curl" ;;
    4) pkg_cmd="sudo dnf install -y git gcc curl" ;;
    5) pkg_cmd="sudo pacman -S --needed --noconfirm git base-devel curl" ;;
    *) pkg_cmd="" ;;
  esac
  [ -n "$pkg_cmd" ] && $interactive || die "Install git >= 2.38, a C compiler (cc) and curl, then run this again."
  confirm "Install git, a C compiler and curl with: $pkg_cmd ?" || die "Install them, then run this again."
  sh -c "$pkg_cmd"
  [ "$os" = 2 ] && die "Finish the Xcode command line tools dialog, then run ./install.sh again."
fi
if ! git_ok; then
  msg="git >= 2.38 is required (found $(git version 2>/dev/null || echo none))."
  grep -qs '^ID=ubuntu' /etc/os-release && msg="$msg On Ubuntu: sudo add-apt-repository ppa:git-core/ppa && sudo apt-get install git"
  [ "$os" = 2 ] && msg="$msg On macOS: brew install git"
  die "$msg"
fi
if ! have cargo && [ -f "$HOME/.cargo/env" ]; then
  . "$HOME/.cargo/env"
fi
if ! have cargo; then
  $interactive && confirm "Install Rust with rustup (https://rustup.rs)?" || die "Install Rust from https://rustup.rs, then run this again."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  . "$HOME/.cargo/env"
fi

# --- 3. AI CLIs ------------------------------------------------------------
if $interactive; then
  echo ""
  echo "AI CLIs to connect (* = installed):"
  i=0
  for c in $CLIS; do
    i=$((i + 1))
    mark=" "
    installed "$c" && mark="*"
    echo "  $i) $c $mark"
  done
  ask "Numbers separated by spaces, or a for all installed" "a"
  chosen=""
  if [ "$REPLY" = a ]; then
    for c in $CLIS; do installed "$c" && chosen="$chosen $c"; done
  else
    for n in $REPLY; do
      c=$(echo $CLIS | cut -d' ' -f"$n" 2>/dev/null) || c=""
      [ -n "$c" ] || die "Unknown choice: $n"
      chosen="$chosen $c"
    done
  fi
  selected=""
  for c in $chosen; do
    if ! installed "$c"; then
      pkg=$(npm_package "$c")
      if [ -z "$pkg" ]; then
        echo "$c: install it from its website, open it once, then run this again. Skipped."
        continue
      elif ! have npm; then
        echo "$c: needs Node.js 20+ (https://nodejs.org or your package manager), then: npm install -g $pkg. Skipped."
        continue
      elif ! confirm "$c is not installed. Install it with: npm install -g $pkg ?"; then
        continue
      fi
      npm install -g "$pkg" || sudo npm install -g "$pkg" || { echo "$c: npm install failed. Skipped."; continue; }
      hash -r 2>/dev/null || true
    fi
    selected="$selected $c"
  done
  [ -n "$selected" ] || echo "No AI CLI selected: AgentMesh is installed without plugins."
fi

# --- 4. Build and set up -----------------------------------------------------
echo ""
echo "Building agentmesh (release)..."
cargo build --release
exe="${CARGO_TARGET_DIR:-target}/release/agentmesh"
failed=""
if $interactive; then
  for c in ${selected:-none}; do
    $exe setup "$c" || failed="$failed $c"
  done
else
  $exe setup "$target" || failed=" $target"
fi

if [ "$os" = 2 ]; then
  bin="$HOME/Library/Application Support/AgentMesh/bin"
else
  bin="${XDG_DATA_HOME:-$HOME/.local/share}/agentmesh/bin"
fi
case ":$PATH:" in
  *":$bin:"*) ;;
  *)
    case "${SHELL:-}" in
      */zsh) profile="$HOME/.zshrc" ;;
      */bash) [ "$os" = 2 ] && profile="$HOME/.bash_profile" || profile="$HOME/.bashrc" ;;
      *) profile="$HOME/.profile" ;;
    esac
    line="export PATH=\"$bin:\$PATH\""
    if $interactive && confirm "Add $bin to PATH in $profile?"; then
      grep -qsF "$line" "$profile" || printf '\n# AgentMesh\n%s\n' "$line" >>"$profile"
      echo "Added: open a new terminal to use agentmesh."
    else
      echo "PATH: add this line to $profile: $line"
    fi
    ;;
esac
agentmesh="$bin/agentmesh"

# --- 5. Optional: this device runs helpers for a hub (docs/nodes.md) ----------
if $interactive && confirm "Use this device as a node that runs helpers for AgentMesh on another computer?" n; then
  ask "Repository to work on (git URL or existing clone folder)" ""
  repo=$REPLY
  if [ -d "$repo/.git" ] || [ -f "$repo/.git" ]; then
    dir=$repo
  else
    ask "Clone it into" "$HOME/$(basename "$repo" .git)"
    dir=$REPLY
    [ -d "$dir" ] || git clone "$repo" "$dir"
  fi
  echo "On the hub, run: agentmesh node add <name> (it prints the address and the token)."
  ask "Hub address (tailscale-ip:port)" ""
  hub=$REPLY
  ask "Node name" "$(hostname | tr 'A-Z' 'a-z' | tr -c 'a-z0-9-\n' '-')"
  name=$REPLY
  ask "Token" ""
  (cd "$dir" && "$agentmesh" node join "$hub" --name "$name" --token "$REPLY")
  if [ "$os" != 2 ] && have systemctl && confirm "Run it now and at every boot (systemd user service)?"; then
    unit="$HOME/.config/systemd/user/agentmesh-node.service"
    mkdir -p "$(dirname "$unit")"
    cat >"$unit" <<EOF
[Unit]
Description=AgentMesh node
After=network-online.target

[Service]
WorkingDirectory=$dir
ExecStart=$agentmesh node run
Environment=PATH=$PATH
Restart=always
RestartSec=5

[Install]
WantedBy=default.target
EOF
    systemctl --user daemon-reload
    systemctl --user enable --now agentmesh-node
    loginctl enable-linger "$USER" 2>/dev/null || sudo loginctl enable-linger "$USER" || true
    echo "Node service running: systemctl --user status agentmesh-node"
  elif [ "$os" = 2 ] && confirm "Run it now and at every login (launchd agent)?"; then
    plist="$HOME/Library/LaunchAgents/dev.agentmesh.node.plist"
    mkdir -p "$(dirname "$plist")"
    cat >"$plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>dev.agentmesh.node</string>
  <key>ProgramArguments</key><array><string>$agentmesh</string><string>node</string><string>run</string></array>
  <key>WorkingDirectory</key><string>$dir</string>
  <key>EnvironmentVariables</key><dict><key>PATH</key><string>$PATH</string></dict>
  <key>KeepAlive</key><true/>
</dict></plist>
EOF
    launchctl unload "$plist" 2>/dev/null || true
    launchctl load -w "$plist"
    echo "Node agent running: launchctl list | grep agentmesh"
  else
    echo "Start it with: cd \"$dir\" && agentmesh node run"
  fi
fi

echo ""
[ -z "$failed" ] || die "Setup failed for:$failed (read the messages above)."
echo "Done."
if $interactive && [ -n "$selected" ]; then
  echo "Log in once to each CLI if you have not yet:$selected"
fi
echo "Then, in each project: cd your-project && agentmesh start"
