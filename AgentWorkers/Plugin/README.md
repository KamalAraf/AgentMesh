# AgentMesh Plugins for Agent CLIs

Each folder connects a CLI to AgentMesh and teaches it to work in parallel with other agents:

| Folder | CLI | Contents |
|---|---|---|
| `Claude/` | Claude Code | plugin (local marketplace): skill, MCP server, Stop hook; `setup.cmd` |
| `GitHub-Copilot/` | GitHub Copilot CLI | plugin (Agent Plugins 1.0 format): skill, MCP server, Stop hook; `setup.cmd` |
| `OpenCode/` | OpenCode | skill and MCP configuration; `setup.cmd` |
| `Gemini/` | Gemini CLI | `settings.json` MCP server; extension with `GEMINI.md` and skill; `setup.cmd` |
| `Qwen/` | Qwen Code | `settings.json` MCP server; extension with `QWEN.md` and skill; `setup.cmd` |
| `Codex/` | Codex CLI | `config.toml` section; `setup.cmd` |
| `Cursor/`, `Kiro/`, `Factory-Droid/` | Cursor CLI, Kiro CLI, Factory Droid | `mcp.json`; `setup.cmd` |

Claude Code, Copilot CLI and OpenCode are tested end to end; the others follow each CLI's documented config format but are untested.

The `agentmesh` skill is identical in every folder that has one. It explains to the agent:

- the work cycle: inbox, claim, worktree, commit, done, review;
- how to split work into tasks with separate files;
- how to resolve merge conflicts;
- roles: use `mesh_role` to read your own rules and memory;
- the rules for Git identity and secret files;
- that it uses only local files and Git from the terminal, while merge, pull, and push remain the user's responsibility.

## Installation

The quickest way is `npx agentmesh-skill setup all`. From source, the guided installer in the AgentMesh root does everything: `install.cmd` on Windows (double-click), `./install.sh` on Linux, macOS and Raspberry Pi. On Windows, `setup.cmd` in a folder here runs it for that CLI only. If the executable is already installed, you can also run:

```
agentmesh setup all     # or one of: claude copilot opencode gemini qwen codex cursor kiro droid
```

With `all`, the file-based CLIs (Gemini onward) are set up only if their home folder exists.

`setup` does the following:

- copies the executable to `bin` in the AgentMesh data folder (so `cargo build` never encounters an executable locked by open CLIs): `%LOCALAPPDATA%\AgentMesh` on Windows, `~/.local/share/agentmesh` on Linux, `~/Library/Application Support/AgentMesh` on macOS;
- on Windows, adds that `bin` to the user's PATH (once, without changing other entries); on Linux and macOS it prints the line to add (the installer offers to add it);
- writes the plugins to `plugins` in the same data folder;
- registers them with the CLIs:
  - Claude Code: `claude plugin marketplace add` and `claude plugin install agentmesh@agentmesh`;
  - Copilot: `copilot plugin marketplace add` and `copilot plugin install agentmesh@agentmesh`;
  - OpenCode: the skill in `~/.config/opencode/skills` and the `agentmesh` server in the global config;
  - Gemini CLI, Qwen Code: the trusted `agentmesh` server in `~/.gemini/settings.json` or `~/.qwen/settings.json` (other settings kept; extensions cannot mark a server trusted, and headless runs need it), plus an extension in `extensions/agentmesh` with the context file and skill;
  - Codex: the `[mcp_servers.agentmesh]` table in `~/.codex/config.toml` (rest of the file kept) and the skill in `~/.agents/skills`;
  - Cursor, Kiro, Factory Droid: `mcpServers.agentmesh` in `~/.cursor/mcp.json`, `~/.kiro/settings/mcp.json` or `~/.factory/mcp.json` (other servers kept).

  A JSON config with comments is never rewritten: `setup` prints the entry to add by hand.

Plugin files are embedded in the executable, so `setup` does not depend on this folder. It is safe to run again, and should be run again after updating AgentMesh.

## Usage

Run this once in each project:

```
agentmesh start --background
```

Then open any CLIs you want, including multiple instances of the same CLI, and ask them to work with AgentMesh:

