# Installing AgentMesh

The [README](../README.md#installation) has the short version: `npx agentmesh-skill setup all`. This page covers the guided installer, which builds AgentMesh from source, and where each system keeps it.

## Guided installer

One guided installer does everything. It asks for your system and the AI CLIs to connect, installs what is missing (Git, a C compiler, Rust, and on request the CLIs themselves), builds AgentMesh, sets up each CLI and puts `agentmesh` on your PATH.

```sh
git clone https://github.com/KamalAraf/AgentMesh.git
cd AgentMesh
./install.sh          # Linux, macOS, Raspberry Pi
```

On Windows, double-click `install.cmd` in the AgentMesh folder (or run `.\install.cmd`). No administrator rights are needed, except for what winget installs.

The source installer asks, in order:

1. **System:** Windows, macOS, or Linux (Debian/Ubuntu/Raspberry Pi OS, Fedora/RHEL, Arch, other). The detected one is the default: press Enter.
2. **Missing prerequisites**, one confirmation each.
3. **AI CLIs to connect:** installed ones are marked `*`. Type numbers (`1 3`) or press Enter for all installed ones. A missing CLI can be installed with npm.
4. **PATH** (Linux, macOS): add the `agentmesh` folder to your shell profile.
5. **Node** (Linux, macOS, optional): make this device run helpers for AgentMesh on another computer, as a service that starts at boot. See [nodes.md](nodes.md).

Unattended: `./install.sh claude` or `install.cmd claude` sets up one CLI, `all` every installed one, `none` only AgentMesh itself. To update a source install, `git pull` and run the installer again, then restart the broker in your projects (`agentmesh stop`, `agentmesh start`).

## Per system

| | Windows 10/11 | Linux (x86_64, arm64) | macOS (Intel, Apple silicon) |
|---|---|---|---|
| Source installer | `install.cmd` | `./install.sh` | `./install.sh` |
| Prerequisites it installs | Git, Visual Studio C++ build tools, Rust, Node.js (winget) | git, `build-essential`/`gcc`/`base-devel`, curl (apt, dnf, pacman); Rust (rustup) | Xcode command line tools; Rust (rustup) |
| `agentmesh` goes to | `%LOCALAPPDATA%\AgentMesh\bin` | `~/.local/share/agentmesh/bin` | `~/Library/Application Support/AgentMesh/bin` |
| PATH | added automatically (new terminals) | `setup` prints the line; the source installer adds it to `~/.bashrc` / `~/.zshrc` on confirmation | the same, with `~/.zshrc` |

- Git ≥ 2.38 is required (`merge-tree --write-tree`). Ubuntu 22.04 ships 2.34: the installer points to the `git-core` PPA. On macOS, if Apple's git is older, `brew install git`.
- The Visual Studio build tools are a download of a few GB; Rust needs them on Windows. The npm and release installs need neither.
- **Raspberry Pi:** use the 64-bit Raspberry Pi OS (Pi 4 or 5), ideally booting from a USB SSD. The npm package and the `aarch64-unknown-linux-musl` release archive skip the build, which takes several minutes on a Pi.
