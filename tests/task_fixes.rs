//! Task fixes: done scope after merging base (B6), reviewer cannot claim (B5), cancelled deps (B7).

mod common;

use common::{TestRepo, commit_file, git};

fn setup(name: &str) -> TestRepo {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    commit_file(&r.dir, "docs/readme.md", "docs", "init docs");
    r.start();
    r.ok(&["add", "a-1", "--provider", "x"]);
    r.ok(&["add", "b-1", "--provider", "x"]);
    r
}

/// Base moves on with files outside the task scope, and the assignee merges it into the branch.
fn merge_base_into_branch(r: &TestRepo) -> std::path::PathBuf {
    commit_file(&r.dir, "docs/new.md", "new", "docs on main");
    let wt = r.worktree("task-1");
    git(&wt, &["merge", "-q", "--no-ff", "main", "-m", "merge main\n\nAgentMesh-Agent: a-1"]);
    wt
}

#[test]
fn done_scope_ignores_base_merged_into_the_branch() {
    let r = setup("fix-scope");
    r.ok(&["task", "new", "Src", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    let wt = r.worktree("task-1");
    commit_file(&wt, "src/b.rs", "b", "feat: b\n\nAgentMesh-Agent: a-1");
    merge_base_into_branch(&r);
    let v = r.json(&["task", "done", "task-1", "--agent", "a-1"]);
    assert_eq!(v["task"]["state"], "waiting_review");
    assert!(v["warnings"][0].as_str().unwrap().contains("1 file"), "{v}");
}

#[test]
fn done_refuses_a_branch_with_only_the_base_merged() {
    let r = setup("fix-empty");
    r.ok(&["task", "new", "Src", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    merge_base_into_branch(&r);
    assert!(r.err(&["task", "done", "task-1", "--agent", "a-1"]).contains("no commit"));
}

#[test]
fn designated_reviewer_cannot_claim() {
    let r = setup("fix-reviewer");
    r.ok(&["task", "new", "Src", "--paths", "src", "--reviewer", "b-1"]);
    let e = r.err(&["task", "claim", "task-1", "--agent", "b-1"]);
    assert!(e.contains("forbidden") && e.contains("reviewer"), "{e}");
    let v = r.json(&["task", "claim", "task-1", "--agent", "a-1"]);
    assert_eq!(v["task"]["reviewer"], "b-1");
}

#[test]
fn cancelled_dependency_is_rejected_and_announced() {
    let r = setup("fix-deps");
    r.ok(&["task", "new", "First", "--paths", "src"]);
    r.ok(&["task", "new", "Second", "--paths", "docs", "--depends", "task-1", "--agent", "a-1"]);
    r.ok(&["task", "cancel", "task-1"]);

    let e = r.err(&["task", "claim", "task-2", "--agent", "b-1"]);
    assert!(e.contains("deps_cancelled") && e.contains("task-1"), "{e}");
    assert!(r.err(&["task", "new", "Third", "--paths", "x", "--depends", "task-1"]).contains("cancelled"));

    let notice =
        r.events().into_iter().find(|e| e["body"]["action"] == "dep_cancelled").expect("dependent thread told");
    assert_eq!(notice["room"], "task-2");
    assert_eq!(notice["to"][0], "a-1");
}

#[test]
fn non_ascii_paths_are_checked_as_written() {
    let r = setup("fix-unicode");
    r.ok(&["task", "new", "Src", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    let wt = r.worktree("task-1");
    commit_file(&wt, "src/café.rs", "c", "feat: café\n\nAgentMesh-Agent: a-1");
    r.ok(&["task", "done", "task-1", "--agent", "a-1"]);

    r.ok(&["task", "new", "Keys", "--paths", "keys"]);
    r.ok(&["task", "claim", "task-2", "--agent", "b-1"]);
    commit_file(&r.worktree("task-2"), "keys/clé.pem", "k", "feat: key\n\nAgentMesh-Agent: b-1");
    let e = r.err(&["task", "done", "task-2", "--agent", "b-1"]);
    assert!(e.contains("deny_paths") && e.contains("keys/clé.pem"), "{e}");
}
