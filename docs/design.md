# Plan: AgentMesh

This is the original design document, written for the first Windows-only version. Linux and macOS support and nodes came later: see the [README](../README.md) and [nodes.md](nodes.md).

## Goal

A single `AgentMesh.exe` executable that lets Claude Code, GitHub Copilot CLI, OpenCode (and other CLI agents) communicate and work together on a local repository through shared chat.

AgentMesh is a **post office with a ledger**: an on-demand local broker that stores messages, tasks, and state, and delivers them to agents. It does not run models, plan, or decide who is right. All intelligence (planning, splitting, implementing, reviewing) remains with the agents; the broker only applies deterministic rules.

Requirements:

- lightweight: idle broker `<= 20 MiB` private bytes, each `mcp` bridge `<= 5 MiB`, broker + 3 bridges `<= 35 MiB` in total (AI process memory is excluded and measured separately); no busy-loop or polling (measured: average CPU < 0.1% over 10 minutes idle with 3 clients connected)
- command line only, Windows first, fully local (no network ports, no cloud)
- peer agents: no permanent master, only temporary roles (worker, reviewer, integrator)
- isolated parallel work in Git worktrees
- transparent: every message, delivery, and critical action is in the log
- honest: never claims "read" or "completed" without evidence

MVP non-goals: Linux/macOS, remote agents, multi-agent voting/consensus, automatic DAGs, full-screen TUI, private messages, automatic commits/pushes to the base branch.

## Design principles

1. **The broker does not decide.** An agent or the user proposes assignments, plans, and reviews; the broker validates transitions and records them.
2. **One log is the source of truth.** `events.jsonl` is append-only; everything else (inbox, cursors, task state) is derived or a reconstructable snapshot.
3. **One envelope.** Chat messages, tasks, and system events use the same schema.
4. **No magical push to the model.** An LLM reads only when it has a turn: through an MCP tool, a new headless process, or a client hook. The broker queues; it does not interrupt.
5. **Few commands, one syntax.** `AgentMesh.exe <verb> [arguments]`, with `@agent-id` mentions in text.
6. **Safe defaults.** No autostart, no interrupts, and no merge to the base branch without human confirmation.
7. **Everything is in the user's name.** Every action visible outside AgentMesh (commits, merges, tags, and, when added, pushes, pull requests, and GitHub comments) uses **only** the user's Git identity and credentials. No bot accounts, AI co-authors, or per-agent identities. Inside AgentMesh, each message retains its `agent_id` (`claude-1`, `copilot-1`) for routing mentions and identifying who said what. In Git history, the agent appears only in the `AgentMesh-Agent: <agent-id>` trailer, never as the author.

## User experience

```text
AgentMesh.exe start [--background]     # starts the broker (singleton) and opens the chat; --background returns to the prompt
AgentMesh.exe stop [--drain [--timeout 10m]|--force]   # no options: refuses if tasks are running; --drain waits for them; --force interrupts them
AgentMesh.exe status [--json]          # broker, agents, tasks, queued messages
AgentMesh.exe chat                     # attaches the line-mode chat to the running broker
AgentMesh.exe say "text @claude-1"     # posts to #general (or --room task-101, --reply msg-402)
AgentMesh.exe inbox [agent-id] [--unread]
AgentMesh.exe agents                   # id, mode, state, capabilities, last presented/replied
AgentMesh.exe add <agent-id> --provider claude|copilot|opencode   # the worker is configured in agentmesh.toml (argv)
AgentMesh.exe task new|list|show|claim|done|block|retry|release|cancel ...
AgentMesh.exe review <task-id> approve|changes "<note>"
AgentMesh.exe merge preview|apply
AgentMesh.exe mcp --agent <agent-id>   # stdio MCP server: launched by the AI clients, not the user
AgentMesh.exe instructions --agent <id>  # agent rules and MCP setup commands
```

- `start` is idempotent: if the broker is already running it just attaches. There is no separate `join`.
- Closing the chat (Ctrl+C) detaches the client; the broker keeps running until `stop`.
- If the broker is down, `say`/`inbox`/`status` fail with `server_offline` and do **not** start it.
- In chat, free text goes to `#general`; commands start with `/`, for example `/task new ...` and `/agents`.
- Mentions are only exact `@agent-id`s (`claude-1`) and `@all`. An alias like `@claude` is accepted only if it identifies a single agent; otherwise sending is refused and the options are shown.

## Architecture

```text
 user terminal  ───┐                         ┌─ Claude Code ── AgentMesh.exe mcp --agent claude-1
 (chat / say / …)  ├── named pipe ── broker ─┼─ OpenCode    ── AgentMesh.exe mcp --agent opencode-1
                   │   (user ACL)    │       └─ headless worker (copilot -p …) started on demand
                   │                 └── .agentmesh/events.jsonl + state.json
```

One binary provides every role: `start` runs the broker, `chat`/`say`/`status` are one-shot or interactive clients, `mcp` is the stdio↔pipe bridge for AI clients.

### Broker

- Singleton per repository: the named pipe `\\.\pipe\agentmesh-<repo-id>` created with `FILE_FLAG_FIRST_PIPE_INSTANCE` acts as the lock. No lock files or separate mutexes are needed.
- `repo-id`: hash of `git rev-parse --path-format=absolute --git-common-dir`, passed through `std::fs::canonicalize` (which resolves junctions and symlinks) and lowercased. The *common dir* is used instead of `--show-toplevel`, so subfolders, path aliases, and **agent worktrees** all point to the same broker and the same `.agentmesh/` of the main repository. Outside a git repository, `start` refuses.
- `start --background` relaunches itself with `DETACHED_PROCESS | CREATE_NO_WINDOW`, then prints PID and state.
- Blocking I/O, one thread per client (at most ~10 clients), plus one thread that writes the log. No tokio, no polling timers. Timeouts (TTL, task expiry) are computed on the next event or by a single thread that sleeps until the nearest deadline.
- RAM holds only the agent registry, open tasks, cursors, and a bounded queue per client. History stays on disk and is read in pages.
- Byte limits: a frame is at most 64 KiB (chat text ≤ 32 KiB); a `mesh_inbox`/`inbox` response is at most 256 KiB in total. At the byte limit the response ends with `more: true`, as with the message-count limit. The bridge forwards line by line without buffering. Diffs and large files travel as paths or hashes, never as content.
- Backpressure: a client that does not drain its queue is disconnected and resumes from its cursor.

### Dependencies

`serde`, `serde_json`, and `windows-sys` (named pipes, ACLs, detached processes, Job Objects, console, and `BCryptGenRandom` for tokens). `toml` is added only with the worker config (phase 5). No frameworks, ORMs, MCP SDKs, or async runtimes. The MCP protocol (JSON-RPC over stdio) is hand-written with serde_json: `initialize` and `notifications/initialized`, `ping`, `tools/list`, `tools/call`, handling of `notifications/cancelled`, and standard JSON-RPC errors. Phase 0 checks this subset against the real clients. If it is not enough, the SDK is considered. `Cargo.lock` is versioned.

Alternative to evaluate in phase 0: the `interprocess` crate instead of `windows-sys` for named pipes. Adopted only if it really reduces code without growing the binary too much.

### Modules

