//! Integration tests for review and merge (phase 4): cumulative preview, conflicts resolved by a
//! `resolve` task, fast-forward apply with all the checks.

mod common;

use common::{EXE, TestRepo, commit_file, git};
use std::process::Command;

/// Repository with `src/` and `docs/`, broker started, two implementers and a reviewer.
fn setup(name: &str) -> TestRepo {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "original line\n", "init src");
    commit_file(&r.dir, "docs/readme.md", "docs\n", "init docs");
    r.start();
    for a in ["a-1", "b-1", "r-1"] {
        r.ok(&["add", a, "--provider", "x"]);
    }
    r
}

/// Creates a task, has `agent` implement it (one commit on `file`) and hands it in.
fn implement(r: &TestRepo, title: &str, paths: &str, agent: &str, file: &str, content: &str) -> String {
    let id = r.json(&["task", "new", title, "--paths", paths])["task"]["id"].as_str().unwrap().to_string();
    r.ok(&["task", "claim", &id, "--agent", agent]);
    commit_file(&r.worktree(&id), file, content, &format!("feat: {title}\n\nAgentMesh-Agent: {agent}"));
    r.ok(&["task", "done", &id, "--agent", agent]);
    id
}

fn approve(r: &TestRepo, id: &str) {
    r.ok(&["review", id, "approve", "diff", "read,", "tests", "green", "--agent", "r-1"]);
}

fn state(r: &TestRepo, id: &str) -> String {
    r.json(&["task", "show", id])["task"]["state"].as_str().unwrap().to_string()
}

fn has_preview(r: &TestRepo) -> bool {
    Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "refs/agentmesh/preview"])
        .current_dir(&r.dir)
        .status()
        .unwrap()
        .success()
}

#[test]
fn review_rules() {
    let r = setup("review");
    let id = implement(&r, "Network", "src", "a-1", "src/b.rs", "b");
    assert!(r.err(&["review", &id, "approve", "ok", "--agent", "a-1"]).contains("forbidden"), "no self-review");
    assert!(r.err(&["review", &id, "approve", "--agent", "r-1"]).contains("bad_request"), "a note is required");
    assert!(r.err(&["review", &id, "maybe", "bogus", "--agent", "r-1"]).contains("bad_request"));

    r.ok(&["review", &id, "changes", "add", "a", "test", "--agent", "r-1"]);
    assert_eq!(state(&r, &id), "running");
    let inbox = r.json(&["inbox", "a-1", "--limit", "50"]);
    let last = inbox["messages"].as_array().unwrap().last().unwrap().clone();
    assert!(last["body"]["text"].as_str().unwrap().contains("add a test"), "{last}");

    commit_file(&r.worktree(&id), "src/b_test.rs", "t", "test: b\n\nAgentMesh-Agent: a-1");
    r.ok(&["task", "done", &id, "--agent", "a-1"]);
    assert!(r.err(&["review", &id, "approve", "ok", "--agent", "b-1"]).contains("the reviewer of"));
    approve(&r, &id);
    assert_eq!(state(&r, &id), "approved");
}

#[test]
fn preview_is_cumulative_and_apply_lands_exactly_the_preview() {
    let r = setup("apply");
    let t1 = implement(&r, "Network", "src", "a-1", "src/net.rs", "net");
    let t2 = implement(&r, "Docs", "docs", "b-1", "docs/net.md", "doc");
    approve(&r, &t1);
    approve(&r, &t2);
    let main_before = git(&r.dir, &["rev-parse", "main"]);

    let p = r.json(&["merge", "preview"]);
    assert_eq!(p["clean"], true);
    assert_eq!(p["steps"], serde_json::json!([t1, t2]));
    assert_eq!(git(&r.dir, &["rev-parse", "main"]), main_before, "the preview does not touch the repository");
    assert!(git(&r.dir, &["status", "--porcelain"]).is_empty());

    // merge commit in the user's name, with the trailers of whoever implemented and approved
    let log = git(&r.dir, &["log", "--format=%ae|%B", "-1", "refs/agentmesh/preview"]);
    assert!(log.starts_with("test@example.invalid|mesh: merge task-2"), "{log}");
    assert!(log.contains("AgentMesh-Task: task-2") && log.contains("Reviewed-by: r-1"), "{log}");

    // without confirmation nothing happens
    let out = Command::new(EXE)
        .args(["merge", "apply"])
        .current_dir(&r.dir)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("cancelled"));
    assert!(r.err(&["review", &t1, "approve", "ok", "--agent", "r-1"]).contains("bad_state"));

    let preview_head = git(&r.dir, &["rev-parse", "refs/agentmesh/preview"]);
    let v = r.json(&["merge", "apply", "--yes"]);
    assert_eq!(v["merged"], serde_json::json!([t1, t2]));
    assert_eq!(git(&r.dir, &["rev-parse", "main"]), preview_head, "applied exactly the preview");
    assert!(r.dir.join("src/net.rs").exists() && r.dir.join("docs/net.md").exists());
    assert_eq!((state(&r, &t1), state(&r, &t2)), ("merged".into(), "merged".into()));
    assert!(!r.worktree(&t1).exists(), "clean worktree removed after the merge");
    assert!(!has_preview(&r));
    // a task that depends on task-1 can now be claimed
    let dep = r.json(&["task", "new", "Later", "--paths", "src/later", "--depends", &t1])["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    r.ok(&["task", "claim", &dep, "--agent", "a-1"]);
}

