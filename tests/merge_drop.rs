//! Regression tests for dropping stale merge resolve tasks.

mod common;

use common::{EXE, TestRepo, commit_file, git};
use std::process::Command;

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

fn conflict(r: &TestRepo) -> (String, String) {
    let original = implement(r, "Line", "src", "a-1", "src/a.rs", "agent line\n");
    r.ok(&["review", &original, "approve", "checked", "the", "changes", "--agent", "r-1"]);
    commit_file(&r.dir, "src/a.rs", "user line\n", "user change");
    let p = r.json(&["merge", "preview"]);
    assert_eq!(p["conflict"]["task"], original);
    (original, p["conflict"]["resolve"].as_str().unwrap().to_string())
}

#[test]
fn drop_cancels_resolve_clears_preview_and_retries_original_preview() {
    let r = setup("merge-drop");
    let (original, resolve) = conflict(&r);
    let other = implement(&r, "Docs", "docs", "b-1", "docs/change.md", "other\n");
    r.ok(&["review", &other, "approve", "checked", "the", "changes", "--agent", "r-1"]);

    let clean = r.json(&["merge", "preview"]);
    assert_eq!(clean["clean"], true);
    assert_eq!(clean["steps"], serde_json::json!([other]));
    assert!(!git(&r.dir, &["show-ref", "--verify", "refs/agentmesh/preview"]).is_empty());

    let dropped = r.json(&["merge", "drop", &resolve]);
    assert_eq!(dropped["task"]["state"], "cancelled");
    assert_eq!(r.json(&["task", "show", &resolve])["task"]["state"], "cancelled");
    assert!(dropped["message"].as_str().unwrap().contains(&original));
    assert!(dropped["warnings"].as_array().unwrap().is_empty(), "{dropped}");
    assert!(git(&r.dir, &["branch", "--list", &format!("mesh/resolve-{original}")]).is_empty());
    assert!(git(&r.dir, &["for-each-ref", "--format=%(refname)", "refs/agentmesh/preview"]).is_empty());

    let old_preview = r.err(&["merge", "apply", "--yes"]);
    assert!(old_preview.contains("no applicable preview"), "{old_preview}");

    let retried = r.json(&["merge", "preview"]);
    assert_eq!(retried["conflict"]["task"], original);
    assert_ne!(retried["conflict"]["resolve"], resolve);
    assert!(r.events().iter().any(|e| {
        e["kind"] == "system"
            && e["room"] == original
            && e["body"]["text"]
                .as_str()
                .is_some_and(|text| text.contains(&resolve) && text.contains("previewed again"))
    }));
}

#[test]
fn drop_keeps_a_resolve_branch_that_is_checked_out() {
    let r = setup("merge-drop-worktree");
    let (original, resolve) = conflict(&r);
    r.ok(&["task", "claim", &resolve, "--agent", "a-1"]);
    let branch = format!("mesh/resolve-{original}");
    let dropped = r.json(&["merge", "drop", &resolve]);

    assert_eq!(dropped["task"]["state"], "cancelled");
    assert!(
        dropped["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| { w.as_str().is_some_and(|text| text.contains(&branch) && text.contains("checked out")) }),
        "{dropped}"
    );
    assert!(git(&r.dir, &["branch", "--list", &branch]).contains(&branch));
}

#[test]
fn drop_is_guarded_as_a_user_only_cli_action() {
    let r = setup("merge-drop-user-only");
    let (_, resolve) = conflict(&r);
    let out = Command::new(EXE)
        .args(["merge", "drop", &resolve])
        .current_dir(&r.dir)
        .env("AGENTMESH_AGENT", "a-1")
        .env_remove("AGENTMESH_AS_USER")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("only the user may run this"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn drop_rejects_non_resolve_tasks() {
    let r = setup("merge-drop-non-resolve");
    let task = r.json(&["task", "new", "Normal task", "--paths", "src"])["task"]["id"].as_str().unwrap().to_string();

    let error = r.err(&["merge", "drop", &task]);
    assert!(error.contains("is not a resolve task"), "{error}");
}
