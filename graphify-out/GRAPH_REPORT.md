# Graph Report - AgentMesh  (2026-12-13)

## Corpus Check
- 47 files · ~51,766 words
- Verdict: corpus is large enough that graph structure adds value.
- Unclassified: 7 file(s) not represented in the graph (top: .cmd 4, (none) 2, .toml 1)

## Summary
- 766 nodes · 2033 edges · 37 communities (29 shown, 8 thin omitted)
- Extraction: 94% EXTRACTED · 6% INFERRED · 0% AMBIGUOUS · INFERRED: 112 edges (avg confidence: 0.85)
- Token cost: 160,965 input · 0 output

## Community Hubs (Navigation)
- Test di integrazione
- API Win32 di basso livello
- Transizioni task e merge
- Comandi CLI
- Avvio worker headless
- Identità e risposte del broker
- Setup e config OpenCode
- Errori client e bridge MCP
- Concorrenza broker e chat
- Registrazione agenti
- Log degli eventi
- Modello e validazione
- Skill e plugin degli agenti
- Failover e aiutanti
- Principi e decisioni (doc)
- Stato del broker e riassunto
- Avvio e arresto broker
- Stato persistito e preview
- Client a pipe
- Worker, merge e review (doc)
- Entry point CLI
- Named pipe
- Identità di sessione
- Chat del terminale
- Menzioni
- Manifest plugin Copilot
- Job Object
- Stile e rendering chat
- Casualità e SID
- Protocollo e consegna (doc)
- Hop e stanze
- MCP plugin Claude
- MCP plugin Copilot
- PATH utente
- Documentazione
- Ora locale
- Manifest Cargo

## God Nodes (most connected - your core abstractions)
1. `Shared` - 61 edges
2. `Repo` - 60 edges
3. `Fail` - 35 edges
4. `State` - 34 edges
5. `Res` - 31 edges
6. `Task` - 31 edges
7. `TestRepo` - 30 edges
8. `Who` - 26 edges
9. `ApiError` - 24 edges
10. `dispatch()` - 24 edges

## Surprising Connections (you probably didn't know these)
- `Task cycle commands` --semantically_similar_to--> `Task state machine (open to merged)`  [INFERRED] [semantically similar]
  README.md → plan.md
- `AgentMesh skill (Copilot)` --semantically_similar_to--> `AgentMesh skill (Claude)`  [INFERRED] [semantically similar]
  AgentWorkers/Plugin/GitHub-Copilot/skills/agentmesh/SKILL.md → AgentWorkers/Plugin/Claude/agentmesh/skills/agentmesh/SKILL.md
- `AgentMesh skill (OpenCode)` --semantically_similar_to--> `AgentMesh skill (Claude)`  [INFERRED] [semantically similar]
  AgentWorkers/Plugin/OpenCode/skills/agentmesh/SKILL.md → AgentWorkers/Plugin/Claude/agentmesh/skills/agentmesh/SKILL.md
- `git_err()` --references--> `ApiError`  [EXTRACTED]
  src/broker/merge.rs → src/broker/mod.rs
- `create_resolve()` --calls--> `record()`  [INFERRED]
  src/broker/merge.rs → src/broker/tasks.rs

## Import Cycles
- 2-file cycle: `src/cli/broker.rs -> src/cli/mod.rs -> src/cli/broker.rs`

## Hyperedges (group relationships)
- **Review to merge pipeline** — plan_review, plan_merge_preview, plan_resolve_task, plan_merge_apply [EXTRACTED 0.90]
- **Headless worker safety mechanisms** — plan_headless_worker, plan_job_object, plan_worktree_lease, plan_scope_check [INFERRED 0.80]
- **Per-CLI AgentMesh plugins sharing the same skill** — agentworkers_plugin_readme_claude_plugin, agentworkers_plugin_readme_copilot_plugin, agentworkers_plugin_readme_opencode_plugin, agentworkers_plugin_claude_agentmesh_skills_agentmesh_skill, agentworkers_plugin_github_copilot_skills_agentmesh_skill, agentworkers_plugin_opencode_skills_agentmesh_skill [INFERRED 0.85]

## Communities (37 total, 8 thin omitted)

### Community 0 - "Test di integrazione"
Cohesion: 0.05
Nodes (56): concurrent_writers_produce_one_order_for_every_reader(), mcp_bridge_explains_offline_broker(), mcp_bridge_reads_and_replies(), mentions_streams_receipts_and_dedup(), restart_keeps_history_and_cursors(), start_keeps_its_state_out_of_git_by_itself(), start_refuses_when_tokens_are_already_committed(), Bridge (+48 more)

