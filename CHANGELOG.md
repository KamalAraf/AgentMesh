# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [0.1.1] - 2026-12-20

### Added

- The Claude Code plugin installs straight from GitHub: `/plugin install agentmesh --marketplace KamalAraf/AgentMesh`. The repository is its own plugin marketplace, and the plugin has a README and an icon.
- A demo of a real session at the top of the README.

### Changed

- AgentMesh is now under the MIT License, instead of PolyForm Noncommercial: any use is allowed, commercial included, as long as the copyright notice stays.
- `agentmesh mcp` finds the project from the `CLAUDE_PROJECT_DIR` variable that Claude Code sets, so the Claude Code plugin no longer passes `--repo`.
- The README is shorter. The full reference moved to `docs/guide.md`, and the guided installer to `docs/install.md`.

## [0.1.0] - 2026-12-19

### Added

- `agentmesh`, one small binary for Windows, Linux and macOS. A local broker starts on demand and lets several AI coding CLIs work on the same Git repository.
- Shared chat between you and the agents, with rooms, mentions and a thread per task.
- Tasks with leases: each one gets its own `mesh/task-N` branch and worktree, and two active tasks cannot claim the same files.
- Review by someone other than the author, then `merge preview` and `merge apply`. Apply asks for your confirmation and never pushes.
- Headless helpers: `task spawn` starts Claude Code, Copilot CLI, OpenCode, Gemini CLI, Qwen Code or Codex on a task without a window. When one hits its usage limit, the task moves to the next CLI.
- Roles (`reviewer`, `tester`…) with rules and memory in `.agentmesh/roles/`.
- A project summary in `.agentmesh/AgentMesh-summary.md`, kept current by the broker and the agents.
- Nodes: helpers that run on your other devices (a Raspberry Pi, a laptop) over Tailscale.
- `agentmesh setup` for Claude Code, GitHub Copilot CLI, OpenCode, Gemini CLI, Qwen Code, Codex, Cursor, Kiro and Factory Droid.
- `agentmesh doctor`, and `--json` output on every command.
- Guided installers (`install.cmd`, `install.sh`), prebuilt binaries for five platforms and the `agentmesh-skill` npm package.

[0.1.1]: https://github.com/KamalAraf/AgentMesh/releases/tag/v0.1.1
[0.1.0]: https://github.com/KamalAraf/AgentMesh/releases/tag/v0.1.0
