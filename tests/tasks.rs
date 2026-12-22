//! Integration tests for tasks (phase 3): claim, worktree, lease, checks on done, stop.

mod common;

use common::{EXE, TestRepo, commit_file, git, seqs};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

/// Repository with `src/` and `docs/`, broker started and two agents.
fn setup(name: &str) -> TestRepo {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    commit_file(&r.dir, "docs/readme.md", "docs", "init docs");
    r.start();
    r.ok(&["add", "a-1", "--provider", "x"]);
    r.ok(&["add", "b-1", "--provider", "x"]);
    r
}

/// "Correct" commit by an agent: repository identity and AgentMesh-Agent trailer.
fn agent_commit(dir: &std::path::Path, file: &str, agent: &str) {
    commit_file(dir, file, file, &format!("feat: change {file}\n\nAgentMesh-Agent: {agent}"));
}

fn state(r: &TestRepo, task: &str) -> Value {
    r.json(&["task", "show", task])["task"].clone()
}

#[test]
fn claim_creates_worktree_on_branch_from_base() {
    let r = setup("claim");
    assert_eq!(r.json(&["task", "new", "Network", "--paths", "src"])["task"]["id"], "task-1");
    let c = r.json(&["task", "claim", "task-1", "--agent", "a-1"]);
    assert_eq!(c["task"]["state"], "running");
    assert_eq!(c["task"]["branch"], "mesh/task-1");
    assert_eq!(c["task"]["fork_point"], git(&r.dir, &["rev-parse", "main"]).as_str());
    let wt = r.worktree("task-1");
    assert_eq!(git(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]), "mesh/task-1");
    // the assignee receives the instructions; the other agent does not see events that are not its own
    let inbox = r.json(&["inbox", "a-1"]);
    let m = &inbox["messages"][0];
    assert_eq!((m["kind"].as_str(), m["to_me"].as_bool()), (Some("task"), Some(true)));
    assert!(m["body"]["text"].as_str().unwrap().contains("task done|block task-1 --agent a-1"));
    assert!(seqs(&r.json(&["inbox", "b-1"])).is_empty());
}

#[test]
fn claim_rules() {
    let r = setup("rules");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "new", "After the network", "--paths", "docs", "--depends", "task-1"]);
    r.ok(&["task", "new", "A network file", "--paths", "src/a.rs"]);
    r.ok(&["task", "new", "Other docs", "--paths", "docs/other"]);
    assert!(r.err(&["task", "new", "Outside", "--paths", "../outside"]).contains("bad_request"));
    assert!(r.err(&["task", "new", "Dependency", "--paths", "x", "--depends", "task-99"]).contains("unknown_task"));

    assert!(r.err(&["task", "claim", "task-2", "--agent", "a-1"]).contains("deps_open"));
    assert!(r.err(&["task", "claim", "task-1"]).contains("forbidden"), "the user cannot claim without --agent");
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    assert!(r.err(&["task", "claim", "task-3", "--agent", "b-1"]).contains("paths_overlap"));
    assert!(r.err(&["task", "claim", "task-4", "--agent", "a-1"]).contains("agent_busy"));
    assert!(r.err(&["task", "claim", "task-1", "--agent", "b-1"]).contains("bad_state"));
    r.ok(&["task", "claim", "task-4", "--agent", "b-1"]);
}

#[test]
fn concurrent_claims_have_one_winner() {
    let r = setup("race");
    for a in ["c-1", "c-2", "c-3", "c-4"] {
        r.ok(&["add", a, "--provider", "x"]);
    }
    r.ok(&["task", "new", "Contested", "--paths", "src"]);
    let threads: Vec<_> = ["c-1", "c-2", "c-3", "c-4"]
        .into_iter()
        .map(|a| {
            let dir = r.dir.clone();
            std::thread::spawn(move || {
                Command::new(EXE).args(["task", "claim", "task-1", "--agent", a]).current_dir(dir).output().unwrap()
            })
        })
        .collect();
    let winners = threads.into_iter().map(|t| t.join().unwrap().status.success()).filter(|ok| *ok).count();
    assert_eq!(winners, 1);
    let running = r.events().iter().filter(|e| e["kind"] == "task" && e["body"]["action"] == "running").count();
    assert_eq!(running, 1);
}

#[test]
fn dirty_main_tree_blocks_only_claims_on_touched_paths() {
    let r = setup("dirty");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "new", "Docs", "--paths", "docs"]);
    std::fs::write(r.dir.join("src/a.rs"), "modified and uncommitted").unwrap();
    assert!(r.err(&["task", "claim", "task-1", "--agent", "a-1"]).contains("dirty_paths"));
    let out = r.run(&["task", "claim", "task-2", "--agent", "a-1"]);
    assert!(out.status.success());
    let warning = String::from_utf8_lossy(&out.stderr);
    assert!(warning.contains("warning") && warning.contains("src/a.rs"), "{warning}");
}

