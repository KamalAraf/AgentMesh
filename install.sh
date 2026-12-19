#!/bin/sh
set -eu
cd "$(dirname "$0")"

target="${1:-all}"
if [ $# -gt 1 ]; then
  echo "Usage: $0 [cli|all]" >&2
  exit 2
fi

if ! command -v git >/dev/null 2>&1; then
  echo "git >= 2.38 is required. Install it with your package manager." >&2
  exit 1
fi
git_version=$(git version | awk '{print $3}')
git_major=$(echo "$git_version" | cut -d. -f1)
git_minor=$(echo "$git_version" | cut -d. -f2)
if [ "${git_major:-0}" -lt 2 ] || { [ "${git_major:-0}" -eq 2 ] && [ "${git_minor:-0}" -lt 38 ]; }; then
  echo "git >= 2.38 is required (found ${git_version:-unknown}). Install a newer git with your package manager." >&2
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo is required. Install Rust with https://rustup.rs and make sure a C linker is installed (build-essential on Debian/Ubuntu/Raspberry Pi OS, Xcode command line tools on macOS)." >&2
  exit 1
fi

echo "Building agentmesh (release)..."
cargo build --release

echo "Running setup..."
target/release/agentmesh setup "$target"

echo ""
echo "Next steps:"
echo "  cd your-project && agentmesh start"
