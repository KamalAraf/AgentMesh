//! Regression tests for merge review, resolve ancestry, skipped previews, and apply.

mod common;

use common::{TestRepo, commit_file, git};

fn setup(name: &str) -> TestRepo {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "original line\n", "init src");
    commit_file(&r.dir, "docs/readme.md", "docs\n", "init docs");
    r.start();
    for agent in ["a-1", "b-1", "r-1"] {
        r.ok(&["add", agent, "--provider", "x"]);
    }
    r
}

fn implement(r: &TestRepo, title: &str, paths: &str, agent: &str, file: &str, content: &str) -> String {
    let id = r.json(&["task", "new", title, "--paths", paths])["task"]["id"].as_str().unwrap().to_string();
    r.ok(&["task", "claim", &id, "--agent", agent]);
    commit_file(&r.worktree(&id), file, content, &format!("feat: {title}\n\nAgentMesh-Agent: {agent}"));
    r.ok(&["task", "done", &id, "--agent", agent]);
    id
}

fn approve(r: &TestRepo, id: &str) {
    r.ok(&["review", id, "approve", "checked", "the", "changes", "--agent", "r-1"]);
}

fn conflict(r: &TestRepo, agent: &str) -> (String, String) {
    let original = implement(r, "Line", "src", agent, "src/a.rs", "agent line\n");
    approve(r, &original);
    commit_file(&r.dir, "src/a.rs", "user line\n", "user change");
    let p = r.json(&["merge", "preview"]);
    assert_eq!(p["conflict"]["task"], original);
    (original, p["conflict"]["resolve"].as_str().unwrap().to_string())
}

fn resolve_conflict(r: &TestRepo, original: &str, resolve: &str, agent: &str) {
    r.ok(&["task", "claim", resolve, "--agent", agent]);
    let wt = r.worktree(resolve);
    let merged = std::process::Command::new("git")
        .args(["merge", &format!("mesh/{original}")])
        .current_dir(&wt)
        .output()
        .unwrap();
    assert!(!merged.status.success(), "the resolve branch must conflict with the original");
    std::fs::write(wt.join("src/a.rs"), "combined line\n").unwrap();
    git(&wt, &["add", "src/a.rs"]);
    git(&wt, &["commit", "-q", "-m", "resolve conflict\n\nAgentMesh-Agent: a-1"]);
    r.ok(&["task", "done", resolve, "--agent", agent]);
    approve(r, resolve);
}

#[test]
fn changes_review_blocks_when_assignee_has_an_active_task() {
    let r = setup("busy-review");
    let reviewed = implement(&r, "Review me", "src", "a-1", "src/review.rs", "review\n");
    let busy = r.json(&["task", "new", "Active", "--paths", "docs"])["task"]["id"].as_str().unwrap().to_string();
    r.ok(&["task", "claim", &busy, "--agent", "a-1"]);

    r.ok(&["review", &reviewed, "changes", "add", "a", "test", "--agent", "r-1"]);

    let t = r.json(&["task", "show", &reviewed])["task"].clone();
    assert_eq!(t["state"], "blocked");
    assert_eq!(t["reason"], "changes requested: add a test");
    let inbox = r.json(&["inbox", "a-1", "--limit", "50"]);
    let expected = format!("{reviewed} needs changes: add a test. Finish {busy} first, then retry {reviewed}.");
    assert!(
        inbox["messages"].as_array().unwrap().iter().any(|m| m["kind"] == "system" && m["body"]["text"] == expected),
        "{inbox}"
    );
    r.ok(&["task", "cancel", &busy, "--yes"]);
    r.ok(&["task", "retry", &reviewed, "--agent", "a-1"]);
    assert_eq!(r.json(&["task", "show", &reviewed])["task"]["state"], "running");
}

#[test]
fn approved_resolve_must_contain_the_original_branch_tip() {
    let r = setup("resolve-ancestry");
    let (original, resolve) = conflict(&r, "a-1");
    r.ok(&["task", "claim", &resolve, "--agent", "a-1"]);
    commit_file(&r.worktree(&resolve), "src/fix.rs", "not a merge\n", "unrelated resolve");
    r.ok(&["task", "done", &resolve, "--agent", "a-1"]);
    approve(&r, &resolve);

    let p = r.json(&["merge", "preview"]);
    assert_eq!(p["clean"], false);
    assert_eq!(p["skipped"][0]["task"], original);
    assert_eq!(p["skipped"][0]["resolve"], resolve);
    assert!(
        p["skipped"][0]["reason"].as_str().unwrap().contains("resolve branch must contain the original task tip"),
        "{p}"
    );
}

#[test]
fn preview_skips_a_waiting_resolve_and_continues_with_other_approved_tasks() {
    let r = setup("skip-waiting");
    let (original, resolve) = conflict(&r, "a-1");
    let other = implement(&r, "Docs", "docs", "b-1", "docs/change.md", "other\n");
    approve(&r, &other);

    let p = r.json(&["merge", "preview"]);
    assert_eq!(p["clean"], true);
    assert_eq!(p["steps"], serde_json::json!([other]));
    assert_eq!(p["skipped"][0]["task"], original);
    assert_eq!(p["skipped"][0]["resolve"], resolve);
    assert_eq!(p["skipped"][0]["reason"], format!("{resolve} is waiting for approval"));
}

#[test]
fn apply_does_not_uncancel_an_original_task() {
    let r = setup("cancelled-original");
    let (original, resolve) = conflict(&r, "a-1");
    resolve_conflict(&r, &original, &resolve, "a-1");
    r.json(&["merge", "preview"]);

    r.ok(&["task", "cancel", &original, "--yes"]);
    let applied = r.json(&["merge", "apply", "--yes"]);

    assert_eq!(applied["merged"], serde_json::json!([resolve]));
    assert!(
        applied["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| { w.as_str().is_some_and(|text| text.contains(&original) && text.contains("stayed cancelled")) }),
        "{applied}"
    );
    assert_eq!(r.json(&["task", "show", &original])["task"]["state"], "cancelled");
}

#[test]
fn preview_explains_when_a_resolve_branch_is_checked_out_elsewhere() {
    let r = setup("resolve-checked-out");
    let original = implement(&r, "Line", "src", "a-1", "src/a.rs", "agent line\n");
    approve(&r, &original);
    commit_file(&r.dir, "src/a.rs", "user line\n", "user change");

    let branch = format!("mesh/resolve-{original}");
    git(&r.dir, &["branch", &branch]);
    let worktree = r.dir.join("leftover-resolve");
    git(&r.dir, &["worktree", "add", worktree.to_str().unwrap(), &branch]);

    let error = r.err(&["merge", "preview"]);
    let expected_path = worktree.to_string_lossy().replace('\\', "/");
    assert!(error.contains(&expected_path), "{error}");
    assert!(error.contains("git worktree remove") && error.contains("git worktree prune"), "{error}");
}
