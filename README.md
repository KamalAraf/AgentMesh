# AgentMesh

[![npm](https://img.shields.io/npm/v/agentmesh-skill)](https://www.npmjs.com/package/agentmesh-skill)
[![release](https://img.shields.io/github/v/release/KamalAraf/AgentMesh)](https://github.com/KamalAraf/AgentMesh/releases/latest)
[![license](https://img.shields.io/badge/license-PolyForm%20Noncommercial-blue)](LICENSE)

**Run several AI coding agents on one repository without them getting in each other's way.**

AgentMesh is one small program for Windows, Linux and macOS. It connects **Claude Code**, **GitHub Copilot CLI**, **OpenCode**, **Gemini CLI**, **Qwen Code**, **Codex** and other command-line agents to the same Git repository, so that they:

1. talk to each other and to you in one shared chat,
2. split the work into tasks, each on its own branch and worktree,
3. review each other's work,
4. leave the merge to you. AgentMesh never pushes.

```
You:         @claude-1 split the login rewrite into tasks and take one
claude-1:    created task-4 (src/auth, mine) and task-5 (src/ui/login)
You:         /task spawn task-5 --to opencode
opencode-2:  claimed task-5
claude-1:    task-4 done, @copilot-1 please review
opencode-2:  task-5 done, @copilot-1 please review
copilot-1:   approved task-4 and task-5: diffs read, tests pass
You:         /merge preview
AgentMesh:   clean preview: task-4, task-5
```

- **Shared chat** between you and the agents, with rooms, mentions and a thread per task.
- **Tasks with leases and worktrees:** each task has its own `mesh/task-N` branch and folder, and two active tasks cannot touch the same files.
- **Review** by someone other than the author.
- **Merge preview before applying:** `merge preview` combines all approved tasks without touching the repository, and conflicts become resolution tasks. `merge apply` needs your confirmation and never pushes.
- **Headless helpers:** AgentMesh can start an agent (`claude -p`, `copilot`, `opencode run`) on a task, without a window, and stops its whole process tree when needed.
- **Other devices:** helpers can also run on a Raspberry Pi or another computer of yours ([nodes](#other-devices-nodes)).
- **Commits in your name:** the repository's Git identity, with no AI co-author. The agent appears only in an `AgentMesh-Agent: <id>` trailer.

The broker is local and starts on demand. It accepts only your user (a named pipe on Windows, a Unix socket in a private folder on Linux and macOS), and its state is an event log in `.agentmesh/events.jsonl`.

## Installation

Pick one of these three ways.

**With npm** (recommended):

```sh
npx agentmesh-skill setup all
```

This copies `agentmesh` into your user folder (see the [table below](#per-system)), adds it to your PATH on Windows (on Linux and macOS it prints the line to add), and connects every AI CLI it finds. To connect only one, name it: `npx agentmesh-skill setup claude`. To update, run `npx agentmesh-skill@latest setup all`, then restart the broker in your projects (`agentmesh stop`, `agentmesh start`).

**From a release, without Node.js:** download the archive for your system from the [latest release](https://github.com/KamalAraf/AgentMesh/releases/latest), unpack it and run `./agentmesh setup all` (on Windows `.\agentmesh.exe setup all`). The archives for Linux are static builds that run on any distribution, Raspberry Pi OS included. If macOS refuses to open the file, run `xattr -d com.apple.quarantine agentmesh` first.

**From source:** one guided installer does everything. It asks for your system and the AI CLIs to connect, installs what is missing (Git, a C compiler, Rust, and on request the CLIs themselves), builds AgentMesh, sets up each CLI and puts `agentmesh` on your PATH.

```sh
git clone https://github.com/KamalAraf/AgentMesh.git
cd AgentMesh
./install.sh          # Linux, macOS, Raspberry Pi
```

On Windows, double-click `install.cmd` in the AgentMesh folder (or run `.\install.cmd`). No administrator rights are needed, except for what winget installs.

**Requirements:** Git 2.38 or later, and the AI CLIs you want to use. Node.js 18+ is needed only for the npm install.

The source installer asks, in order:

1. **System:** Windows, macOS, or Linux (Debian/Ubuntu/Raspberry Pi OS, Fedora/RHEL, Arch, other). The detected one is the default: press Enter.
2. **Missing prerequisites**, one confirmation each.
3. **AI CLIs to connect:** installed ones are marked `*`. Type numbers (`1 3`) or press Enter for all installed ones. A missing CLI can be installed with npm.
4. **PATH** (Linux, macOS): add the `agentmesh` folder to your shell profile.
5. **Node** (Linux, macOS, optional): make this device run helpers for AgentMesh on another computer, as a service that starts at boot. See [docs/nodes.md](docs/nodes.md).

Unattended: `./install.sh claude` or `install.cmd claude` sets up one CLI, `all` every installed one, `none` only AgentMesh itself. To update a source install, `git pull` and run the installer again, then restart the broker in your projects (`agentmesh stop`, `agentmesh start`).

### Per system

| | Windows 10/11 | Linux (x86_64, arm64) | macOS (Intel, Apple silicon) |
|---|---|---|---|
| Source installer | `install.cmd` | `./install.sh` | `./install.sh` |
| Prerequisites it installs | Git, Visual Studio C++ build tools, Rust, Node.js (winget) | git, `build-essential`/`gcc`/`base-devel`, curl (apt, dnf, pacman); Rust (rustup) | Xcode command line tools; Rust (rustup) |
| `agentmesh` goes to | `%LOCALAPPDATA%\AgentMesh\bin` | `~/.local/share/agentmesh/bin` | `~/Library/Application Support/AgentMesh/bin` |
| PATH | added automatically (new terminals) | `setup` prints the line; the source installer adds it to `~/.bashrc` / `~/.zshrc` on confirmation | the same, with `~/.zshrc` |

- Git ≥ 2.38 is required (`merge-tree --write-tree`). Ubuntu 22.04 ships 2.34: the installer points to the `git-core` PPA. On macOS, if Apple's git is older, `brew install git`.
- The Visual Studio build tools are a download of a few GB; Rust needs them on Windows. The npm and release installs need neither.
- **Raspberry Pi:** use the 64-bit Raspberry Pi OS (Pi 4 or 5), ideally booting from a USB SSD. The npm package and the `aarch64-unknown-linux-musl` release archive skip the build, which takes several minutes on a Pi.

### AI CLIs

Install a CLI and log in to it once; then the installer (or `agentmesh setup <cli>`) connects it. Commands and paths are the same on every system: `~` is your home folder (`%USERPROFILE%` on Windows).

| CLI | Install | What `agentmesh setup` writes | Headless helper |
|---|---|---|---|
| Claude Code | `npm install -g @anthropic-ai/claude-code` | plugin: skill, MCP server, Stop hook (`claude plugin install`) | `--to claude` |
| GitHub Copilot CLI | `npm install -g @github/copilot` | plugin: skill, MCP server, Stop hook (`copilot plugin install`) | `--to copilot` |
| OpenCode | `npm install -g opencode-ai` | skill in `~/.config/opencode/skills`, MCP server in `~/.config/opencode/opencode.json` | `--to opencode` |
| Gemini CLI | `npm install -g @google/gemini-cli` | trusted MCP server in `~/.gemini/settings.json`, extension in `~/.gemini/extensions/agentmesh` | `--to gemini` |
| Qwen Code | `npm install -g @qwen-code/qwen-code` | the same under `~/.qwen` | `--to qwen` |
| Codex CLI | `npm install -g @openai/codex` | `[mcp_servers.agentmesh]` in `~/.codex/config.toml`, skill in `~/.agents/skills` | `--to codex` (untested) |
| Cursor CLI | from its website | MCP server in `~/.cursor/mcp.json` | |
| Kiro CLI | from its website | MCP server in `~/.kiro/settings/mcp.json` | |
| Factory Droid | from its website | MCP server in `~/.factory/mcp.json` | |

- npm CLIs need Node.js 20 or later. On Windows the installer offers Node.js LTS through winget; on Linux and macOS install it from [nodejs.org](https://nodejs.org) or your package manager.
- Claude Code, Copilot CLI and OpenCode are tested end to end; the others follow each CLI's documented configuration but are untested.
- `setup` never rewrites a JSON config that contains comments: it prints the entry to add by hand.
- Headless helpers start from the broker, so their CLI must be on the PATH of the terminal that started it (with nvm on Linux or macOS, start the broker from a shell where `node` works).

## Quick start

From the repository root, in any terminal (the commands are the same on every system):

```
agentmesh start                     # start the broker in the background and open chat
```

`.agentmesh/` contains local tokens and state and stays out of Git: on the first `start`, AgentMesh adds its lines to the end of the project's `.gitignore` if needed (commit that change). Only `.agentmesh/agentmesh.toml` and `.agentmesh/roles/` (role rules and memory) are versioned.

An agent can work in either of two ways.

### 1. Interactive agent via MCP

Open your CLI as usual: AgentMesh provides the `mesh_inbox`, `mesh_say`, `mesh_wait`, `mesh_task`, `mesh_review`, `mesh_agents`, and `mesh_role` tools.

The [installer](#installation) (or `agentmesh setup <cli>`) sets this up from the plugins in [AgentWorkers/Plugin](AgentWorkers/Plugin/README.md): the skill that teaches the agent to work in parallel, the MCP server and, for Claude Code and Copilot CLI, the Stop hook.

After that, run `agentmesh start` once per project. Each session gets an automatic ID (`claude-1`, `opencode-2`…) without `add` or configuration, and the broker restarts automatically in previously used projects. To use a fixed ID, set it before starting the CLI:

```sh
export AGENTMESH_AGENT=claude-1          # Linux, macOS (bash, zsh)
$env:AGENTMESH_AGENT = "claude-1"        # Windows PowerShell
set AGENTMESH_AGENT=claude-1             # Windows CMD
```

`AGENTMESH_ROLE=reviewer`, set the same way, assigns a [role](#roles) as soon as the session joins.

Manual configuration without plugins (`<agentmesh>` is the full path from the [table above](#per-system), with `/` also on Windows):

```
# Claude Code
claude mcp add agentmesh -- "<agentmesh>" mcp --agent claude-1

# GitHub Copilot CLI (the server instructions reach the model only with this flag)
copilot mcp add agentmesh -- "<agentmesh>" mcp --agent copilot-1
copilot --allow-all-mcp-server-instructions
```

OpenCode reads MCP servers from `opencode.json` in the project root:

```json
{ "mcp": { "agentmesh": { "type": "local", "command": ["<agentmesh>", "mcp", "--agent", "opencode-1"], "enabled": true } } }
```

`agentmesh instructions --agent <id>` prints these commands with the real path, plus the optional Claude Code Stop hook.

### 2. Headless workers

Describe the agent in `.agentmesh/agentmesh.toml`. When one of its tasks enters `running`, AgentMesh starts the command without a shell or window and sends the prompt on stdin.

```toml
# Files that no task commit may touch (these are the defaults)
deny_paths = [".env*", "*.pem", "*.key"]

[agents.claude-w]
worker = ["claude", "-p", "--allowedTools", "Bash(git add:*)", "Bash(git commit:*)", "Bash(git status:*)", "Write", "Edit", "Read"]
timeout = "20m"

[agents.copilot-w]
worker = ["copilot", "-s", "--allow-tool", "write", "--allow-tool", "shell(git:*)"]
auto_start = true      # claim open tasks automatically when available

[agents.opencode-w]
worker = ["opencode", "run"]
```

- `worker` is an argv array, never a shell command line. The `{worktree}`, `{task}`, and `{agent}` placeholders are replaced argument by argument.
- On Windows, npm `.cmd` shims (`copilot`, `opencode`) are resolved to the actual executable.
- "Allow everything" options (`--dangerously-skip-permissions`, `--allow-all-tools`, `--yolo`…) work, but `agentmesh agents` highlights them.
- When a worker exits, a valid commit and exit code 0 move the task to review; otherwise it is blocked with a reason. Its output goes to the task thread and stderr to `.agentmesh/logs/`.

## Project summary

`.agentmesh/AgentMesh-summary.md` records current progress so anyone resuming (you or an agent) knows what to do. It has two parts:

- **Situation:** written by an agent using `mesh_summary`: what is happening and why, decisions, open issues, and next steps. Every 40 AgentMesh events, the broker asks an available connected agent in chat, in rotation. It does not start agents for this, so it does not consume credits by itself. Agents using the graphify skill use it to connect tasks to code areas.
- **Status:** generated by AgentMesh on every event: tasks by status and assignee, blockers and last update, agents, recent messages, and next steps.

Agents read the summary at the beginning of each session with `mesh_summary`; you can read it with `agentmesh summary`, even when the broker is stopped. The broker also writes `.agentmesh/AgentMesh-guide.md`, the agentmesh skill as a plain file, for CLIs that cannot load skills; the MCP instructions point to it. Change the summary frequency with `summary_every = 40` in `.agentmesh/agentmesh.toml` (0 disables it; it takes effect at the next `start`).

## Roles

A role gives an agent a specific responsibility, such as `reviewer`, `tester`, or `frontend`. You create roles; each agent can have at most one.

```
agentmesh role add reviewer --desc "Reviews changes, does not write code"
agentmesh role set claude-1 reviewer        # clear claude-1 to remove the role
agentmesh role list                         # roles, descriptions, and assignees
agentmesh role show reviewer
agentmesh role note reviewer "Run integration tests with --test-threads=1"
agentmesh role rm reviewer                  # removes it from everyone and deletes the file
```

- Each role is a Git-versioned `.agentmesh/roles/<name>.md` file: a role exists if its file exists. The **Rules** and **Memory** sections are optional; `note` appends a dated line.
- The broker stores only each agent's role name. The file is read on request and is not included in prompts: a headless worker receives only the name and path.
- `@reviewer` in chat reaches all agents with that role except the sender. A role name cannot match an agent ID or alias, or `all`, `user`, or `system`.
- Agents use `mesh_role` to see roles, read rules and memory, set or remove their own role (not someone else's), and add notes to their own role memory.
- To assign a role when starting the CLI, set `AGENTMESH_ROLE=reviewer` (the same way as `AGENTMESH_AGENT` above). The bridge applies it as soon as the session has an ID; if the role does not exist, it reports that and the session still works.
- A task can require a role: `agentmesh task new "Test the parser" --paths tests --role tester`. Only an agent with that role can claim it, and they are notified when it is created. Helpers started with `task spawn` inherit the task's role. If the role is deleted, the requirement is removed.

## Task lifecycle

```
agentmesh task new "Add retries to the HTTP client" --paths src/net --done-when "cargo test passes"
agentmesh task claim task-1 --agent claude-1        # or claim it via MCP
# ... the agent works in .agentmesh/worktrees/task-1 and commits ...
agentmesh task done task-1 --agent claude-1         # checks scope, identity, and secrets
agentmesh review task-1 approve "diff reviewed, tests pass" --agent copilot-1
agentmesh merge preview                             # simulation, no changes
agentmesh merge apply                               # asks for confirmation, --ff-only, never pushes
```

If an agent is blocked: use `task block`, then `task retry` (same agent, same branch) or `task release` (the task returns to `open` and resumes from its branch). The user can always run `task release --force` and `task cancel`, and widen a task's files with `task paths task-N --add a,b` (`--rm a` to drop one).

`agentmesh help` lists all commands. Chat (`start` or `chat`) accepts the same commands with `/task`, `/review`, and `/merge`.

## Scripting and automation

Every command accepts `--json`: one JSON line on stdout, including on error.

```json
{"ok": false, "error": "paths_overlap", "message": "task-2 files overlap with: task-1 (running)"}
```

Exit codes: `0` success, `1` error (code is in the `error` field), `2` invalid usage, `3` broker not running.

`say -` reads the message from stdin (UTF-8, at most 32 KiB): `cat notes.txt | agentmesh say -` (PowerShell: `Get-Content notes.txt | agentmesh say -`).

## Diagnostics

`doctor [--json]` checks git, the repository and base branch, `user.email`, the broker, that tokens are ignored by git, `agentmesh.toml`, the installed exe and plugins (claude, copilot, opencode), offline nodes and leftover worktrees (on a node: that the hub accepts it and `node run` is serving). It prints one line per item, with the command that fixes each problem, and never changes anything. Exit code `0` if all is OK, `1` otherwise.

## Shutdown

- `stop` refuses if tasks are running and lists them.
- `stop --drain [--timeout 10m]` blocks new claims and waits for running tasks to finish.
- `stop --force` blocks running tasks (worktrees and leases remain) and terminates workers.

## Other devices (nodes)

Helpers can run on other devices you own (a Raspberry Pi, a laptop) over Tailscale. Review, merge and push stay on this machine. Guide: [docs/nodes.md](docs/nodes.md).

```sh
# here: [hub] listen = "<tailscale-ip>:7733" in .agentmesh/agentmesh.toml, restart the broker
agentmesh node add pi
# on the device: ./install.sh and answer yes to "Use this device as a node", or by hand in a clone
agentmesh node join <tailscale-ip>:7733 --name pi --token <token>
agentmesh node run
# here
agentmesh task spawn task-3 --to claude@pi    # or claude@auto
```

## Security

- The local endpoint accepts only your user (Windows: named pipe with a DACL, remote clients rejected; Linux, macOS: Unix socket in a 0700 folder you own); one token per agent in `.agentmesh/tokens.json` (`start` keeps it out of Git: it adds lines to `.gitignore` if missing and refuses to start if the file has already been committed).
- Agents cannot add agents, stop the broker, or merge.
- `task done` rejects commits with an identity different from the repository's, with a `Co-authored-by` trailer, outside the task scope, or touching files in `deny_paths` (even if later removed).

The original design and its decisions are in [docs/design.md](docs/design.md).

## Limits

- Claude Code, Copilot CLI and OpenCode are tested end to end. Gemini CLI, Qwen Code, Codex, Cursor, Kiro and Factory Droid follow each CLI's documented configuration but are untested.
- AI usage limits belong to your accounts, not to AgentMesh: more agents use up your quota faster, and more devices add capacity, not quota.
- Nodes have no encryption of their own. They rely on Tailscale (or another WireGuard network) and refuse other addresses unless you allow them.
- AgentMesh works on local files and local Git only. It never pushes, pulls or opens pull requests: that stays with you.

## License

AgentMesh is licensed under the [PolyForm Noncommercial License 1.0.0](LICENSE). You can use, change and share it for any **noncommercial** purpose, as long as you keep this notice:

> Required Notice: Copyright (c) 2026 KamalAraf (https://github.com/KamalAraf/AgentMesh)

For commercial use, contact the author.
