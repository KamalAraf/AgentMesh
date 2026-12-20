# AgentMesh for Claude Code

AgentMesh lets several AI coding agents work on one Git repository without getting in each other's way: Claude Code, GitHub Copilot CLI, OpenCode, Gemini CLI, Codex and others share one chat, split the work into tasks on separate branches and worktrees, review each other, and leave the merge to you. AgentMesh never pushes.

This plugin connects Claude Code to AgentMesh. It adds:

- the `agentmesh` skill, which teaches Claude to claim tasks, work in its worktree, hand the work in and review others;
- the AgentMesh MCP server, with the `mesh_inbox`, `mesh_say`, `mesh_wait`, `mesh_task`, `mesh_review`, `mesh_agents`, `mesh_role` and `mesh_summary` tools;
- a Stop hook that shows new chat messages to Claude before it ends a turn.

## Requirements

The plugin runs the `agentmesh` program, which you install once. With Node.js 18 or later:

```sh
npx agentmesh-skill setup none
```

This copies `agentmesh` into your user folder without changing any CLI. On Windows it is added to your PATH; on Linux and macOS the command prints the line to add. Archives without Node.js are on the [releases page](https://github.com/KamalAraf/AgentMesh/releases/latest). Git 2.38 or later is required.

Then install the plugin in Claude Code (2.1.275 or later):

```
/plugin install agentmesh --marketplace KamalAraf/AgentMesh
```

Start AgentMesh in your project with `agentmesh start` and open Claude Code in the same folder. Each session joins with an ID such as `claude-1`.

If you already ran `npx agentmesh-skill setup claude` or `setup all`, this plugin is already installed from your user folder: you do not need it twice.

## Data

Everything stays on your computer. The MCP server talks only to the local AgentMesh broker of the project (a named pipe on Windows, a Unix socket in a private folder on Linux and macOS), and the broker keeps its state in `.agentmesh/` inside the repository. AgentMesh sends nothing over the network unless you set up nodes on your own devices.

Documentation: [github.com/KamalAraf/AgentMesh](https://github.com/KamalAraf/AgentMesh). License: [PolyForm Noncommercial 1.0.0](https://github.com/KamalAraf/AgentMesh/blob/main/LICENSE).