#[test]
fn done_requires_clean_in_scope_commits_by_the_user() {
    let r = setup("done");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    let wt = r.worktree("task-1");
    let fp = git(&r.dir, &["rev-parse", "main"]);
    let done = ["task", "done", "task-1", "--agent", "a-1"];
    let reset = || git(&wt, &["reset", "-q", "--hard", &fp]);

    assert!(r.err(&done).contains("no commit"));

    agent_commit(&wt, "src/b.rs", "a-1");
    std::fs::write(wt.join("src/a.rs"), "in progress").unwrap();
    assert!(r.err(&done).contains("uncommitted"));
    reset();

    agent_commit(&wt, "README.md", "a-1");
    assert!(r.err(&done).contains("outside the task scope"));
    reset();

    std::fs::write(wt.join("src/b.rs"), "b").unwrap();
    git(&wt, &["add", "src/b.rs"]);
    git(&wt, &["-c", "user.email=bot@example.invalid", "commit", "-q", "-m", "feat: b"]);
    assert!(r.err(&done).contains("different from test@example.invalid"));
    reset();

    commit_file(
        &wt,
        "src/b.rs",
        "b",
        "feat: b\n\nAgentMesh-Agent: a-1\nCo-authored-by: Claude <noreply@anthropic.com>",
    );
    assert!(r.err(&done).contains("Co-authored-by"));
    reset();

    agent_commit(&wt, "src/b.rs", "a-1");
    let v = r.json(&done);
    assert_eq!(v["task"]["state"], "waiting_review");
    assert_eq!(v["warnings"][0], "1 commit, 1 file");
    assert!(r.err(&done).contains("bad_state"));
    // whoever waits for review is free to take something else
    r.ok(&["task", "new", "Docs", "--paths", "docs"]);
    r.ok(&["task", "claim", "task-2", "--agent", "a-1"]);
}

#[test]
fn done_refuses_secrets_even_if_removed_later() {
    let r = setup("secrets");
    r.ok(&["task", "new", "Config", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    let wt = r.worktree("task-1");
    agent_commit(&wt, "src/.env", "a-1");
    git(&wt, &["rm", "-q", "src/.env"]);
    git(&wt, &["commit", "-q", "-m", "chore: remove the secret\n\nAgentMesh-Agent: a-1"]);
    let e = r.err(&["task", "done", "task-1", "--agent", "a-1"]);
    assert!(e.contains("deny_paths") && e.contains("src/.env"), "{e}");
}

#[test]
fn scope_is_measured_from_the_fork_point_even_if_base_moves() {
    let r = setup("scope");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    commit_file(&r.dir, "docs/news.md", "news on the base", "docs: news");
    agent_commit(&r.worktree("task-1"), "src/b.rs", "a-1");
    assert_eq!(r.json(&["task", "done", "task-1", "--agent", "a-1"])["task"]["state"], "waiting_review");
}

#[test]
fn lease_release_and_reclaim_keep_branch_and_commits() {
    let r = setup("lease");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    let wt = r.worktree("task-1");
    agent_commit(&wt, "src/b.rs", "a-1");
    let head = git(&wt, &["rev-parse", "HEAD"]);

    assert!(r.err(&["task", "release", "task-1", "--agent", "a-1"]).contains("task block"));
    r.ok(&["task", "block", "task-1", "waiting", "for", "an", "answer", "--agent", "a-1"]);
    assert_eq!(state(&r, "task-1")["reason"], "waiting for an answer");
    assert!(r.err(&["task", "claim", "task-1", "--agent", "b-1"]).contains("bad_state"));
    assert!(r.err(&["task", "retry", "task-1", "--agent", "b-1"]).contains("forbidden"));
    assert!(r.err(&["task", "release", "task-1", "--agent", "b-1"]).contains("forbidden"));
    assert!(r.err(&["task", "release", "task-1"]).contains("forbidden"), "the user uses --force");

    r.ok(&["task", "release", "task-1", "--agent", "a-1"]);
    let t = state(&r, "task-1");
    assert_eq!((t["state"].as_str(), t["assignee"].is_null()), (Some("open"), true));
    assert_eq!(t["branch"], "mesh/task-1");

    let c = r.json(&["task", "claim", "task-1", "--agent", "b-1"]);
    assert_eq!(c["task"]["assignee"], "b-1");
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), head, "b-1 restarts from a-1's work");
}

#[test]
fn retry_keeps_assignee_and_recreates_a_deleted_worktree() {
    let r = setup("retry");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    let wt = r.worktree("task-1");
    agent_commit(&wt, "src/b.rs", "a-1");
    let head = git(&wt, &["rev-parse", "HEAD"]);
    r.ok(&["task", "block", "task-1", "pause", "--agent", "a-1"]);
    git(&r.dir, &["worktree", "remove", "--force", &wt.display().to_string()]);
    assert!(!wt.exists());

    let v = r.json(&["task", "retry", "task-1"]);
    assert_eq!((v["task"]["state"].as_str(), v["task"]["assignee"].as_str()), (Some("running"), Some("a-1")));
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), head, "recreated from the task branch, not from the base");
}

