//! `base_behind` in task show/list and the non-blocking base conflict warning at done.

mod common;

use common::{TestRepo, commit_file};

#[test]
fn base_behind_and_conflict_warning() {
    let r = TestRepo::new("base-behind", true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    r.start();
    r.ok(&["add", "a-1", "--provider", "x"]);
    r.ok(&["task", "new", "Work", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    assert_eq!(r.json(&["task", "show", "task-1"])["task"]["base_behind"], 0);
    assert!(!r.ok(&["task", "list"]).contains("base +"));

    // base moves by two commits, one of them touching the task's file
    commit_file(&r.dir, "src/b.rs", "b", "base 1");
    commit_file(&r.dir, "src/a.rs", "base", "base 2");
    assert_eq!(r.json(&["task", "show", "task-1"])["task"]["base_behind"], 2);
    assert!(r.ok(&["task", "list"]).contains("base +2"));
    assert!(r.ok(&["task", "show", "task-1"]).contains("+2 commits since the fork point"));

    // conflicting change on the branch: done still passes, with a warning naming the file
    let wt = r.worktree("task-1");
    commit_file(&wt, "src/a.rs", "mine", "work\n\nAgentMesh-Agent: a-1");
    let d = r.json(&["task", "done", "task-1", "--agent", "a-1"]);
    assert_eq!(d["task"]["state"], "waiting_review");
    let w: Vec<&str> = d["warnings"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
    assert!(w.iter().any(|x| x.starts_with("conflicts with main in: src/a.rs.")), "{w:?}");
}

#[test]
fn no_conflict_no_warning() {
    let r = TestRepo::new("base-clean", true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    r.start();
    r.ok(&["add", "a-1", "--provider", "x"]);
    r.ok(&["task", "new", "Work", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    commit_file(&r.dir, "src/b.rs", "b", "base 1");
    commit_file(&r.worktree("task-1"), "src/a.rs", "mine", "work\n\nAgentMesh-Agent: a-1");
    let d = r.json(&["task", "done", "task-1", "--agent", "a-1"]);
    assert!(!d["warnings"].to_string().contains("conflicts"), "{}", d["warnings"]);
}