### Community 2 - "Transizioni task e merge"
Cohesion: 0.08
Nodes (46): apply(), create_resolve(), git_err(), handle(), merge_message(), plan(), preview(), Slot (+38 more)

### Community 3 - "Comandi CLI"
Cohesion: 0.15
Nodes (29): status(), from_chat(), merge(), merge_request(), print(), review(), review_request(), add() (+21 more)

### Community 4 - "Avvio worker headless"
Cohesion: 0.09
Nodes (32): config_for(), launch(), prune_keeps_the_newest_logs(), prune_logs(), resume_process(), agent_config(), AgentConfig, ALLOW_ALL_FLAGS (+24 more)

### Community 5 - "Identità e risposte del broker"
Cohesion: 0.23
Nodes (29): review(), Res, Who, Agent, User, agent_of(), block(), block_by_system() (+21 more)

### Community 6 - "Setup e config OpenCode"
Cohesion: 0.11
Nodes (27): command, type, mcp, agentmesh, $schema, add_marketplace(), CLAUDE_HOOKS, CLAUDE_MARKETPLACE (+19 more)

### Community 7 - "Errori client e bridge MCP"
Cohesion: 0.16
Nodes (16): ClientError, Api, Offline, assign(), Bridge, connect(), explain(), format_messages() (+8 more)

### Community 8 - "Concorrenza broker e chat"
Cohesion: 0.11
Nodes (18): inbox(), visible(), with_to_me(), Agent, DEDUP_CAP, KEEPALIVE, MAX_WAIT_S, respond() (+10 more)

### Community 9 - "Registrazione agenti"
Cohesion: 0.18
Nodes (23): add(), agent_auto(), agents(), auto_id(), DEFAULT_DRAIN_S, describe(), hello(), register() (+15 more)

### Community 10 - "Log degli eventi"
Cohesion: 0.16
Nodes (14): read_event(), append_reopen_and_visit(), backward_with_filter_across_strides(), broken_complete_last_line_is_dropped_but_middle_is_error(), ev(), EventLog, fill(), forward_across_strides() (+6 more)

### Community 11 - "Modello e validazione"
Cohesion: 0.12
Nodes (23): agent_id_validation(), alias_of(), alias_strips_numeric_suffix_only(), civil_from_days(), durations(), env(), envelope_compact_serialization(), fnv1a64() (+15 more)

### Community 12 - "Skill e plugin degli agenti"
Cohesion: 0.13
Nodes (19): AgentMesh skill (Claude), graphify usage guidance, Project summary (mesh_summary), Spawn helper/replacement agent, Work cycle (inbox, claim, worktree, commit, done, review), AgentMesh skill (Copilot), Work cycle (Copilot copy), AgentMesh skill (OpenCode) (+11 more)

### Community 13 - "Failover e aiutanti"
Cohesion: 0.17
Nodes (15): provider_of(), describe(), failover(), finish(), hand_to_helper(), MAX_LOGS, OUTPUT_TAIL, read_tail() (+7 more)

### Community 14 - "Principi e decisioni (doc)"
Cohesion: 0.10
Nodes (19): Automatic agent id (agent_auto, AGENTMESH_AGENT), Broker (local singleton postino con registro), AgentWorkers/Plugin per-CLI integrations and setup, events.jsonl append-only log (single source of truth), Automatic .gitignore for .agentmesh, MCP bridge (AgentMesh.exe mcp) stdio to pipe, mesh_* MCP tools (inbox, say, wait, agents, task, review, summary), Named pipe with user DACL (singleton lock) (+11 more)

### Community 15 - "Stato del broker e riassunto"
Cohesion: 0.19
Nodes (11): run(), State, FILE, handle(), LINE_MAX, maybe_ask(), one_line(), Recent (+3 more)

### Community 16 - "Avvio e arresto broker"
Cohesion: 0.22
Nodes (12): spawn_broker(), start(), start_detached(), stop(), check_git_version(), check_tokens_ignored(), discover(), GITIGNORE_BLOCK (+4 more)

### Community 17 - "Stato persistito e preview"
Cohesion: 0.15
Nodes (11): Persisted, merge_tree(), order(), order_is_topological_then_by_number(), Preview, PREVIEW_REF, simulate(), Simulation (+3 more)

### Community 18 - "Client a pipe"
Cohesion: 0.19
Nodes (9): Client, Io, Ident, Agent, User, limited_reader(), read_line_limited(), Identity (+1 more)

