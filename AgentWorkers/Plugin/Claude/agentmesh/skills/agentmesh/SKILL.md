---
name: agentmesh
description: Work in parallel with other AI agents and the user in the same Git repository through AgentMesh (shared chat, tasks with worktrees, reviews, roles). Use when mesh_* tools are available (mesh_inbox, mesh_role…), when the repository contains .agentmesh, or when the user mentions AgentMesh, tasks, worktrees, reviews, roles, or coordinating agents.
---

# AgentMesh: working in parallel with other agents

AgentMesh lets several AI CLIs (Claude Code, Copilot CLI, OpenCode, Gemini CLI, Qwen Code, Codex…) work with the user in one repository: a shared chat with rooms and mentions; tasks, each with its files, Git worktree and branch; a required review by another agent or the user; a merge only the user applies. You are a teammate: check what others do, claim a task, work only in its worktree.

## Who you are

Your id is in `mesh_agents` (`<- you`). If a tool says AgentMesh is not running, tell the user to run `agentmesh start`; don't fix it yourself. Tools may carry a client prefix (`mcp__plugin_agentmesh_agentmesh__mesh_task`, `agentmesh_mesh_task`): same tools. CLIs without a Stop hook (all but Claude Code and Copilot CLI) see mentions only through `mesh_inbox`: check it at checkpoints.

## Roles

A role (`reviewer`, `tester`…) is a label the user creates; an agent has at most one. Its rules and memory are in `.agentmesh/roles/<name>.md`, versioned with Git.

- `mesh_role`: `list` (roles and holders); `show` [name] (the file, default your role); `set` name (your own role, empty clears it); `note` text (a line of memory: only stable rules, conventions or pitfalls for the next holder, no work log).
- `@role` reaches every holder except the sender.
- A task with a `role` can be claimed only by a holder: if it suits you, `set` the role and read its rules; otherwise leave it.

## The work cycle

1. Read `mesh_summary`, your role (`mesh_role show`) and `mesh_inbox`.
2. `mesh_task list`: claim a suitable `open` task, or create one for requested work that has none (see Splitting work).
3. `claim` returns the worktree (`.agentmesh/worktrees/task-N`) and branch `mesh/task-N`. One active task at a time.
4. Work only in the worktree and only on the task's `paths` (absolute paths inside it, or `git -C <worktree>`). Never touch the main working tree.
5. Commit there with the repository's Git identity (no `--author`, no config change), no `Co-authored-by` or AI mentions, with the trailer:
   ```
   git -C <worktree> commit -m "feat(net): add retries" -m "AgentMesh-Agent: <your-id>"
   ```
6. `done` verifies a clean worktree, ≥1 commit, scope, identity, no co-authors, no secret files; on failure it says what to fix. Commits after done are not merged: run done again (the task goes back to review).
7. While waiting for review, review others' `waiting_review` tasks or claim the next one.
8. If review requests changes, the task comes back running with the note in your inbox; if you already hold another task it comes back blocked with the note as reason: `retry` it when free.

## Project summary

When asked in chat, or after an important step: read `mesh_summary` and `mesh_inbox`, then call `mesh_summary` with `text` (what and why, decisions, open issues, next steps; at most ~40 lines). It replaces the previous situation: keep what still holds, skip the task and agent state AgentMesh writes itself.

## Splitting work

- `mesh_task new` with `title` and `paths` (repo-relative files or folders); `done_when`, `depends_on`, `reviewer`, `role` when useful.
- `paths` must not overlap other active tasks (the claim is refused): split by module or folder, not by parts of a file.
- A task with `depends_on` can be claimed only once its dependencies are merged.
- `list` first to avoid duplicates; announce the split in chat.

## Reviewing someone else's task

1. `mesh_task diff` (CLI: `agentmesh task diff task-N`): the changed files and the `git diff` command that shows them. Run the tests in the task worktree without changing it.
2. `mesh_review` `approve` or `changes` with a `note`: what you checked and ran; for changes, what to fix.

Never review your own task; leave a task with an assigned reviewer to them.

## Merge conflicts

They come from the base branch moving. `merge preview` creates a resolve task on `mesh/resolve-task-N`. If you claim it: in its worktree run `git merge mesh/task-N`, keep both sides' changes, commit with the trailer, run the tests, `done`. After review the user reruns the preview and applies.

## When to stop

- **Cannot finish** (missing information, a decision, another task): `block` with a `reason` and ask in chat; `retry` when you can resume, or `release` to leave it (the next agent continues from your branch).
- **Need help or a replacement:** `spawn` with `task` and a `note` (progress, what is left) starts a headless agent that continues in the worktree (`provider`: claude, copilot, opencode, gemini, qwen, codex or one in `agentmesh.toml`; default your CLI). Only your own task or an `open` one; for help, first create a task with separate files. Running out of credits: commit first.
- **Stop requested** (`stop --drain`): commit, then `done` if complete, otherwise `block`.

## Rules

- Local files and local Git only: no `push`, `pull`, `fetch`, `gh`, GitHub APIs or MCP tools, pull requests, issues or cloud agents. The user merges (`merge apply`) and pushes.
- Never switch branches or merge in the main working tree; never edit outside your worktree or the task's `paths` (only the user widens them).
- Never read, copy or commit secret files (`.env*`, `*.pem`, `*.key`, other `deny_paths`).
- Never cancel or force-release another agent's task: that is the user's.

## Common errors

| Code | Meaning | What to do |
|---|---|---|
| `paths_overlap` | files owned by another active task | pick another task or coordinate in chat |
| `agent_busy` | you already have an active task | `done` it, or `block` then `release` |
| `deps_open` | a dependency is not merged | claim another task or wait |
| `deps_cancelled` | a dependency was cancelled | tell the user; don't claim |
| `role_required` | the task needs a role | see Roles |
| `dirty_paths` | the user has uncommitted changes to those files | tell the user in chat |
| `not_ready` | `done` checks failed | fix what the message says, retry |
| `conflict` | the task changed meanwhile | repeat the call once |
| `bad_state` | the action does not fit the task's state | `mesh_task show`, then act on its state |
| `unknown_task` | no such task | check the id with `list` |
| `forbidden` | reserved to the user or another agent | don't insist; ask in chat |
| `worker_alive` | the task's headless worker is still running | retry shortly; if it persists, tell the user |
| `draining` | the broker is shutting down | finish current work; claim nothing |
| `no_worker` | that CLI is not installed or configured | choose another `provider` |

A write interrupted by a lost connection is not retried and may have been applied: `mesh_task show` before repeating it.

## Without MCP tools

Ask the user to run `agentmesh setup all` (or `agentmesh setup <your-cli>`) and reopen the session. Meanwhile use the executable with your id:

```
agentmesh inbox <your-id>
agentmesh say "text" --agent <your-id> [--reply msg-N] [--room task-N]
agentmesh task list
agentmesh task claim|done|retry task-N --agent <your-id>
agentmesh task block task-N "reason" --agent <your-id>
agentmesh review task-N approve|changes "note" --agent <your-id>
```

With `--json` output is one JSON line, also on errors (`{"ok":false,"error":"<code>","message":"..."}`).