#[test]
fn force_release_asks_confirmation_while_the_agent_is_connected() {
    let r = setup("force");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    // a-1 connected through the MCP bridge (active session)
    let mut bridge = Command::new(EXE)
        .args(["mcp", "--agent", "a-1"])
        .current_dir(&r.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = bridge.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#).unwrap();
    let mut line = String::new();
    BufReader::new(bridge.stdout.take().unwrap()).read_line(&mut line).unwrap();

    let e = r.err(&["task", "release", "task-1", "--force"]);
    assert!(e.contains("needs_confirmation") && e.contains("a-1"), "{e}");
    r.ok(&["task", "release", "task-1", "--force", "--yes"]);
    assert_eq!(state(&r, "task-1")["state"], "open");
    let notice = r.json(&["inbox", "a-1", "--limit", "50"]);
    let last = notice["messages"].as_array().unwrap().last().unwrap().clone();
    assert!(last["body"]["text"].as_str().unwrap().contains("is no longer a-1's"), "{last}");

    drop(stdin);
    let _ = bridge.wait();
}

#[test]
fn cancel_removes_only_clean_worktrees() {
    let r = setup("cancel");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "new", "Docs", "--paths", "docs"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    r.ok(&["task", "claim", "task-2", "--agent", "b-1"]);
    assert!(r.err(&["task", "cancel", "task-1", "--agent", "a-1"]).contains("forbidden"));

    r.ok(&["task", "cancel", "task-1"]);
    assert!(!r.worktree("task-1").exists());
    git(&r.dir, &["rev-parse", "--verify", "mesh/task-1"]); // the branch stays

    std::fs::write(r.worktree("task-2").join("docs/draft.md"), "uncommitted work").unwrap();
    let out = r.run(&["task", "cancel", "task-2"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not removed"));
    assert!(r.worktree("task-2").join("docs/draft.md").exists(), "changes are never lost");
    assert!(r.err(&["task", "cancel", "task-2"]).contains("bad_state"));
}

#[test]
fn stop_refuses_with_running_tasks_and_force_blocks_them() {
    let r = setup("stopforce");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    assert!(r.err(&["stop"]).contains("tasks_running"));
    r.ok(&["stop", "--force"]);
    r.start();
    let t = state(&r, "task-1");
    assert_eq!(
        (t["state"].as_str(), t["assignee"].as_str()),
        (Some("blocked"), Some("a-1")),
        "lease intact after the restart"
    );
    assert_eq!(t["reason"], "forced stop");
    assert!(r.err(&["task", "claim", "task-1", "--agent", "b-1"]).contains("bad_state"));
    assert_eq!(r.json(&["task", "retry", "task-1", "--agent", "a-1"])["task"]["state"], "running");
}

#[test]
fn drain_waits_for_running_tasks_and_cancels_on_timeout() {
    let r = setup("drain");
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "new", "Docs", "--paths", "docs"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);

    // timeout: the drain is cancelled and the broker stays operational
    assert!(r.err(&["stop", "--drain", "--timeout", "1s"]).contains("drain_cancelled"));
    r.ok(&["task", "claim", "task-2", "--agent", "b-1"]);
    r.ok(&["task", "block", "task-2", "pause", "--agent", "b-1"]);

    // successful drain: it closes as soon as the last task leaves running
    let dir = r.dir.clone();
    let stopper = std::thread::spawn(move || {
        Command::new(EXE).args(["stop", "--drain", "--timeout", "60s"]).current_dir(dir).output().unwrap()
    });
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert!(r.err(&["task", "retry", "task-2", "--agent", "b-1"]).contains("draining"));
    let notice = r.json(&["inbox", "a-1", "--limit", "50"]);
    assert!(
        notice["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["body"]["text"].as_str().unwrap_or("").contains("stop requested"))
    );
    r.ok(&["task", "block", "task-1", "stopped for the stop", "--agent", "a-1"]);
    let out = stopper.join().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(r.run(&["status"]).status.code(), Some(3), "broker stopped");
}

#[test]
fn json_errors_are_one_line_on_stdout_with_a_stable_code() {
    let r = setup("jsonerr");
    let out = r.run(&["task", "show", "task-9", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((v["ok"].as_bool(), v["error"].as_str()), (Some(false), Some("unknown_task")));
    let out = r.run(&["task", "frobnica", "--json"]);
    assert_eq!(out.status.code(), Some(2), "usage error, detected by the client");
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["error"], "usage");
    let v: Value = serde_json::from_str(r.ok(&["start", "--json"]).trim()).unwrap();
    assert_eq!(v["already_running"], true);
}