#[test]
fn apply_refuses_when_anything_changed_after_the_preview() {
    let r = setup("stale");
    let t1 = implement(&r, "Network", "src", "a-1", "src/net.rs", "net");
    approve(&r, &t1);
    r.ok(&["merge", "preview"]);

    std::fs::write(r.dir.join("docs/readme.md"), "uncommitted").unwrap();
    assert!(r.err(&["merge", "apply", "--yes"]).contains("dirty_tree"));
    git(&r.dir, &["checkout", "--", "docs/readme.md"]);

    commit_file(&r.worktree(&t1), "src/net.rs", "changed after the preview", "fix: net\n\nAgentMesh-Agent: a-1");
    assert!(r.err(&["merge", "apply", "--yes"]).contains("stale_preview"));
    // The new commit was neither checked nor reviewed: done and approve again.
    assert!(r.err(&["merge", "preview"]).contains("branch moved after task done"));
    r.ok(&["task", "done", &t1, "--agent", "a-1"]);
    approve(&r, &t1);

    r.ok(&["merge", "preview"]);
    git(&r.dir, &["checkout", "-q", "-b", "other"]);
    assert!(r.err(&["merge", "apply", "--yes"]).contains("wrong_branch"));
    git(&r.dir, &["checkout", "-q", "main"]);
    r.ok(&["merge", "apply", "--yes"]);
    assert_eq!(std::fs::read_to_string(r.dir.join("src/net.rs")).unwrap(), "changed after the preview");
}

#[test]
fn conflict_with_the_base_is_resolved_by_a_resolve_task() {
    let r = setup("conflict");
    let t1 = implement(&r, "Line", "src", "a-1", "src/a.rs", "agent's line\n");
    approve(&r, &t1);
    r.ok(&["merge", "preview"]);
    assert!(has_preview(&r));

    // the user changes the same line on the base: the previous preview is no longer valid
    commit_file(&r.dir, "src/a.rs", "user's line\n", "fix: line");
    assert!(r.err(&["merge", "apply", "--yes"]).contains("stale_preview"));

    let p = r.json(&["merge", "preview"]);
    assert_eq!(p["clean"], false);
    assert!(!has_preview(&r), "a conflicting preview deletes the previous one");
    assert!(r.err(&["merge", "apply", "--yes"]).contains("no_preview"));
    assert_eq!(p["conflict"]["files"], serde_json::json!(["src/a.rs"]));
    let resolve = p["conflict"]["resolve"].as_str().unwrap().to_string();
    let base = git(&r.dir, &["rev-parse", "main"]);
    assert_eq!(git(&r.dir, &["rev-parse", &format!("mesh/resolve-{t1}")]), base);
    // the author of the original task is notified
    let inbox = r.json(&["inbox", "a-1", "--limit", "50"]);
    assert!(
        inbox["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["body"]["text"].as_str().unwrap_or("").contains(&resolve))
    );
    // a second preview does not create another resolve: it waits for the existing one
    let again = r.json(&["merge", "preview"]);
    assert_eq!(again["waiting"]["resolve"], resolve.as_str());

    // the agent resolves in the resolve worktree: merge, conflict, resolution, commit
    r.ok(&["task", "claim", &resolve, "--agent", "a-1"]);
    let wt = r.worktree(&resolve);
    let merged = Command::new("git").args(["merge", &format!("mesh/{t1}")]).current_dir(&wt).output().unwrap();
    assert!(!merged.status.success(), "the merge must conflict");
    std::fs::write(wt.join("src/a.rs"), "user's and agent's line\n").unwrap();
    git(&wt, &["add", "src/a.rs"]);
    git(&wt, &["commit", "-q", "-m", "fix: resolve the conflict on a.rs\n\nAgentMesh-Agent: a-1"]);
    r.ok(&["task", "done", &resolve, "--agent", "a-1"]);
    approve(&r, &resolve);

    let p = r.json(&["merge", "preview"]);
    assert_eq!((p["clean"].as_bool(), &p["steps"]), (Some(true), &serde_json::json!([resolve])));
    let v = r.json(&["merge", "apply", "--yes"]);
    assert_eq!(v["merged"], serde_json::json!([resolve, t1]));
    // git on Windows (core.autocrlf) may write CRLF in the working tree
    assert_eq!(
        std::fs::read_to_string(r.dir.join("src/a.rs")).unwrap().replace("\r\n", "\n"),
        "user's and agent's line\n"
    );
    assert_eq!(state(&r, &t1), "merged");
}

#[test]
fn preview_refuses_to_invent_an_identity() {
    let r = TestRepo::new("identity", true);
    commit_file(&r.dir, "src/a.rs", "a", "init");
    // broker without global or system config: only the repository's counts
    let empty = r.dir.join("empty.gitconfig");
    let started = Command::new(EXE)
        .args(["start", "--background"])
        .current_dir(&r.dir)
        .env("GIT_CONFIG_GLOBAL", &empty)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(started.status.success());
    r.ok(&["add", "a-1", "--provider", "x"]);
    r.ok(&["add", "r-1", "--provider", "x"]);
    let id = implement(&r, "Network", "src", "a-1", "src/b.rs", "b");
    r.ok(&["review", &id, "approve", "ok", "--agent", "r-1"]);
    git(&r.dir, &["config", "--unset", "user.email"]);
    assert!(r.err(&["merge", "preview"]).contains("user.email"));
    assert!(!has_preview(&r));
}