```text
src/
  main.rs          # modules and main() only
  cli/             # command-line interface
    mod.rs         #   arguments, dispatch, exit codes
    broker.rs      #   start (detached broker) / stop / status
    messages.rs    #   say / inbox (also the Stop hook) / agents / add
    tasks.rs       #   task new|list|show|claim|done|block|retry|release|cancel
    setup.rs       #   instructions
  broker/          # the server
    mod.rs         #   state, startup, replay, connection loop, op dispatch
    admin.rs       #   hello / agents / status / add / stop (including drain)
    messages.rs    #   say / inbox (long-poll)
    tasks.rs       #   task transitions and leases
  model.rs         # envelope, mentions, hop, per-agent stream (pure logic)
  task.rs          # task model, path rules, worktree git operations
  log.rs           # events.jsonl append/replay with a sparse index
  win.rs           # named pipe + ACL, random, local time, console
  repo.rs          # repository identity, git checks, and .gitignore
  client.rs        # pipe request/response client
  mcp.rs           # stdio <-> pipe MCP bridge
  chat.rs          # line-mode chat (ANSI) and event rendering
  worker.rs        # (phase 5) headless workers and Job Objects
```

`model.rs` and the path rules in `task.rs` do no I/O: unit tests concentrate there. The broker applies transitions under a single lock and calls git only outside the lock.

## Protocol

Pipe and disk use NDJSON: one JSON line per frame. Every frame has `v` (protocol version). There is **a single envelope**:

```json
{
  "v": 1,
  "seq": 1042,
  "id": "msg-1042",
  "ts": "2026-12-09T08:46:39Z",
  "kind": "chat",
  "room": "general",
  "from": "copilot-1",
  "to": ["claude-1"],
  "reply_to": "msg-1030",
  "task": "task-7",
  "hop": 1,
  "body": { "text": "@claude-1 I found a conflict in the API contract" }
}
```

- `seq`/`id` are assigned by the broker, monotonic per session. `id = "msg-<seq>"`: no UUIDs.
- The client may send `client_ref` for idempotency: a resend with the same (`from`, `client_ref`) pair in the same session returns the same `id`. The same `client_ref` from different senders never conflicts. The dedup map lives in the snapshot and starts empty with a new session.
- Empty `to` means "publish only": everyone can read the message but it wakes nobody.
- `hop` = `hop` of the message being replied to + 1. Beyond `max_hops` (default 6) the broker accepts the message but does not deliver it to agents, and warns the user (anti ping-pong).

`kind` (closed list, extensible with a new version):

```text
chat           free message (with or without mentions)
task           task creation or state change (body: task_id, from_state, to_state, note)
review         review outcome (approve | changes)
merge          merge preview or outcome
receipt        delivery receipt (delivered | presented) for a message
agent          connected, disconnected, capabilities, state
system         errors, warnings, start/stop
```

### Delivery states (per recipient)

```text
queued     stored in the log; the recipient has not received it yet
delivered  the bridge or worker received it from the broker (transport ACK)
presented  the text was put into the AI context: a mesh_inbox/mesh_wait result returned to the model, or a prompt passed to the worker
replied    a message with reply_to pointing at this one exists: the only proof the AI processed it
expired    TTL elapsed without a reply (only for messages with a TTL; chat does not expire)
```

`accepted` is not a state: it is the synchronous answer to the sender (`{ok, id, seq}`) and only means "persisted". There is no `read` state: `presented` proves the text was shown to the model, not that the model read or understood it. An agent that wants to acknowledge without answering on the merits replies with a short `reply_to` ("on it"). The UI shows `presented` and `replied` with these words, with no "read" icons. Task states are separate and must not be mixed with these.

### Delivery and resumption

