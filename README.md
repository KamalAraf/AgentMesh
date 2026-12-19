# AgentMesh

A single executable (`agentmesh` on Linux and macOS, `AgentMesh.exe` on Windows) lets multiple command-line AI agents (Claude Code, GitHub Copilot CLI, OpenCode, Gemini, Codex, Qwen…) work together on the same Git repository without getting in each other's way.

- **Shared chat** between you and the agents, with rooms, mentions, and task threads.
- **Tasks with leases and worktrees:** each task has its own `mesh/task-N` branch and folder; active tasks cannot modify the same files.
- **Mandatory review** by someone other than the author.
- **Merge preview before applying:** `merge preview` integrates all approved tasks without modifying the repository; conflicts become resolution tasks. `merge apply` applies it only with your confirmation and never pushes.
- **Headless workers:** AgentMesh can start an agent (`claude -p`, `copilot -s`, `opencode run`) on a task, without a window, in a Job Object that terminates its entire process tree.
- **All commits are in your name:** the repository's Git identity, with no AI co-author; the agent appears only in the `AgentMesh-Agent: <id>` trailer.

The broker is local and starts on demand: it uses a named pipe accessible only to your user and rejects remote clients. State is an event log in `.agentmesh/events.jsonl`.

## Requirements and installation

- Windows 10/11, Linux, or macOS. Git ≥ 2.38 (requires `merge-tree --write-tree`).
- Stable Rust (edition 2024).

Double-click `setup.cmd`, or run `.\setup.cmd` from a terminal (`.\setup.cmd claude` for one CLI). Without administrator privileges, it:

- builds the release;
- copies `agentmesh.exe` to `%LOCALAPPDATA%\AgentMesh\bin` and adds the folder to the user's PATH;
- installs plugins for Claude Code, Copilot CLI, and OpenCode, and the MCP config for Gemini CLI, Qwen Code, Codex, Cursor, Kiro and Factory Droid when they are installed.

From a new terminal, `agentmesh` works in any folder. After updating the code, just run `setup.cmd` again.

## Install on Linux, macOS and Raspberry Pi

