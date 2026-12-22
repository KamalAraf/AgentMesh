//! Repository checks performed when the broker starts.

mod common;

use common::{TestRepo, git};

#[test]
fn start_ignores_its_state_without_touching_the_tree() {
    let repo = TestRepo::new("exclude", false);

    repo.start();

    assert!(std::fs::read_to_string(repo.dir.join(".git/info/exclude")).unwrap().contains(".agentmesh/*"));
    assert_eq!(git(&repo.dir, &["status", "--porcelain"]), "", "nothing to commit after start");
    // Task worktrees share the exclude file of the main repository.
    let out = repo.run(&["task", "new", "All", "--paths", "."]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    repo.ok(&["add", "a-1", "--provider", "claude"]);
    repo.ok(&["task", "claim", "task-1", "--agent", "a-1"]);
    assert_eq!(git(&repo.worktree("task-1"), &["check-ignore", ".agentmesh/tokens.json"]), ".agentmesh/tokens.json");

    repo.ok(&["stop", "--force"]);
}
