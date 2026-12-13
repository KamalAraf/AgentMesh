//! `task paths`: the user widens a task's scope; the done trailer warning.

mod common;

use common::{EXE, TestRepo, commit_file, git};
use std::process::Command;

fn setup(name: &str) -> TestRepo {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    commit_file(&r.dir, "docs/readme.md", "docs", "init docs");
    r.start();
    r.ok(&["add", "a-1", "--provider", "x"]);
    r.ok(&["task", "new", "Network", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    r
}

#[test]
fn user_widens_scope_and_done_passes() {
    let r = setup("paths-widen");
    let wt = r.worktree("task-1");
    commit_file(&wt, "docs/readme.md", "new docs", "docs\n\nAgentMesh-Agent: a-1");
    let e = r.err(&["task", "done", "task-1", "--agent", "a-1"]);
    assert!(e.contains("agentmesh task paths task-1 --add"), "{e}");

    // only the user: the broker refuses an agent, the CLI guard refuses a non-user process
    assert!(r.err(&["task", "paths", "task-1", "--add", "docs", "--agent", "a-1"]).contains("forbidden"));
    let out = Command::new(EXE)
        .args(["task", "paths", "task-1", "--add", "docs"])
        .current_dir(&r.dir)
        .env_remove("AGENTMESH_AS_USER")
        .env("AGENTMESH_AGENT", "a-1")
        .output()
        .unwrap();
    assert!(!out.status.success());

    assert!(r.err(&["task", "paths", "task-1"]).contains("--add"));
    let t = r.json(&["task", "paths", "task-1", "--add", "docs,src"]);
    assert_eq!(t["task"]["paths"], serde_json::json!(["src", "docs"]));
    let inbox = r.json(&["inbox", "a-1"]);
    let last = inbox["messages"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["body"]["action"], "paths");

    // one commit without the trailer: the warning lists only it, no empty entries
    commit_file(&wt, "src/a.rs", "b", "untagged");
    let untagged = git(&wt, &["rev-parse", "--short", "HEAD"]);
    let d = r.json(&["task", "done", "task-1", "--agent", "a-1"]);
    let w: Vec<&str> = d["warnings"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
    assert!(w.contains(&format!("commits without an AgentMesh-Agent trailer: {untagged}").as_str()), "{w:?}");
}

#[test]
fn paths_rules() {
    let r = setup("paths-rules");
    assert!(r.err(&["task", "paths", "task-1", "--rm", "src"]).contains("bad_request"), "no empty scope");
    assert!(r.err(&["task", "paths", "task-1", "--add", "../x"]).contains("bad_request"));
    let t = r.json(&["task", "paths", "task-1", "--add", "docs", "--rm", "src"]);
    assert_eq!(t["task"]["paths"], serde_json::json!(["docs"]));
    r.ok(&["task", "cancel", "task-1"]);
    assert!(r.err(&["task", "paths", "task-1", "--add", "src"]).contains("bad_state"));
    // the scope survives a broker restart (replay)
    r.ok(&["stop"]);
    r.start();
    assert_eq!(r.json(&["task", "show", "task-1"])["task"]["paths"], serde_json::json!(["docs"]));
}