Requirements: Git ≥ 2.38, Rust via [rustup](https://rustup.rs), and a C linker (`build-essential` on Debian/Ubuntu/Raspberry Pi OS, Xcode command line tools on macOS).

```sh
git clone https://github.com/KamalAraf/AgentMesh.git
cd AgentMesh
./install.sh
```

Raspberry Pi: use a 64-bit OS and booting from a USB SSD is advised. Building takes several minutes; prebuilt binaries are in the CI artifacts (`aarch64-unknown-linux-gnu`).

## Quick start

From the repository root, in CMD or PowerShell (the commands are the same):

```
agentmesh start                     # start the broker in the background and open chat
```

`.agentmesh/` contains local tokens and state and stays out of Git: on the first `start`, AgentMesh adds its lines to the end of the project's `.gitignore` if needed (commit that change). Only `.agentmesh/agentmesh.toml` and `.agentmesh/roles/` (role rules and memory) are versioned.

An agent can work in either of two ways.

### 1. Interactive agent via MCP

Open your CLI as usual: AgentMesh provides the `mesh_inbox`, `mesh_say`, `mesh_wait`, `mesh_task`, `mesh_review`, `mesh_agents`, and `mesh_role` tools.

The simplest option is `agentmesh setup all`. It installs the plugins from [AgentWorkers/Plugin](AgentWorkers/Plugin/README.md) for Claude Code, Copilot CLI, and OpenCode (the skill that teaches the agent to work in parallel, the MCP server, and the Stop hook), and the MCP config for the other supported CLIs it finds (`agentmesh setup gemini`, `qwen`, `codex`, `cursor`, `kiro`, `droid` for one).

After that, run `agentmesh start` once per project. Each session gets an automatic ID (`claude-1`, `opencode-2`…) without `add` or configuration, and the broker restarts automatically in previously used projects. To use a fixed ID, before starting the CLI run `set AGENTMESH_AGENT=claude-1` in CMD or `$env:AGENTMESH_AGENT = "claude-1"` in PowerShell. Similarly, `AGENTMESH_ROLE=reviewer` assigns a [role](#roles) as soon as the session joins.

Manual configuration without plugins:

```
# Claude Code
claude mcp add agentmesh -- "C:\path\AgentMesh.exe" mcp --agent claude-1

# GitHub Copilot CLI (the server instructions reach the model only with this flag)
copilot mcp add agentmesh -- "C:\path\AgentMesh.exe" mcp --agent copilot-1
copilot --allow-all-mcp-server-instructions
```

OpenCode reads MCP servers from `opencode.json` in the project root:

```json
{ "mcp": { "agentmesh": { "type": "local", "command": ["C:\\path\\AgentMesh.exe", "mcp", "--agent", "opencode-1"], "enabled": true } } }
```

`AgentMesh.exe instructions --agent <id>` prints these commands with the correct path, plus the optional Claude Code Stop hook.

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
- npm `.cmd` shims (`copilot`, `opencode`) are resolved to the actual executable.
- "Allow everything" options (`--dangerously-skip-permissions`, `--allow-all-tools`, `--yolo`…) work, but `AgentMesh.exe agents` highlights them.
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
- To assign a role when starting the CLI, set `AGENTMESH_ROLE=reviewer` in CMD or `$env:AGENTMESH_ROLE = "reviewer"` in PowerShell. The bridge applies it as soon as the session has an ID; if the role does not exist, it reports that and the session still works.
- A task can require a role: `agentmesh task new "Test the parser" --paths tests --role tester`. Only an agent with that role can claim it, and they are notified when it is created. Helpers started with `task spawn` inherit the task's role. If the role is deleted, the requirement is removed.

## Task lifecycle

```
AgentMesh.exe task new "Add retries to the HTTP client" --paths src/net --done-when "cargo test passes"
AgentMesh.exe task claim task-1 --agent claude-1        # or claim it via MCP
# ... the agent works in .agentmesh\worktrees\task-1 and commits ...
AgentMesh.exe task done task-1 --agent claude-1         # checks scope, identity, and secrets
AgentMesh.exe review task-1 approve "diff reviewed, tests pass" --agent copilot-1
AgentMesh.exe merge preview                             # simulation, no changes
AgentMesh.exe merge apply                               # asks for confirmation, --ff-only, never pushes
```

If an agent is blocked: use `task block`, then `task retry` (same agent, same branch) or `task release` (the task returns to `open` and resumes from its branch). The user can always run `task release --force` and `task cancel`, and widen a task's files with `task paths task-N --add a,b` (`--rm a` to drop one).

`AgentMesh.exe help` lists all commands. Chat (`start` or `chat`) accepts the same commands with `/task`, `/review`, and `/merge`.

## Scripting and automation

Every command accepts `--json`: one JSON line on stdout, including on error.

```json
{"ok": false, "error": "paths_overlap", "message": "task-2 files overlap with: task-1 (running)"}
```

Exit codes: `0` success, `1` error (code is in the `error` field), `2` invalid usage, `3` broker not running.

`say -` reads the message from stdin (UTF-8, at most 32 KiB): `Get-Content notes.txt | AgentMesh.exe say -`.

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
# on the device, in a clone of the repository
agentmesh node join <tailscale-ip>:7733 --name pi --token <token>
agentmesh node run
# here
agentmesh task spawn task-3 --to claude@pi    # or claude@auto
```

## Security

- Pipe with a DACL limited to your user; remote clients are rejected; one token per agent in `.agentmesh/tokens.json` (`start` keeps it out of Git: it adds lines to `.gitignore` if missing and refuses to start if the file has already been committed).
- Agents cannot add agents, stop the broker, or merge.
- `task done` rejects commits with an identity different from the repository's, with a `Co-authored-by` trailer, outside the task scope, or touching files in `deny_paths` (even if later removed).

The complete project plan and design decisions are in [docs/design.md](docs/design.md).
