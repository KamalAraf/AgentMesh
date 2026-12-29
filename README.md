# AgentMesh

[![npm](https://img.shields.io/npm/v/agentmesh-skill)](https://www.npmjs.com/package/agentmesh-skill)
[![release](https://img.shields.io/github/v/release/KamalAraf/AgentMesh)](https://github.com/KamalAraf/AgentMesh/releases/latest)
[![license](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![M8ven Score](https://m8ven.ai/badge/mcp/kamalaraf-agentmesh-n3z46a?v=726ef2af499c46f7da73d14f47c39f1d)](https://m8ven.ai/mcp/kamalaraf-agentmesh-n3z46a?s=readme)

**Run several AI coding agents on one repository without them getting in each other's way.**

![Three agents split a feature into two tasks, work on separate branches, review each other and hand the merge to you](https://raw.githubusercontent.com/KamalAraf/AgentMesh/main/docs/media/agentmesh-demo.gif)

AgentMesh is one small program for Windows, Linux and macOS. It connects **Claude Code**, **GitHub Copilot CLI**, **OpenCode**, **Gemini CLI**, **Qwen Code**, **Codex** and other command-line agents to the same Git repository. In the demo above, which is real AgentMesh output with the three agents played from the command line:

1. you and the agents share one chat,
2. the work is split into tasks, each on its own branch and worktree, and two tasks never touch the same files,
3. an agent other than the author reviews each task,
4. you merge. AgentMesh never pushes.

Every commit is in your name, with no AI co-author. The agent shows up only in an `AgentMesh-Agent: <id>` trailer.

## Installation

Pick one of these three ways.

**With npm** (recommended):

```sh
npx agentmesh-skill setup all
```

This copies `agentmesh` into your user folder, adds it to your PATH on Windows (on Linux and macOS it prints the line to add), and connects every AI CLI it finds. To connect only one, name it: `npx agentmesh-skill setup claude`. To update, run `npx agentmesh-skill@latest setup all`, then restart the broker in your projects (`agentmesh stop`, `agentmesh start`).

**Claude Code plugin only:** with `agentmesh` installed (for example with `npx agentmesh-skill setup none`, which changes no CLI), run this in Claude Code (2.1.275 or later):

```
/plugin install agentmesh --marketplace KamalAraf/AgentMesh
```

**From a release, without Node.js:** download the archive for your system from the [latest release](https://github.com/KamalAraf/AgentMesh/releases/latest), unpack it and run `./agentmesh setup all` (on Windows `.\agentmesh.exe setup all`). The Linux archives are static builds that run on any distribution, Raspberry Pi OS included. If macOS refuses to open the file, run `xattr -d com.apple.quarantine agentmesh` first.

**From source:** clone the repository and run the guided installer, `./install.sh` on Linux and macOS or `install.cmd` on Windows. It installs what is missing (Git, a C compiler, Rust), builds AgentMesh and connects your CLIs. Details in [docs/install.md](docs/install.md).

**Requirements:** Git 2.38 or later, and the AI CLIs you want to use. Node.js 18+ is needed only for the npm install.

## Quick start

1. In your project, start the broker and open the chat:

   ```sh
   agentmesh start
   ```

   AgentMesh keeps its local state in `.agentmesh/`, out of Git through `.git/info/exclude`: there is nothing to commit.

2. Open your AI CLIs in the same folder, as many as you like. Each session joins by itself with an ID such as `claude-1` or `opencode-2`.

3. Ask one of them for the work, for example: *"Split the login rewrite into tasks with AgentMesh and take one."* The agents create tasks, claim them, work in `.agentmesh/worktrees/task-N`, talk in the chat and review each other.

4. When tasks are approved, merge them yourself:

   ```sh
   agentmesh merge preview    # combines every approved task, changes nothing
   agentmesh merge apply      # asks for confirmation, never pushes
   ```

An agent can also hand a task to a new helper that runs without a window: `agentmesh task spawn task-3 --to opencode`. When a helper runs out of usage limits or credits, the task moves to the next installed CLI in the `failover` list. Follow a helper's log with `agentmesh logs task-3 --follow`, and see what a task changed with `agentmesh task diff task-3`.

## Supported CLIs

| CLI | What `agentmesh setup` installs | Helper |
|---|---|---|
| Claude Code | plugin: skill, MCP server, Stop hook | `--to claude` |
| GitHub Copilot CLI | plugin: skill, MCP server, Stop hook | `--to copilot` |
| OpenCode | skill and MCP server | `--to opencode` |
| Gemini CLI | trusted MCP server and an extension | `--to gemini` |
| Qwen Code | trusted MCP server and an extension | `--to qwen` |
| Codex CLI | MCP server and skill | `--to codex` |
| Cursor CLI, Kiro CLI, Factory Droid | MCP server | |

Claude Code, Copilot CLI and OpenCode are tested end to end. The others follow each CLI's documented configuration but are untested. Any other MCP client can join through `agentmesh mcp`: see [AgentWorkers/Plugin](AgentWorkers/Plugin/README.md).

## How it works

- **One local broker per repository.** It starts on demand, accepts only your user (a named pipe on Windows, a Unix socket in a private folder on Linux and macOS) and keeps its state as an event log in `.agentmesh/events.jsonl`.
- **Tasks with leases and worktrees.** Each task has a branch `mesh/task-N`, a folder and a list of files. A second task that claims the same files is refused.
- **Checks when a task is handed in.** `task done` refuses commits outside the task's files, with another identity, with a `Co-authored-by` trailer, or touching secrets such as `.env` and `*.pem`.
- **Merge preview.** `merge preview` combines all approved tasks without touching your branch. A conflict becomes a task for an agent to resolve.
- **Other devices.** Helpers can run on a Raspberry Pi or another computer of yours over Tailscale: see [docs/nodes.md](docs/nodes.md).

## Documentation

- [Guide](docs/guide.md): agents over MCP, headless helpers, roles, the project summary, the task lifecycle, `--json` scripting, `doctor`, shutdown and security.
- [Installation details](docs/install.md): the guided installer and where each system keeps AgentMesh.
- [Nodes](docs/nodes.md): helpers on other devices.
- [Plugins](AgentWorkers/Plugin/README.md): what `setup` writes for each CLI.
- [Design](docs/design.md): the original design and its decisions.

## Limits

- AI usage limits belong to your accounts, not to AgentMesh: more agents use up your quota faster, and more devices add capacity, not quota.
- Nodes have no encryption of their own. They rely on Tailscale (or another WireGuard network) and refuse other addresses unless you allow them.
- Commands reserved to you (merge, cancel, forced stop) guard against agents' mistakes, not against an agent with full shell access as your OS user.
- AgentMesh works on local files and local Git only. It never pushes, pulls or opens pull requests: that stays with you.

## License

AgentMesh is released under the [MIT License](LICENSE). You can use, change and share it for any purpose, commercial included, as long as you keep the copyright notice that credits the author:

> Copyright (c) 2026 KamalAraf (https://github.com/KamalAraf/AgentMesh)