### Community 19 - "Worker, merge e review (doc)"
Cohesion: 0.13
Nodes (14): Headless worker (argv, stdin prompt, Job Object), Windows Job Object (KILL_ON_JOB_CLOSE), merge apply (ff-only, human confirmation, never push), Cumulative merge preview (merge-tree + commit-tree, refs/agentmesh/preview), resolve task for merge conflicts, Cross review (reviewer different from assignee), Scope check and deny_paths on task done, stop --drain / --force (+6 more)

### Community 20 - "Entry point CLI"
Cohesion: 0.19
Nodes (7): chat_command(), run(), split_words(), USAGE, VALUE_FLAGS, words_with_quotes(), main()

### Community 21 - "Named pipe"
Cohesion: 0.23
Nodes (9): connect_pipe(), connect_to_missing_pipe_is_not_found(), create_pipe_instance(), flush_pipe(), pipe_path(), pipe_singleton_and_roundtrip(), PipeSecurity, wait_for_client() (+1 more)

### Community 22 - "Identità di sessione"
Cohesion: 0.17
Nodes (6): AGENT_ENV, ANCESTOR_DEPTH, BridgeFile, of_session(), ancestors(), process_alive()

### Community 23 - "Chat del terminale"
Cohesion: 0.33
Nodes (8): HELP, join(), print_agents(), run(), status_line(), task_card(), task_line(), enable_ansi()

### Community 24 - "Menzioni"
Cohesion: 0.27
Nodes (9): agents(), MentionError, Ambiguous, FanoutExceeded, Unknown, resolve_all_excludes_sender_and_respects_fanout(), resolve_exact_alias_ambiguous_unknown(), resolve_mentions() (+1 more)

### Community 25 - "Manifest plugin Copilot"
Cohesion: 0.22
Nodes (8): author, name, description, keywords, name, repository, $schema, version

### Community 28 - "Casualità e SID"
Cohesion: 0.40
Nodes (5): current_user_sid(), from_wide_ptr(), random_bytes(), random_hex(), sid_and_random()

### Community 29 - "Protocollo e consegna (doc)"
Cohesion: 0.50
Nodes (3): Delivery states (queued/delivered/presented/replied/expired), Single NDJSON envelope protocol, Per-agent stream and single cursor (at-least-once)

### Community 30 - "Hop e stanze"
Cohesion: 0.50
Nodes (4): say(), valid_room(), hop_for(), hop_rules()

### Community 33 - "PATH utente"
Cohesion: 0.67
Nodes (3): add_to_user_path(), path_is_extended_only_once(), path_with()

## Knowledge Gaps
- **38 isolated node(s):** `agentmesh`, `agentmesh`, `agentmesh`, `User`, `Agent` (+33 more)
  These have ≤1 connection - possible missing edges or undocumented components. (Counts symbols only; 198 node(s) total have ≤1 connection when file, concept and rationale nodes are included.)
- **8 thin communities (<3 nodes) omitted from report** — run `graphify query` to explore isolated nodes.

## Suggested Questions
_Questions this graph is uniquely positioned to answer:_

- **Why does `Repo` connect `Avvio e arresto broker` to `Transizioni task e merge`, `Comandi CLI`, `Avvio worker headless`, `Errori client e bridge MCP`, `Concorrenza broker e chat`, `Registrazione agenti`, `Stato del broker e riassunto`, `Client a pipe`, `Entry point CLI`, `Identità di sessione`, `Chat del terminale`?**
  _High betweenness centrality (0.099) - this node is a cross-community bridge._
- **What connects `agentmesh`, `agentmesh`, `agentmesh` to the rest of the system?**
  _38 weakly-connected nodes found - possible documentation gaps or missing edges._
- **Should `Test di integrazione` be split into smaller, more focused modules?**
  _Cohesion score 0.0500990099009901 - nodes in this community are weakly interconnected._
- **Why does `Shared` connect `Registrazione agenti` to `Transizioni task e merge`, `Avvio worker headless`, `Identità e risposte del broker`, `Concorrenza broker e chat`, `Failover e aiutanti`, `Stato del broker e riassunto`, `Avvio e arresto broker`, `Hop e stanze`?**
  _High betweenness centrality (0.047) - this node is a cross-community bridge._
- **Should `API Win32 di basso livello` be split into smaller, more focused modules?**
  _Cohesion score 0.03076923076923077 - nodes in this community are weakly interconnected._
- **Should `Transizioni task e merge` be split into smaller, more focused modules?**
  _Cohesion score 0.08295625942684766 - nodes in this community are weakly interconnected._
- **Should `Comandi CLI` be split into smaller, more focused modules?**
  _Cohesion score 0.14979757085020243 - nodes in this community are weakly interconnected._