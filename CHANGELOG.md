# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [0.2.0] - 2026-12-22

### Added

- `agentmesh task diff <task>` and `mesh_task diff`: the exact changes of a task, for review.
- `agentmesh logs <task> [--follow]` prints the log of the task's newest headless worker run; older runs are listed on stderr.
- `start --background` says what to do next, and `stop --force` lists the tasks it blocked with the command that resumes each.
- Usage errors show only the command's help line, and an unknown option suggests the closest one (`--path` → `--paths`).
- MCP tool annotations (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) on every tool, so clients know which tools only read.

### Changed

- Agent texts are shorter and say each rule once. The skill/guide is 45% smaller and the MCP instructions about a third, so an interactive session starts with about 3,000 tokens of AgentMesh text instead of 4,600.
- Headless workers are told the task is already claimed and what to skip, and to name a denied command instead of retrying it.
- The Stop hook asks for replies only to messages that need one, and the assignment message names `mesh_task` and the full CLI command.
- A "changes" review while the assignee holds another task makes the task blocked (`changes requested: <note>`); resume it with `task retry`.
- `task done` also works on a task in review or approved when its branch has new commits: the task goes back to review.
- `start` and `node join` keep `.agentmesh/` out of Git through `.git/info/exclude`, so the working tree stays clean. Projects that ignore it in `.gitignore` keep working.
- `doctor` checks every installed CLI (all nine setup targets) and shows SKIP for checks that don't apply yet. `setup all` skips OpenCode when it is not installed.
- An invalid `agentmesh.toml` only disables headless workers; the user is warned once.

### Fixed

- Merge uses the exact commit that `task done` checked and the reviewer approved. Commits made after `done` are never merged unchecked: `merge preview` refuses the task until `task done` runs again.
- File names with non-ASCII characters are checked correctly against the task scope and `deny_paths`.
- After a broker crash or restart, tasks that a headless worker or helper was running become blocked (`broker restarted while the worker ran: retry`) instead of staying running forever. Helpers and their node are remembered across restarts.
- `stop --force` kills headless workers on Linux and macOS and sends kill orders to nodes.
- A node job lost on a dropped connection is sent again until the node acknowledges it.
- A late result from an earlier worker run no longer finishes or blocks a retried task.
- Messages in a room joined during `mesh_wait` or `inbox --wait` are no longer lost.
- `task spawn` never leaves a task without an owner when the helper cannot claim it, and never reuses a busy or interactive agent id.
- The MCP bridge no longer resends a write after a lost connection; `mesh_say` is deduplicated.
- A failed worktree creation no longer leaves `mesh/task-N` behind.
- Fewer false usage-limit failovers.
- The summary no longer suggests spawning someone else's blocked task.

### Performance

- Stopping a worker no longer freezes the broker for up to 2 seconds.
- `agents` and auto-claim read the config and `git status` once per call.
- Replaying a long event log uses about half the memory (200,000 events: 96 MB peak instead of 201 MB).

### Security

- `AGENTMESH_AS_USER` is ignored in release builds. User-only commands guard against mistakes, not against an agent with full shell access as the same OS user.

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

[0.2.0]: https://github.com/KamalAraf/AgentMesh/releases/tag/v0.2.0
[0.1.1]: https://github.com/KamalAraf/AgentMesh/releases/tag/v0.1.1
[0.1.0]: https://github.com/KamalAraf/AgentMesh/releases/tag/v0.1.0