- **Stream and cursor.** Each agent has **a single stream**: the events, in global `seq` order, of the rooms it is subscribed to (from each room's `joined_seq` on), plus every message that has it in `to`, even from rooms it is not subscribed to. The broker keeps **one cursor per agent**: the last acknowledged `seq` of its stream. There are no per-room cursors.
- The cursor advances only on explicit acknowledgement: `ack <seq>` for chat and workers, a `mesh_inbox` call for the MCP bridge. The bridge keeps no queue of its own: it asks the broker for the stream after the cursor. On reconnect it resumes from `cursor + 1` (at-least-once).
- **New subscription** to a room (for example to a newly assigned task): the broker sets `joined_seq` and puts a `system` event in the stream, "subscribed to #task-7, N earlier messages", with a pointer to the history. Earlier messages are not skipped: they were never "new" for that agent, and are read with `mesh_inbox(room=task-7, before_seq=...)`. After leaving a room nothing more arrives from it, except direct mentions.
- Bridge-side dedup on `id`: a retransmitted frame is not presented to the model again.
- **Queue-while-busy** by default: the broker never interrupts a turn. Interrupts are outside the MVP.
- `@all` creates one delivery per agent, limited by `max_fanout` (default 5). An agent is never woken by its own messages.

## Agent integration

There are two modes, declared per agent and shown in `agents`:

### 1. MCP (primary mode): the agent already open for the user

"Copilot" in this plan always means **GitHub Copilot CLI** (not the IDE extension). Claude Code, Copilot CLI, and OpenCode declare support for local stdio MCP servers: phase 0 checks each one, and a provider without support remains a headless worker only. The user registers the bridge once, for example:

```powershell
claude mcp add agentmesh -- AgentMesh.exe mcp --agent claude-1
```

For Copilot CLI and OpenCode the equivalent configuration goes in their MCP config files. The exact syntax is checked in phase 0 on the installed version.

Exposed tools (few, with clear descriptions):

```text
mesh_inbox(room?, before_seq?, limit=50)  (also capped at 256 KiB per response) no arguments: every new message after my cursor in my subscribed rooms; marks presented and advances the cursor. With room/before_seq: older history, cursor untouched
mesh_say(text, room?, reply_to?)          posts; @mentions in the text become recipients
mesh_wait(timeout_s=30, max 120)          blocks until a new message for me or the timeout
mesh_agents()                             who is there and in what state
mesh_task(action, ...)                    new | list | claim | done | block | retry | release | cancel (cancel only with the task.cancel permission)
mesh_review(task_id, verdict, note)
```

**Reading the public chat.** Every agent is subscribed to `general` and, automatically, to the rooms of the tasks it is assignee or reviewer of. `mesh_inbox` reads its stream from the single cursor (see *Stream and cursor*) and returns **all** new messages of those rooms, not just mentions: an agent sees the whole public flow, including what is not addressed to it. Order is by `seq`, with mentions marked `"to_me": true`. If new messages exceed `limit`, the response includes `"more": true` and the agent's cursor advances only to the last returned message, so nothing is skipped. `presented` is recorded only for explicit recipients; for the others only the cursor advances.

**Agent rules.** The rules (check `mesh_inbox` at the start and at checkpoints, reply with `reply_to`, do not use `@all` without reason, do not reply to yourself, work only in your own worktree, `task block` before stopping) live in three places:
1. in the **tool descriptions**, which clients always show to the model;
2. in the MCP server `instructions` field, which not every client passes to the model (phase 0 checks which do);
3. in `AgentMesh.exe instructions --agent <id>`, which prints the same text to paste into `CLAUDE.md` or `AGENTS.md` for clients that ignore `instructions`.

The limit must be stated explicitly: **this is not a real-time push chat**. The model reads only when it has a turn and calls a tool. If the agent is idle, the message stays `queued` or `delivered` and the chat shows that to the user.

`mesh_wait` is cheap for the broker, but it holds the model's turn while it waits, and some clients have their own tool timeout. Use it only when the agent is really waiting for an answer, with a short timeout; if the client cancels the call (`notifications/cancelled`) it ends at once.

**Optional wake-up (Claude Code):** a `Stop` hook can run `AgentMesh.exe inbox claude-1 --unread --hook`. If there are mentions, the hook blocks the end of the turn and passes the text as the reason, so the agent continues and replies. It is opt-in and checked in phase 0. Other providers get the same only if they offer an equivalent mechanism.

### 2. Headless workers: AgentMesh starts a process per task

Autonomous work uses the CLIs' non-interactive modes (`claude -p`, `copilot -p`, `opencode run`; exact flags checked in phase 0):

```toml
[agents.copilot-1]
provider = "copilot"
worker = ["copilot", "-s"]                 # argv, never a shell string; the prompt comes from stdin
allow_tools = ["shell(git:*)", "write"]   # translated into the provider's allow-list flags; never "allow all"
cwd = "{worktree}"
timeout = "20m"
```

**Safe launch.** `worker` is an argv array. AgentMesh starts it with `std::process::Command`, without a shell, and substitutes placeholders **per argument**. The prompt is never concatenated into a command line: it always goes through stdin, which phase 0 verified on all three CLIs. Quotes and metacharacters in the text are therefore harmless, and the ~32K-character Windows command-line limit is avoided. CLIs installed via npm on Windows are often `.cmd` shims, which `cmd.exe` interprets: phase 0 resolves the real executable (`node <script>` or `.exe`). Even if only the shim remains, no user or agent text goes into the arguments, because the prompt travels on stdin.

**Process tree.** Each worker is started suspended (`CREATE_SUSPENDED`), assigned to a dedicated **Job Object** with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, and only then resumed, so the child processes it spawns (shells, `node`, tools) also stay in the job. To end it (timeout, `task cancel`, `stop --force`) `TerminateJobObject` closes the whole tree. Before `task retry` or releasing the lease, the broker checks with `QueryInformationJobObject` that the job has 0 active processes; otherwise it retries termination and, if that fails, leaves the task `blocked` with the list of surviving PIDs. If the broker crashes, closing the job handle ends the workers: no orphan process keeps writing to the worktree.

The worker starts with the minimum permissions declared in `allow_tools`. Provider flags (allow-list, approval mode) are checked in phase 0. "Allow everything" modes (`--allow-all-tools`, `--dangerously-skip-permissions`, and similar) are never the default: the user enables them for a single agent, and `agents` highlights them. If the provider asks for an approval that never comes in headless mode, the task goes to `blocked` with the reason.

- The worker starts only on an explicit `task claim` or with `auto_start = true` for that agent (default `false`).
- The prompt contains the task, the completion criterion, the worktree, and the thread's unread messages. Delivery counts as `presented`.
- The final output (stdout) is posted as `chat` in the task thread, and stderr goes to a log file. The task moves to `waiting_review` **only** if the process exits with code 0 *and* the branch has at least one commit after `fork_point`. Otherwise it moves to `blocked`, with the reason.
- A headless worker is a new conversation: it never attaches to an already open interactive session.

Provider-specific adapters are just config lines (command, flags, output parsing), not separate modules, until more is really needed.

## Tasks, worktrees, review, and merge

### Tasks

Fields: `id`, `title`, `done_when` (completion criterion), `paths` (allowed files and directories), `depends_on`, `assignee`, `reviewer`, `state`, `branch`, `fork_point` (the commit the task branch started from, set when the branch is created and never changed: for a normal task it is the `<base>` commit at the first claim, for a `resolve` task it is `P(i-1)`).

```text
open -> claimed -> running -> waiting_review -> approved -> merged
  ^                  ^   |         |
  |                  |   |         +-- changes --> running
  |                  |   v
  +--- release ---- blocked
                     (retry: same assignee)
any non-terminal state -> cancelled
```

| Transition | Who |
|---|---|
| `new` → `open` | the user or any agent (typically a "planner" agent splitting the goal) |
| `open` → `claimed` | an agent, or the user on an agent's behalf; the broker checks that `depends_on` are complete, the agent is free (max 1 active task), and `paths` do not overlap active tasks |
| `claimed` → `running` | the broker, after creating worktree and branch |
| `running` → `waiting_review` | the assignee (`task done`), with at least one commit on the branch after `fork_point` and a passed scope check |
| `waiting_review` → `approved` / `running` | a reviewer **other than** the assignee |
| `approved` → `merged` | `merge apply`, with user confirmation |
| `running` → `blocked` | the assignee (`task block "reason"`, also to stop at a checkpoint) or the broker (timeout, worker error, forced stop) |
| `blocked` → `running` | the assignee or the user (`task retry`): **same** assignee, **same** worktree and branch; only if the worker's Job Object has 0 processes |
| `blocked` → `open` | the assignee (`task release`): the broker only checks that any worker's Job Object has 0 processes, since the agent itself declares it has stopped. Or the user (`task release --force`), with the same checks as the next row. In both cases the lease is freed and `assignee` cleared, while `branch`, `fork_point`, and worktree **stay** on the task |
| `claimed` / `running` / `blocked` → `open` | **the user only**, with `task release --force` (an agent in `running` must first `task block`). The checks are **identical for all three states**, because a `blocked` task too may have an MCP agent still writing. In order: (1) if there is a managed worker, `TerminateJobObject` and a check that the job has 0 processes, otherwise refuse; (2) if the assignee has a connected MCP bridge, the CLI says so and asks for explicit confirmation ("claude-1 is still connected: confirm it has stopped?"); (3) show the uncommitted changes in the worktree. After release the broker sends the former assignee a system message ("task-7 is no longer yours, do not write to the worktree") and records the event with the user's confirmation |
| `open` → `claimed` (reassignment) | like a normal claim. If the task already has a `branch`, the new assignee takes over that worktree and branch, with the previous commits; no new one is created |
| → `cancelled` | the user |

**Worktree lease.** A `claimed`/`running`/`blocked` task belongs to its assignee, who holds the *lease*: no other agent can claim that task or write to its worktree, even if the broker moved it to `blocked` (timeout, `stop --force`). An external MCP agent might in fact still be working without the broker knowing. Reassigning to another agent first requires freeing the lease: the assignee confirms it has stopped (`task release`), or the user takes responsibility (`task release --force`). The task goes back to `open` and anyone can claim it (`task claim task-7 --agent other`). `claim` is never allowed directly from `blocked`: the sequence is always `release` → `open` → `claim`. The worktree stays as it is, with the previous assignee's uncommitted changes, and the new assignee starts from there.

`claim` is atomic in the broker: two simultaneous claims → one wins, the other gets an error. The broker never picks the assignee. The "plan" is just a set of tasks with `depends_on`, created by an agent or the user; the broker does not generate DAGs.

### Worktrees

- Base branch: on the first `start` the broker detects the current branch (it does not assume `main`) and saves it in `state.json` as `base`; it can be changed with `--base <branch>`. In this section `<base>` means that branch.
- **Dirty working tree.** `start` runs `git status --porcelain` and, if there are uncommitted changes, warns and lists them: worktrees start from the `<base>` commit and those changes will not be visible to agents. On `claim`, if uncommitted changes touch the task's `paths`, the claim is refused until the user commits or sets them aside; if they touch other files, the claim proceeds with a warning.
- First `claim` → `git worktree add .agentmesh/worktrees/task-7 -b mesh/task-7 <base>`, and `fork_point` = the resolved `<base>` commit at that moment. A later claim, after a release, or a `retry` reuses the existing worktree; if it was deleted by hand, they recreate it from the `mesh/task-7` branch, never from `<base>`.
- The agent works and **commits on its own branch**: this is allowed and required. Commits to `<base>` and pushes are forbidden.
- **Commit identity:** all commits, both the agents' in worktrees and AgentMesh's merges, are in the user's name, with the `user.name`/`user.email` configured in the repository. AgentMesh does not set `GIT_AUTHOR_*`/`GIT_COMMITTER_*` and adds no AI co-authors. The worktree has no git config of its own, so it inherits the repo's. The agent that wrote the commit is named only in the `AgentMesh-Agent: <agent-id>` trailer, which the instructions ask it to add. Some CLIs add co-author trailers by themselves (for example Claude Code's `Co-Authored-By`): phase 0 checks how to turn them off for each provider, and `agentmesh.toml` documents it.
- Out of scope: on `task done` the broker compares `git diff --name-only <fork_point> mesh/task-7` with `paths`. It uses the task's `fork_point` and not `<base>`: so a `resolve` task, which starts from `P(i-1)`, is not charged with the files of already integrated tasks, and a `<base>` that moved meanwhile does not change the result. For a `resolve` task, `paths` is that of the conflicting task `task-N`: the conflicting files are necessarily there, because `task-N` changed them and passed the check itself. If a file is out of scope, the task stays `running` with a warning, or moves to `blocked` if the policy is `strict`.
- Worktree cleanup happens only after `merged` or `cancelled`, and only if there are no uncommitted changes.

### Review and merge

- `task done` automatically creates a review request to the named reviewer, or posts "reviewer needed" in `#task-7`: the reviewer becomes the first agent, other than the assignee, that sends `review`/`mesh_review` on that task; later reviews from other agents are refused. The review holds the outcome, a note, and the tests run.
- `merge preview` simulates **cumulative integration**, not each task alone. Order: topological on `depends_on`, ties broken by task id (deterministic). It starts from `P0 = <base>` and, for each approved task, computes `T = git merge-tree --write-tree P(i-1) mesh/task-N` and then `P(i) = git commit-tree T -p P(i-1) -p mesh/task-N -m "mesh: merge task-N"`. Each step therefore sees all previous merges, and two branches that are clean against the base but conflict with each other are caught. Only git objects are written, with no worktree or checkout. Merge commits use the git identity already configured in the repository (`user.name`/`user.email`, like a `git merge` by the user). If it is missing, `merge preview` stops with a clear error: AgentMesh does not invent an identity. Every message carries the `AgentMesh-Task: task-N` and `Reviewed-by: <agent-id>` trailers, showing who implemented and who approved. The final result goes into the `refs/agentmesh/preview` ref, together with the `<base>` commit it started from. Optional: `merge preview --test` creates a temporary worktree on the preview commit, runs the configured test command, and then removes it.
- Every `merge preview` **first deletes** `refs/agentmesh/preview` (and its metadata in `state.json`), so a failed or interrupted preview never leaves an earlier result applicable. The ref is rewritten only if the whole simulation is clean.
- On conflict the simulation stops at the first conflicting task and shows it along with the tasks already integrated before it. The last clean commit `P(i-1)` is pinned by immediately creating the `mesh/resolve-task-N` branch on it (a real branch, surviving restarts and garbage collection), and at the same time the `resolve` task is created with that branch, `fork_point = P(i-1)`, and `paths` equal to those of `task-N`. In its worktree the agent merges `mesh/task-N` and resolves. If `P(i-1)` is still `<base>` (conflict on the first task), the branch starts from `<base>`. Once approved, `resolve` takes task-N's place in the order; when `merge apply` merges it, task-N also moves to `merged`, and if the resolve is cancelled task-N goes back to `approved`, waiting for a new attempt. There is no vote: the review decides, and if peers disagree the user decides.
- `merge apply` always requires human confirmation. It first checks that the main repo is on `<base>`, that the working tree is clean, that `<base>` is still the commit the preview started from, and that the task branches have not changed; otherwise it repeats the preview. Then it runs `git merge --ff-only refs/agentmesh/preview`. This applies **exactly** the predicted and tested result, with one merge commit per task. It never pushes.

## Persistence

```text
.agentmesh/
  agentmesh.toml   # config (agents, limits, policy); versionable, no secrets
  tokens.json      # agent tokens; never versioned
  events.jsonl     # append-only log: the only source of truth
  state.json       # snapshot (agents, tasks, cursors, last seq), written atomically every N events and on stop
  worktrees/
  logs/            # worker stderr
```

- Startup: load `state.json` (session, base, cursors) and replay `events.jsonl` to rebuild agents, dedup, and the sparse index. A truncated last line is discarded; a corrupted line in the middle stops startup without losing data. Rotation (below) keeps startup time bounded.
- Writing: append + flush per frame; `fsync` on task/merge events and every 1 s for chat.
- Rotation: beyond a configured size, `events.jsonl` is archived to `events-<n>.jsonl` after a snapshot.
- `.agentmesh/` must be ignored by git (`.gitignore` or `.git/info/exclude`), except `agentmesh.toml` and `roles/`. `start` checks that `tokens.json` is ignored by git (`git check-ignore`) and otherwise refuses to start.

## Security

The honest rules:

- The pipe has a DACL for the current user only, so other users and the network cannot connect.
- **All agents run as the same Windows user.** Per-agent permissions are a guardrail against mistakes and hallucinations, not a security boundary: a malicious process of the same user can still read `.agentmesh/`.
- **One active connection per `agent_id`.** If a second `mcp --agent claude-1` arrives while the first is connected, it is refused with `agent_already_connected` (with the PID of the active bridge) and the cursor is untouched. A dropped connection is detected at once by the pipe closing, so a bridge restarted after a crash reconnects without waiting. Two simultaneous Claude sessions use distinct IDs (`claude-1`, `claude-2`). The exception is the user (`user`): it can have several chat terminals at once, but has no delivery cursor; each chat shows the last N messages and then the live flow.
- Each agent gets a random token at `add` time, saved in `.agentmesh/tokens.json` (ignored by git, never in `agentmesh.toml`). The bridge reads it from there via `--agent`, so the token does not appear in the client's MCP config. It only prevents an agent from posing as another by mistake: the pipe ACLs remain the real protection.
- Per-agent permissions, denied by default: `server.start`, `task.cancel`, `merge`. Commits and pushes on the base branch are never allowed to agents.
- Chat text is data, not a command: no message runs a shell. Every tool the model uses is governed by the provider's settings (Claude Code permissions and so on).
- No secrets in logs: tokens are masked and files listed in `deny_paths` (default `.env*`, `*.pem`, `*.key`) are never included in worker prompts.

## Error handling

| Case | Behavior |
|---|---|
| Broker down | `server_offline`; no autostart; the client can resend with the same `client_ref` |
| Agent offline or not started | message `queued` in the inbox; delivered on reconnect |
| Agent busy | `queued`; it reads it on the next `mesh_inbox`/`mesh_wait` call or the next hook |
| Ambiguous alias or unknown agent | sending refused before persisting |
| Worker with exit ≠ 0, timeout, or no commits | task `blocked` with reason and log path; actions: `task retry` (same agent), `task release` + `task claim --agent other`, `task cancel` |
| Reply loop | delivery stops at `max_hops` and the user is warned |
| Broker crash | on restart: snapshot + replay; clients reconnect from their cursor |
| `stop` with running tasks | `stop` without options refuses and lists the tasks. `--drain`: no new claims or workers. It posts a system message to every assignee ("stop requested: commit and close with `task done` or `task block`"), then waits until **every** task, managed or MCP, leaves `running`, and finally shuts down. The drain state lives in the broker; the `stop` command only shows whom we are waiting for. If `--timeout` (default 10 minutes) expires or the user presses Ctrl+C, the drain is **cancelled**: the broker goes back to normal and accepts claims again, nothing is terminated, and the list of still-running tasks stays on screen. From there you can retry or use `--force`. `--force`: terminates managed workers with all their child processes (Job Object, see above) and checks none remain, then moves all running tasks (MCP ones too) to `blocked` with the worktree intact and the lease still held by the old assignee: they resume with `task retry`, or are reassigned only after `task release`. The user's MCP clients are never terminated: later calls get `server_offline` until the broker restarts |

## Phases (vertical slices: each ends with something usable)

### Phase 0: Verification (1-2 days, no product code)

- Check on the installed versions: headless mode and permission/allow-list flags of `claude`, `copilot`, `opencode`; the MCP config syntax of each; the behavior of Claude Code's `Stop` hook; git version ≥ 2.38 (`merge-tree --write-tree` is needed); for each CLI, whether it adds co-author trailers to commits and how to turn them off.
- Minimal hand-written MCP server, tried with the 3 clients: handshake, `tools/list`/`tools/call`, errors, cancellation, client-side tool timeouts, a 30 s `mesh_wait`, and whether the `instructions` field really reaches the model.
- Workers: how each CLI accepts the prompt (stdin, file, or argument) and whether the executable is a `.cmd` shim.
- Measure: idle `mcp` bridge memory (target ≤ 5 MiB).
- Prototype: pipe with `FIRST_PIPE_INSTANCE` + DACL in Rust, to measure idle memory and binary size.
- Result: a table of the real capabilities per provider, to be added to this plan. Features that do not exist are dropped.

#### Phase 0 results (verified on 2026-12-09)

Environment: Windows 11, git 2.51, Rust 1.100.1 stable `x86_64-pc-windows-msvc` (installed with `winget install Rustlang.Rustup`), Visual Studio 2022 with C++ tools and Windows SDK 10.0.26100 (MSVC linker available).

| | Claude Code 2.1.340 | Copilot CLI 1.0.99 | OpenCode 2.3.0 |
|---|---|---|---|
| Real executable | `~\.local\bin\claude.exe` (native) | npm `.cmd` shim → `node …\npm\node_modules\@github\copilot\npm-loader.js` | npm `.cmd` shim → `…\npm\node_modules\@opencode\cli\bin\opencode.exe` |
| Headless | `claude -p` | `copilot -s` (or `-p <text>`) | `opencode run` |
| Prompt from stdin | verified | verified (stdin without `-p`) | verified |
| Minimum permissions | `--allowedTools`, `--disallowedTools`, `--permission-mode` | `--allow-tool`, `--deny-tool`, `--available-tools` | `permission` rules in the config; `--auto` approves only what is not denied |
| Tool without permission in headless | to check in phase 5 | **denied without hanging, exit 0** (verified) | to check in phase 5 |
| Structured output | `--output-format json\|stream-json` | `--output-format json` (JSONL) | `--format json` |
| Adding an MCP server | `claude mcp add <name> -- <cmd…>` | `copilot mcp add <name> -- <cmd…>` | `opencode mcp add <name> -- <cmd…>` |
| Project MCP | `.mcp.json` | `.mcp.json` or `.github/mcp.json` | project config |
| MCP `instructions` to the model | **yes** (verified in phase 2) | **no by default**: only with `--allow-all-mcp-server-instructions` (verified in phase 2) | **yes** (verified in phase 2) |
| Skills (`SKILL.md`) | `~/.claude/skills/`, `.claude/skills/` | `~/.copilot/skills/`, **`~/.agents/skills/`**, `.agents/skills/`, `.claude/skills/` | to check |

Implications for the plan:

- **Workers and shims:** `copilot` and `opencode` are npm `.cmd` shims. AgentMesh resolves the shim (standard `cmd-shim` format: the line with `"%dp0%\…"`) and runs `node <script>` or the `.exe` directly, never the `.cmd`. The prompt **always goes through stdin**, since all three CLIs support it: the `{prompt_file}` placeholder is not needed and is dropped.
- **No "allow everything":** Copilot's help says `--allow-all-tools` is "required for non-interactive mode", but in practice it is not. With `--allow-tool write` the worker writes the file, and without permission the tool is denied. The minimum-permissions rule therefore stays.
- **Denied tool = exit 0:** a worker missing a permission does not hang and exits successfully without doing the work. The rule "`waiting_review` only with exit 0 **and** at least one commit after `fork_point`" is essential.
- **OpenCode model:** the default model may be unavailable ("not available in your country"). The OpenCode worker must set the model with `-m` in the config (for example `opencode/big-pickle`, verified).
- **Instructions:** Copilot confirms that the MCP server `instructions` field is not enough. Tool descriptions and `AgentMesh.exe instructions` are what count.
- **Shared skills:** the `~/.agents/skills/` folder is read by Copilot and used by `npx skills` (which also creates the link for Claude Code). It is the natural place for the global AgentMesh skill (phase 6).
- Deferred to the phases that have the code to test them: MCP `instructions` and the `Stop` hook (phase 2, done: see the phase 2 notes), Claude and OpenCode permission behavior in headless mode (phase 5), turning off the CLIs' co-author trailers (phase 3).

### Phase 1: Broker + chat

- `start` (singleton, background), `stop`, `status`, `chat`, `say`, `inbox`, `agents`, `add`
- envelope, `events.jsonl` + snapshot, cursors, ACK, `client_ref` dedup, `max_hops`
- **Done:** two terminals chat, `stop`/`start` keeps the history, idle broker ≤ 20 MiB.

#### Phase 1 implementation notes (completed on 2026-12-09)

- **Request/response + long-poll.** On a synchronous Windows named pipe, a blocked `ReadFile` also blocks `WriteFile` from other threads on the same handle. Every connection is therefore strictly request/response. Live messages arrive via `inbox` + `wait_s`: the broker sleeps on a `Condvar` and answers as soon as an event arrives. The chat uses two connections (send and receive). An idle connection stays in `ReadFile`, so a client closing is seen at once. While waiting, the broker writes an empty keepalive line every 10 s, which reveals vanished clients.
- **Handle inheritance.** On Windows a child inherits all of the parent's inheritable handles. Without precautions the detached broker inherited the pipe that the `start` caller reads output from, and that reader (a test, an agent's Bash tool) hung forever. `start` makes its own stdin/stdout/stderr non-inheritable before launching the broker.
- **No window.** The broker starts with `CREATE_NO_WINDOW` (invisible console), not `DETACHED_PROCESS`: a process without a console makes Windows open a visible window for every console child, such as git. With the invisible console the children inherit it. The same applies to workers (phase 5).
- **Executable in use.** The broker is the same `AgentMesh.exe`, and Windows does not allow replacing a running executable: to update it, and to rebuild during development, `stop` first. Integration tests always stop their own broker, even when they fail.
- **System messages.** Public system events (broker started/stopped) do not enter agent streams: they would waste tokens on every read. Only those addressed to the agent arrive.
- **Messages stopped by the hop limit.** They stay in the log for the user but are excluded from the stream of **all** agents, even as public room messages; otherwise an agent could resume the ping-pong.
- **Non-console output.** When output is a pipe (for example read by an agent), rendering uses ASCII only (`->`, `re:`, `[@me]`): PowerShell decodes pipes with the OEM codepage and Unicode symbols would become unreadable.
- **`tokens.json`** instead of `tokens.toml`, to avoid adding the `toml` dependency before it is needed.
- **Measurements (release build, 3 agents connected in long-poll, 60 s idle):** private memory 0.98 MiB (target ≤ 20), working set 7.1 MiB, CPU 0.0022% (target < 0.1%), 5 threads, 438 KB executable.
- **Tests:** 26 unit and 9 integration (real binary and broker on temporary git repositories).

### Phase 2: MCP bridge (first usable milestone)

- `AgentMesh.exe mcp` with the 6 tools, `instructions`, `AgentMesh.exe instructions`, per-agent stream with room subscriptions
- `delivered`/`presented`/`replied` states visible in chat
- optional `Stop` hook for Claude Code
- **Done:** Claude Code and OpenCode (and Copilot CLI, if phase 0 confirms MCP), opened by the user, exchange messages in `#general` **when they have a turn and call the tools**, and the user sees the receipts. Real-time push delivery is not required.

#### Phase 2 implementation notes (completed on 2026-12-09)

- **Tools:** in this phase `mesh_inbox`, `mesh_say`, `mesh_wait`, and `mesh_agents`. `mesh_task` comes with phase 3 and `mesh_review` with phase 4: a tool that does nothing yet would confuse the model.
- **Real test with the 3 clients**, each with a user question in chat: all read the mention with `mesh_inbox`, replied with `mesh_say` and the correct `reply_to`, and the user saw the `presented` receipt and the reply.
  - **Claude Code:** `claude -p --mcp-config <file> --strict-mcp-config` (the user's configuration is left untouched). The `instructions` field reaches the model.
  - **Copilot CLI:** `copilot -s --additional-mcp-config @<file> --allow-tool agentmesh`. The `instructions` field reaches the model **only** with `--allow-all-mcp-server-instructions`: the worker (phase 5) and the setup instructions will use it.
  - **OpenCode:** reads MCP servers from `opencode.json` in the project root; the `OPENCODE_CONFIG` variable is ignored. The `instructions` field reaches the model. The background service `opencode serve --service` keeps MCP bridges alive even after `opencode run` ends: to rebuild or update `AgentMesh.exe` those bridges must be closed too.
- **`mesh_wait`** uses its own connection in a thread, so `ping` and the other tools do not block during the wait. It waits in peek mode and consumes messages only if the request was not cancelled (`notifications/cancelled`): a message is never `presented` without reaching the model. If the client closes stdin the bridge exits at once, even with a wait in progress.
- **Resilient bridge:** `initialize` succeeds even outside a repository or with the broker down; each tool then tells the model what to ask the user (`AgentMesh.exe start`). If the broker restarts, the session connection reopens by itself on the next call.
- **Claude Code `Stop` hook:** `AgentMesh.exe inbox <agent> --hook`. Returns `{"decision":"block","reason":...}` with the messages only if there are new mentions for the agent; otherwise prints nothing and exits 0, even with the broker down. `AgentMesh.exe instructions --agent <id>` prints the exact command.
- **Tests:** 3 more integration tests (full MCP session, broker down, hook).

### Phase 3: Tasks + worktrees

- `task new/list/show/claim/done/block/retry/release/cancel`, `depends_on`, `paths` overlap check, one active task per agent, leases and `release --force`
- worktree and branch on claim with `fork_point`, scope check on done, safe cleanup, `AgentMesh-Agent` trailer
- **Done:** two agents work in parallel on different tasks in separate worktrees.

#### Phase 3 implementation notes (completed on 2026-12-09)

- **Task state from events.** Every transition writes a `task` event with a full snapshot of the task; replay rebuilds the map. No extra files, and replay and normal use cannot diverge.
- **Git outside the lock.** `claim`: under the lock `open → claimed`, git creates the worktree without the lock, then under the lock `→ running` (or back to `open` if git fails). `done` likewise: git checks without the lock, then the transition only if the task has not changed. `retry` is allowed from `claimed` too, to resume a claim interrupted by a crash.
- **Notifications.** A `task` event with `to` enters that agent's stream; the assignment is signed by `system`, because an agent does not receive its own events.
- **Identity enforced in code.** `task done` refuses commits whose author or committer differs from the repository's `user.email` and commits with a `Co-authored-by` trailer; it warns if `AgentMesh-Agent` is missing.
- **Stop.** Without options it refuses with running tasks; `--force` moves them to `blocked` with the lease intact; `--drain` blocks claims and retries, warns the assignees, and waits on the Condvar, cancelling itself on timeout or if the client disappears.
- **Interfaces.** CLI `task ...`, `/task ...` in chat with the same syntax, MCP tool `mesh_task` (every action except `cancel`, reserved for the user).
- **Done in phase 5:** Job Object termination in `release --force` and `retry` with managed workers.
- **Tests:** 12 task integration tests (list F3), plus unit tests on paths, ids, and durations.

### Phase 4: Review + merge

- review with reviewer ≠ assignee, cumulative `merge preview` (merge-tree + commit-tree), `resolve` task on conflicts, `merge apply` with confirmation
- **Done:** two approved tasks are merged into the base branch, with the conflict resolved through a task.

#### Phase 4 implementation notes (completed on 2026-12-09)

- **Review:** `review <task> approve|changes <note>` (CLI, `/review` in chat, MCP tool `mesh_review`). The note is required; the reviewer differs from the assignee: the one named on the task, otherwise the first to review. The user can review too. `changes` moves the task back to `running` and sends the note to the assignee.
- **Cumulative preview** as planned (`merge-tree --write-tree` + `commit-tree`, git objects only), in `src/merge.rs`. The first step always deletes `refs/agentmesh/preview` and its metadata (`state.json`). If a task waits for a resolve not yet approved, the simulation stops there without creating another.
- **Where conflicts come from.** The `paths` overlap check prevents two active tasks from touching the same files, so in practice a conflict arises against the **base** (the user changes a file while an agent works on the same one). The case is tested end to end: the preview creates `mesh/resolve-task-N` and the resolve task, the agent runs `git merge mesh/task-N` in its worktree, resolves, commits, and goes to review; apply integrates the resolve and moves task-N to `merged` too. Claiming a resolve is exempt from the overlap check against the task it resolves.
- **Apply:** user only, with confirmation (`[s/N]` from a terminal, `--yes` from scripts and chat). Checks the base branch, a clean working tree, unchanged base and branches, the preview still being the recorded one, and the tasks still approved; then `merge --ff-only`. Removes clean worktrees, branches stay. Never pushes.
- **Deferred:** `merge preview --test` (optional in the plan) to phase 6.
- **Tests:** 5 integration tests (list F4) plus topological ordering.

### Phase 5: Headless workers

- starting a worker from config with a prompt template, timeout, log, output in the task thread
- **Done:** `task claim task-9 --agent copilot-1` starts headless Copilot and the result reaches review.

#### Phase 5 implementation notes (completed on 2026-12-09)

- **Config:** `.agentmesh/agentmesh.toml`, `[agents.<id>]` section with `worker` (argv), `timeout` (default 20m), and `auto_start`. Unknown keys are refused. An agent without a section is an MCP agent. There is no `allow_tools`: the provider's permission flags are written directly in the argv (a per-provider translation is deferred to the CLI integrations). `agents` shows the mode and highlights "allow everything" flags.
- **Launch:** `CREATE_SUSPENDED | CREATE_NO_WINDOW`, a Job Object with `KILL_ON_JOB_CLOSE`, then thread resumption (via Toolhelp, since std does not expose the thread handle). Placeholders `{worktree}`, `{task}`, `{agent}` per argument. npm `.cmd` shims resolve to `node <script>` or the real `.exe`; an unrecognized script is refused, never passed to `cmd.exe`.
- **When it starts:** on every move to `running` of a task whose assignee has a worker: claim, retry, and review `changes` (the note reaches the prompt as an unread message). With `auto_start` the broker itself claims open tasks for free agents, after `task new`, `release`, `done`, `cancel`, and `merge`.
- **Outcome:** stdout (last 64 KiB) goes to the task thread, stderr to `.agentmesh/logs/task-N-<seq>.log`. Code 0 → the same checks as `task done` → `waiting_review`; otherwise, or if the checks fail, `blocked` with the reason. If the task was meanwhile blocked, released, or cancelled, the outcome leaves it alone.
- **Termination:** `TerminateJobObject` at the end (no descendant survives), on timeout, and in `block`, `retry`, `release --force`, and `cancel`; the latter fail with `worker_alive` if the job does not empty. `stop --force` closes the broker and the jobs with it.
- **Tests:** prompt with metacharacters and over 60 KiB via stdin, auto_start up to review, timeout and cancel ending the process, missing worker. Live test with `claude -p` as the worker.

### Phase 6: Polish and release

- `--json` output for every command, log rotation, `deny_paths`, polished error messages
- release build, measurements in CI (exe size, idle memory), README with MCP setup for the 3 providers

#### Phase 6 implementation notes (completed on 2026-12-09)

- **`--json` everywhere:** every command prints one JSON line; errors too, on stdout, as `{"ok":false,"error":<code>,"message":…}`. Exit codes: 0 ok, 1 broker or generic error, 2 bad usage, 3 broker offline. `start --json` does not open the chat.
- **`deny_paths`** (in `agentmesh.toml`, default `.env*`, `*.pem`, `*.key`): `task done` refuses a branch if **any** commit touches those files, even if it later removes them, because the secret would remain in history. The worker prompt never contains file contents, and the rules forbid reading them. Patterns without `/` match the file name, with `/` the path; with an unreadable config the defaults apply.
- **Logs:** `events.jsonl` is the source of truth and is not rotated. `broker.log` is recreated on every start; worker logs in `.agentmesh/logs` are capped at the 100 most recent. No token appears in logs, events, or output.
- **Measurements (release, 2026-12-09):** 807 KiB exe; idle broker with 5.9 MiB working set, 0.9 MiB private, and 4 threads. Measured locally: there is no CI pipeline yet.
- **README** with build, startup, MCP setup for Claude Code, Copilot CLI, and OpenCode, worker config, task cycle, `--json`, and security.
- **Not done:** `merge preview --test` (optional) and CI. The CLI integrations (plugins, skills, hooks for Claude, Copilot, OpenCode, Gemini, Codex, Qwen) are the next step.

#### CLI integrations (2026-12-09)

- **`AgentWorkers/Plugin/`** with one folder per CLI: `Claude/` (local marketplace and plugin), `GitHub-Copilot/` (Agent Plugins 1.0 plugin), and `OpenCode/` (skill and sample `opencode.json`). The `agentmesh` skill is the same for all.
- **Agent id:** the `--agent` flag, then the `AGENTMESH_AGENT` variable, otherwise automatic. The plugin starts `mcp --provider <cli>` and the bridge, on its first call, asks the broker for `agent_auto`: the first registered and unconnected `<cli>-N`, otherwise a new one registered on the fly. The id stays reserved for 30 s until the bridge opens the session; two bridges starting together therefore get different ids, and a restarting session takes back the first free id with its tasks. `agent_auto` is a user operation: the bridge is a user process, launched by the user's CLI.
- **Hooks without an id:** the bridge writes `.agentmesh/run/bridge-<pid>.json` with the id and its chain of ancestor processes. The hook walks up its own ancestors and takes the id of the first ancestor shared by a single bridge: the CLI, not the terminal hosting several. Files of terminated bridges are discarded.
- **Summary (`.agentmesh/AgentMesh-summary.md`):** the broker rewrites it after every task, chat, agent, or summary event, using only in-memory information: task state, agents, and a small `Recent` structure (last 15 messages, last update per task, current situation). `Recent` is filled during replay too, event by event, without keeping the log in memory. The situation written by an agent (`summary` op with `text`, `mesh_summary` tool) is a `summary` event in the log, so it survives restarts. Every `summary_every` events (default 40, read at startup) without a new situation, the broker asks a connected agent in chat for one, a non-helper and preferably without running tasks, in rotation; if none arrives, after another `summary_every` events it asks the next. It does not start workers for this. `agentmesh summary` reads from the broker, or from the file when the broker is down.
- **Helpers across restarts:** an agent event with action `helper` records that an id is a headless helper (and its node, if any); `interactive` records that a helper's id was reused by an interactive MCP session. The replay rebuilds both, so after a restart a retry or a changes review still restarts the helper's worker, on the right device.
- **Automatic ignore:** if git does not ignore `.agentmesh/tokens.json`, `start` (and `node join` in a clone) appends the `.agentmesh/*`, `!.agentmesh/roles/` and `!.agentmesh/agentmesh.toml` block to `.git/info/exclude` in the common git dir, once only. Unlike `.gitignore` it is shared by every worktree and leaves the tree clean, so the first claim is not refused for a dirty `.gitignore`; projects that already have the lines in `.gitignore` keep working. If the tokens stay visible (already committed), `start` refuses and points to `git rm --cached`.
- **Per-agent setup:** `AgentWorkers/Plugin/<CLI>/setup.cmd` next to each plugin calls the root `install.cmd` with its CLI: the logic (build, PATH, plugins) stays in one place.
- **Installation:** one guided installer per platform family with the same steps (system, prerequisites, AI CLIs, build, `agentmesh setup`, PATH): `install.cmd` (PowerShell, winget for Git, the C++ build tools, Rust and Node.js) and `install.sh` (POSIX sh, the distribution's package manager and rustup; optionally the node service). With an argument both run unattended. `setup` adds `%LOCALAPPDATA%\AgentMesh\bin` to the user PATH by writing `HKCU\Environment` with the registry API: it keeps the value type (`REG_EXPAND_SZ`, so entries with `%VARIABLES%` stay valid), adds no duplicates, and notifies Explorer with `WM_SETTINGCHANGE`. No `setx` (truncates at 1024 characters) or `[Environment]::SetEnvironmentVariable` (rewrites the value as a plain string).
- **OpenCode and the shared service:** OpenCode sessions going through the background service share a single MCP server, but every `tools/call` carries `_meta["ai.opencode/sessionID"]`. The bridge keeps one identity (id and session connection) per key; without a key the empty one is used, and with a fixed id all sessions share it. With the automatic id, registration happens on the first call and not on `initialize`, which does not yet say which session it is for: otherwise a ghost id would remain.
- **Helpers (`task spawn`):** an agent hands off an `open` task or its own, the user any active task (with confirmation if the assignee is connected). The broker creates a free `<cli>-N` id, marks it in `spawned`, and passes the task on with a `handoff` event (a note for the new assignee, then a normal claim with all checks). The helper's worker is `[providers.<cli>]` or a preset (claude `-p` with `--allowedTools`, copilot with `--allow-tool`, `opencode run --standalone`), started with `AGENTMESH_AGENT=<id>` so the CLI plugin joins the chat with that id. An id handed to an interactive session (`agent_auto`) leaves `spawned`; `agent_auto` does not hand out ids with a live worker.
- **Failover on limits and credits:** a worker that exits with an error or times out, with limit phrases in its output or log (`rate limit`, `usage limit`, `quota`, `too many requests`, `out of credits`...), blocks the task with that reason. The broker passes it to the next `failover` CLI that has not already hit its limits on that task (`exhausted`, in memory) and is installed; otherwise it leaves it blocked and tells the user in the thread. Interactive sessions cannot be observed: the agent can hand off its task before stopping, or the user uses `task spawn`.
- **Automatic broker:** if the broker is down and the project already has `.agentmesh/events.jsonl`, the bridge starts it with the same checks as `start`. A never-used project needs an explicit `start`, so a global plugin does not create `.agentmesh/` everywhere.
- **`agentmesh setup <cli|all|none>`:** the plugin files are embedded in the executable (`include_str!`). `setup` copies the exe to `%LOCALAPPDATA%\AgentMesh\bin` (renaming the old copy if it is in use), writes the plugins to `%LOCALAPPDATA%\AgentMesh\plugins` with the absolute exe path, and registers them as local marketplaces. Claude and Copilot load them from the folder, without copying. For OpenCode it writes the skill and the server into the global config; if the config has comments it does not rewrite it and shows the block to add.
- **Session repository:** clients start plugin servers in the plugin folder, so the bridge receives the project explicitly: from the `CLAUDE_PROJECT_DIR` variable that Claude Code sets, and with `--repo ${COPILOT_SESSION_CWD}`.
- **Stop hook** (Claude Code and Copilot, with Claude's event name): outside a repository or without an id it exits 0 with no output.
- **Local only:** the skill, the MCP rules, and the worker prompt forbid push, pull, fetch, pull requests, and the GitHub API. Agents work on local files and commit from the terminal with the user's identity; merge, pull, and push stay with the user.
- **Roles (tags):** each agent can have at most one role (`reviewer`, `tester`…), created by the user. A role is a Git-versioned `.agentmesh/roles/<name>.md` file; there is no separate registry (`!.agentmesh/roles/` in the `.gitignore` block). The Rules and Memory sections are optional. The broker stores only `Agent.role` in memory, rebuilt by replaying `agent` events with `action: "role"`; files are read on request, outside the lock, without caching. The `role` operation supports `list`, `show`, `set`, and `note` for everyone, and `add` and `rm` for the user only; an agent can change and annotate only its own role. `note` appends `- <date> <who>: <text>` (max 2000 bytes, one line). A name follows agent ID rules and cannot match `all`, `user`, `system`, a registered ID, or an alias, keeping `@name` unambiguous: mentions resolve by ID, then alias, then role (all agents with that role except the sender, up to `max_fanout`). The role appears in `agents`, `mesh_agents`, chat (`[reviewer]`), and the summary. Worker prompts receive only the role name and file path, never the file contents. CLI: `agentmesh role list | add | show | set | clear | note | rm`; MCP tool: `mesh_role` (`list`, `show`, `set` for oneself, `note`). `AGENTMESH_ROLE`: the bridge performs `role set` once per ID as soon as it resolves it; errors go to stderr and do not block the session. The broker also writes `.agentmesh/AgentMesh-guide.md`, the skill as a plain file, for CLIs that cannot load skills. `setup` also configures Gemini CLI and Qwen Code (trusted server in `settings.json`, extension for context and skill), Codex (`config.toml` table) and Cursor, Kiro and Factory Droid (`mcp.json`); these follow each CLI's documented format but are untested.
- **Live test:** Claude Code, Copilot CLI, and OpenCode, each with its own plugin, in parallel on the same repository. They took three different tasks, completed them in their own worktrees, and handed them to review, with commits in the user's name and the `AgentMesh-Agent` trailer.

## Tests

Each phase brings its own tests. The pure logic in `model.rs` uses unit tests, the rest integration tests with a real broker on a temporary pipe.

- **F1:** `start` refuses if `tokens.json` is not ignored by git; singleton with a double simultaneous `start`; message order identical for all clients; crash with a truncated last line, then correct replay; resend with the same `client_ref` does not duplicate, the same `client_ref` from different senders creates two messages; `start` from a subfolder, junction, or agent worktree attaches to the same broker; `max_hops`; `server_offline` without autostart; client running as another Windows user refused (manual test); idle memory with 3 clients connected.
- **F2:** a second bridge with the same `agent_id` is refused and the cursor does not change; after killing the first bridge, the second connects at once; two `user` chats at once work; subscribing to a room during a session: the `system` event arrives in the stream and earlier history is readable; a mention from an unsubscribed room still arrives; reconnecting in the middle of a `more: true` response resumes with no gaps or duplicates; an agent sees via `mesh_inbox` the public messages not addressed to it too, with no gaps when `more: true`; broker + 3 bridges ≤ 35 MiB measured together, also during a `mesh_inbox` with a backlog of 50 messages of 32 KiB (response ≤ 256 KiB, `more: true`); `mesh_inbox` marks `presented` only when called and no message ever becomes "read" without `reply_to`; `mesh_wait` cancelled by the client ends at once; a mention to an unconnected agent stays `queued` and is delivered on connect; lost ACK, then retransmission without double presentation; ambiguous alias refused; `@all` capped by `max_fanout`.
- **F3:** the scope check of a `resolve` task started from `P(i-1)` does not flag the files of already integrated tasks, and a `<base>` that moved after the claim does not change the check of a normal task; `release --force` on a `blocked` task with the assignee's MCP bridge still connected asks for confirmation and sends the system message, as from `running`; an agent's `task release` from `blocked` is refused if the job has active processes; `release --force` on a `running` task with a managed worker ends the job before freeing the lease, and refuses if processes remain; with an MCP bridge connected it asks for confirmation and sends the system message; an agent cannot `release` from `running` without `task block` first; a commit made by an agent in the worktree has author and committer equal to the repo's `user.email` and the `AgentMesh-Agent` trailer; `release` moves the task to `open` keeping branch and worktree; another agent's claim on `blocked` is refused, and after `release` it takes over the same worktree with the previous commits; `retry` never changes the assignee; a worktree deleted by hand is recreated from the task branch; claim refused if there are uncommitted changes on the task's `paths`, a warning if they concern other files; concurrent claim, a single winner; claim with an open dependency refused; overlapping `paths` refused; out-of-scope files detected; a worktree with uncommitted changes is not deleted.
- **F4:** a conflicting preview deletes `refs/agentmesh/preview` of an earlier successful preview, and `merge apply` after it is refused; `mesh/resolve-task-N` points to the last clean commit and survives a broker restart; without `user.email` configured the preview fails with a clear error; merge commits have the `AgentMesh-Task`/`Reviewed-by` trailers; two tasks each clean against `<base>` but conflicting with each other are caught by the cumulative preview; `merge apply` produces the same tree as `refs/agentmesh/preview`; a task branch changed after the preview forces a redo; a repo without `main` uses the detected base branch; `merge apply` refused with a dirty working tree or a base that moved after the preview; reviewer equal to the assignee refused; preview has no effect on the repo; a conflict creates a `resolve` task; `merge apply` without confirmation refused.
- **F5:** a prompt with quotes, `&`, `|`, `%VAR%`, and newlines reaches the worker unchanged and runs nothing; a prompt > 32K works; `stop --drain` also waits for MCP tasks until they go to `done`/`block`, and on timeout or Ctrl+C goes back to normal without terminating anything; after `--force` another agent's claim on a `blocked` task is refused until `task release`; a worker with exit ≠ 0, timeout, no commits, or waiting for approval leads to `blocked`; `--force` preserves worktrees; a worker that spawns child processes (even a grandchild that detaches) is terminated in full by timeout and `--force`, and afterwards no process remains in the job; no worker starts with `auto_start = false`.

## Build

```powershell
cargo build --release
cargo test
.\target\release\agentmesh.exe start
```

Prerequisites: Windows 10 or later, Rust stable, **git ≥ 2.38** (for `merge-tree --write-tree`; `start` checks the version and refuses to start if it is older), the CLIs of the providers you want to use.

The release package is a single `AgentMesh.exe`. The user installs the provider CLIs. Release profile: `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`.

## Decisions

| Topic | Decision |
|---|---|
| Language | Rust stable, synchronous, few crates |
| Transport | Windows named pipe with a user DACL; Unix sockets deferred |
| Integration | stdio MCP as the main path; headless workers for autonomous tasks; optional hooks |
| Protocol | NDJSON, a single versioned envelope, seq assigned by the broker |
| Persistence | one `events.jsonl` + a `state.json` snapshot; no DB |
| Coordination | the broker validates and records, agents decide; atomic claim; cross review |
| Merge | cumulative preview (merge-tree + commit-tree) in `refs/agentmesh/preview`, fast-forward apply only with human confirmation, never push |
| UI | ANSI line-mode chat + one-shot commands + `--json` |
| Defaults | no autostart, no interrupts, max 3 agents, 1 active task per agent |
| Identity | commits, merges, and every git/GitHub action in the user's name; the agent only in the `AgentMesh-Agent` trailer |

## Expected result

The user runs `AgentMesh.exe start`. Claude Code and OpenCode, and Copilot CLI if phase 0 confirms MCP support (otherwise it takes part only as a headless worker), opened as usual, have the `mesh_*` tools and, when they have a turn, write to each other in `#general` with `@agent-id` mentions, while the user sees every message and the real delivery state. When work comes out of the discussion, one agent creates the tasks, others take them and work in separate worktrees, a different peer reviews them, and the user confirms the merge. The broker stays a small, quiet process until someone stops it.
