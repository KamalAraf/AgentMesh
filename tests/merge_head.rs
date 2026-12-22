//! The merge takes the commit `task done` checked, never a branch tip that moved afterwards.

mod common;

use common::{TestRepo, commit_file, git};

fn setup(name: &str) -> (TestRepo, String) {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "a\n", "init src");
    r.start();
    for agent in ["a-1", "r-1"] {
        r.ok(&["add", agent, "--provider", "x"]);
    }
    let id = r.json(&["task", "new", "Feature", "--paths", "src"])["task"]["id"].as_str().unwrap().to_string();
    r.ok(&["task", "claim", &id, "--agent", "a-1"]);
    commit_file(&r.worktree(&id), "src/b.rs", "b\n", "feat: b\n\nAgentMesh-Agent: a-1");
    r.ok(&["task", "done", &id, "--agent", "a-1"]);
    (r, id)
}

#[test]
fn commits_after_done_are_never_merged_unchecked() {
    let (r, id) = setup("head-moved");
    let wt = r.worktree(&id);
    let checked = git(&wt, &["rev-parse", "HEAD"]);
    assert_eq!(r.json(&["task", "show", &id])["task"]["head"], checked.as_str());
    r.ok(&["review", &id, "approve", "ok", "--agent", "r-1"]);

    commit_file(&wt, "src/.env", "SECRET=1\n", "chore: env\n\nAgentMesh-Agent: a-1");
    let e = r.err(&["merge", "preview"]);
    assert!(e.contains("branch moved after task done: run task done again"), "{e}");
    // done again checks the new commits: the secret is refused.
    assert!(r.err(&["task", "done", &id, "--agent", "a-1"]).contains("deny_paths"));

    git(&wt, &["reset", "-q", "--hard", &checked]);
    assert!(r.err(&["task", "done", &id, "--agent", "a-1"]).contains("no commit since task done"));
    r.json(&["merge", "preview"]);
    r.ok(&["merge", "apply", "--yes"]);
    assert!(r.dir.join("src/b.rs").exists() && !r.dir.join("src/.env").exists());
}

#[test]
fn done_again_after_approval_needs_a_new_review() {
    let (r, id) = setup("head-redone");
    r.ok(&["review", &id, "approve", "ok", "--agent", "r-1"]);
    let wt = r.worktree(&id);
    commit_file(&wt, "src/c.rs", "c\n", "feat: c\n\nAgentMesh-Agent: a-1");

    r.ok(&["task", "done", &id, "--agent", "a-1"]);
    let t = r.json(&["task", "show", &id])["task"].clone();
    assert_eq!(t["state"], "waiting_review");
    assert_eq!(t["head"], git(&wt, &["rev-parse", "HEAD"]).as_str());

    let diff = r.ok(&["task", "diff", &id]);
    assert!(diff.starts_with("git diff ") && diff.contains("src/b.rs") && diff.contains("src/c.rs"), "{diff}");
    assert!(diff.contains("2 files changed"), "{diff}");
}