- **Automatic ID:** the broker assigns each session an available ID for its CLI (`claude-1`, `copilot-1`, `opencode-1`, `opencode-2`…), and registers it automatically. A resumed session reuses the first available ID, along with its tasks. To use a fixed ID, set it before starting the CLI: `set AGENTMESH_AGENT=claude-1` in CMD, `$env:AGENTMESH_AGENT = "claude-1"` in PowerShell.
- **Role on startup:** `set AGENTMESH_ROLE=reviewer` (in PowerShell `$env:AGENTMESH_ROLE = "reviewer"`) assigns that role to the session as soon as it receives its ID. The role must exist (`agentmesh role add reviewer`); if it does not, the bridge writes a message to stderr and the session still works. Without this variable, the agent can choose a role with `mesh_role` `set`, or you can assign one with `agentmesh role set <id> <name>`.
- **Automatic broker restart:** in projects already used with AgentMesh, the first agent restarts the broker if it is stopped. In a new project, run `agentmesh start` explicitly: a globally installed plugin should not create `.agentmesh/` in every repository you open.
- **Stop hook** (Claude Code and Copilot): if someone mentioned you, your turn does not end until you have read the message. The hook finds its session ID automatically; outside an AgentMesh project it does nothing. Copilot loads hooks only in trusted folders.
- **OpenCode:** sessions for the same project share OpenCode's background MCP server, but each call identifies the session it came from: AgentMesh gives each one its own ID (`opencode-1`, `opencode-2`…). OpenCode has no equivalent of the Stop hook: the skill asks it to read `mesh_inbox` at the start and before finishing.

## Project summary

`.agentmesh/AgentMesh-summary.md` records the current state so anyone resuming (you or an agent) knows what to do. It has two parts:

- **Situation:** written by an agent with `mesh_summary`: what is happening and why, decisions, open issues, and next steps. Every 40 AgentMesh events, it asks an available connected agent in chat, in rotation. It does not start agents for this, so it does not consume credits by itself. Agents using the graphify skill use it to connect tasks to code areas.
- **Status:** generated by AgentMesh on every event: tasks grouped by status with assignees, blockers and last update, agents, recent messages, and what to do next.

Agents read the summary at the beginning of each session with `mesh_summary`; you can read it with `agentmesh summary`, even when the broker is stopped. Change the frequency with `summary_every = 40` in `.agentmesh/agentmesh.toml` (0 disables it; the setting takes effect at the next `start`).

## Helpers and handoffs

An agent can call another agent, from its own or another CLI, with `mesh_task` `spawn`; you can do so with `agentmesh task spawn task-N --to opencode`. AgentMesh starts the CLI in the background, without a window, using a new ID (`opencode-3`…). The helper joins chat with that ID, takes the task, and resumes in its worktree. This is how to:

- **get help:** an agent creates a task with separate files and hands it off;
- **get a replacement:** an agent nearing its usage or credit limit hands off its task with a note about its progress;
- **resume a stopped session's task:** `agentmesh task spawn task-N --to claude` (add `--yes` if the session still appears connected).

If a headless agent stops because it has reached its usage or credit limit, AgentMesh recognizes the error message and automatically hands off the task to the next CLI. That CLI continues in the same worktree, and the task thread records the handoff.

The default order is claude, copilot, opencode. Gemini, Qwen and Codex also have a default command (untested) and can be added to `failover` or used with `--to`. A CLI is skipped if its limits have already been exhausted for that task or it is not installed. Change the order in `.agentmesh/agentmesh.toml`; you can also customize each CLI's command there, for example the OpenCode model:

```toml
failover = ["opencode", "copilot", "claude"]

[providers.opencode]
worker = ["opencode", "run", "--standalone", "-m", "opencode/deepseek-v4.1-flash-free"]
timeout = "30m"
```

The default commands allow only AgentMesh tools, file editing, and Git; they never use flags that disable permission checks.

## Without `setup`

To try a plugin from this folder without installing it (`agentmesh` must be on your `PATH`):

```
claude --plugin-dir D:\AgentMesh\AgentWorkers\Plugin\Claude\agentmesh
copilot --plugin-dir D:\AgentMesh\AgentWorkers\Plugin\GitHub-Copilot
```

For OpenCode, copy `OpenCode/skills/agentmesh` to `~/.config/opencode/skills/` and the `mcp` block from `OpenCode/opencode.json` into your config. For the other CLIs, copy the file in their folder to the path listed under Installation.

Any other MCP client (Amp, Crush, Goose, Augment…): register the stdio server `agentmesh mcp --provider <cli-name>` and give the agent `.agentmesh/AgentMesh-guide.md`, which the broker writes in every project.

## How they work together

1. You (or an agent) split the work into tasks with separate `paths`: `agentmesh task new "..." --paths src/net`.
2. Each agent claims a different task (`claim`) and works in its own `.agentmesh\worktrees\task-N` worktree. If two tasks touch the same files, the second claim is rejected. Only you can widen a task's files: `agentmesh task paths task-N --add a,b`.
3. Agents commit in their own worktree in your name and hand off with `done`. Another agent, or you, reviews the work.
4. You integrate the changes: `agentmesh merge preview`, then `agentmesh merge apply`. If there is a conflict with the base branch, a resolution task is created for an agent to claim.
5. You run pull and push from the terminal using your account.
