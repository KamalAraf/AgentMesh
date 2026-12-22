//! Task: model, path rules and git operations (worktree, checks at `done`).
//! State transitions are applied by the broker; here only pure logic and git calls.

use crate::repo::{self, Repo};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const OPEN: &str = "open";
pub const CLAIMED: &str = "claimed";
pub const RUNNING: &str = "running";
pub const BLOCKED: &str = "blocked";
pub const WAITING_REVIEW: &str = "waiting_review";
pub const APPROVED: &str = "approved";
pub const MERGED: &str = "merged";
pub const CANCELLED: &str = "cancelled";

/// States in which the assignee holds the worktree lease.
pub const LEASED: &[&str] = &[CLAIMED, RUNNING, BLOCKED];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Task {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub done_when: String,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    pub state: String,
    pub created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<String>,
    /// Role required to claim (and given to the task's helpers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_point: Option<String>,
    /// For a `resolve` task: the task whose conflicts it resolves (it replaces it in the merge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolves: Option<String>,
    /// Reason for the last block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Branch commit checked by `task done`: the one reviewed and merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

impl Task {
    pub fn num(&self) -> u64 {
        parse_task_id(&self.id).unwrap_or(0)
    }

    pub fn is_terminal(&self) -> bool {
        self.state == MERGED || self.state == CANCELLED
    }
}

pub fn task_id(n: u64) -> String {
    format!("task-{n}")
}

/// Accepts `task-7` and `7`.
pub fn parse_task_id(s: &str) -> Option<u64> {
    s.trim().strip_prefix("task-").unwrap_or(s.trim()).parse().ok().filter(|n| *n > 0)
}

/// Path relative to the repository root, with `/`. `.` means the whole repository.
pub fn normalize_path(p: &str) -> Result<String, String> {
    let s = p.trim().replace('\\', "/");
    let s = s.trim_start_matches("./").trim_end_matches('/');
    if s.is_empty() || s == "." {
        return Ok(".".into());
    }
    if s.starts_with('/') || s.contains(':') {
        return Err(format!("absolute path not allowed: '{p}' (use a path relative to the repository root)"));
    }
    if s.split('/').any(|c| c == ".." || c == "." || c.is_empty()) {
        return Err(format!("invalid path: '{p}'"));
    }
    Ok(s.to_string())
}

/// `scope` covers `file` if it is the same path or one of its folders. Windows ignores case.
pub fn covers(scope: &str, file: &str) -> bool {
    if scope == "." {
        return true;
    }
    let (s, f) = (scope.to_ascii_lowercase(), file.to_ascii_lowercase());
    f == s || f.starts_with(&format!("{s}/"))
}

pub fn paths_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|x| b.iter().any(|y| covers(x, y) || covers(y, x)))
}

pub fn out_of_scope(files: &[String], paths: &[String]) -> Vec<String> {
    files.iter().filter(|f| !paths.iter().any(|p| covers(p, f))).cloned().collect()
}

pub fn worktree_path(repo: &Repo, id: &str) -> PathBuf {
    repo.dir.join("worktrees").join(id)
}

pub fn branch_name(id: &str) -> String {
    format!("mesh/{id}")
}

fn git_path(p: &std::path::Path) -> String {
    p.display().to_string()
}

/// Modified or untracked files according to `git status --porcelain`.
pub fn dirty_files(dir: &std::path::Path) -> Result<Vec<String>, String> {
    let out = repo::git(dir, &["status", "--porcelain", "--untracked-files=all"])?;
    Ok(out
        .lines()
        .filter(|l| l.len() > 3)
        .map(|l| {
            let p = &l[3..];
            // rename: "old -> new"
            let p = p.rsplit(" -> ").next().unwrap_or(p);
            p.trim_matches('"').to_string()
        })
        .filter(|p| !p.starts_with(".agentmesh/"))
        .collect())
}

/// Result of preparing the worktree at claim/retry.
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub fork_point: String,
}

/// Creates or reuses the task's worktree. A task that already has a branch resumes it (with the commits
/// of the previous assignee); a worktree deleted by hand is recreated from the branch, never from base.
pub fn ensure_worktree(repo: &Repo, task: &Task, base: &str) -> Result<Worktree, String> {
    let path = worktree_path(repo, &task.id);
    if let (Some(branch), Some(fp)) = (&task.branch, &task.fork_point) {
        let alive = path.join(".git").exists() && repo::git(&path, &["rev-parse", "--is-inside-work-tree"]).is_ok();
        if !alive {
            if path.exists() {
                return Err(format!(
                    "{} exists but is not a valid git worktree: move or delete it and retry",
                    path.display()
                ));
            }
            repo::git(&repo.root, &["worktree", "prune"])?;
            repo::git(&repo.root, &["worktree", "add", &git_path(&path), branch])
                .map_err(|e| format!("recreating the worktree from branch {branch} failed: {e}"))?;
        }
        return Ok(Worktree { path, branch: branch.clone(), fork_point: fp.clone() });
    }
    let branch = branch_name(&task.id);
    if repo::git(&repo.root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok() {
        return Err(format!(
            "branch {branch} already exists but the task does not know it: rename or delete it (git branch -m/-d) and retry"
        ));
    }
    let fork_point = repo::git(&repo.root, &["rev-parse", "--verify", &format!("{base}^{{commit}}")])
        .map_err(|e| format!("base branch '{base}' not found: {e}"))?;
    if path.exists() {
        return Err(format!("{} already exists: move or delete it and retry", path.display()));
    }
    repo::git(&repo.root, &["worktree", "add", "-b", &branch, &git_path(&path), &fork_point]).map_err(|e| {
        // A failed checkout leaves the new branch behind and every later claim would refuse it:
        // delete it, only if it still points at the fork point.
        let _ = repo::git(&repo.root, &["update-ref", "-d", &format!("refs/heads/{branch}"), &fork_point]);
        format!("creating the worktree failed: {e}")
    })?;
    Ok(Worktree { path, branch, fork_point })
}

/// Checks of `task done`. Error = the task stays `running`; Ok = warnings to show.
/// Minimal glob: `*` matches any sequence. A pattern without `/` is compared with the file
/// name, one with `/` with the whole path.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some((b'*', rest)) => (0..=s.len()).any(|i| go(rest, &s[i..])),
            Some((c, rest)) => s.first().is_some_and(|x| x.eq_ignore_ascii_case(c)) && go(rest, &s[1..]),
        }
    }
    let target = if pattern.contains('/') { path } else { path.rsplit('/').next().unwrap_or(path) };
    go(pattern.as_bytes(), target.as_bytes())
}

/// Where the task's own changes up to `tip` start. Base merged into the branch: its commits and files
/// are not the task's. A resolve task forks from a preview, not from base, so there merge-base is not
/// after the fork point and fp stays.
fn baseline(repo: &Repo, fp: &str, tip: &str, base: &str) -> String {
    repo::git(&repo.root, &["merge-base", tip, base])
        .ok()
        .filter(|mb| repo::git(&repo.root, &["merge-base", "--is-ancestor", fp, mb]).is_ok())
        .unwrap_or_else(|| fp.to_string())
}

/// `git diff --stat` of the task's own changes, up to `head` once done, else up to the branch tip.
pub fn diff_stat(repo: &Repo, task: &Task, base: &str) -> Result<String, String> {
    let (Some(branch), Some(fp)) = (&task.branch, &task.fork_point) else {
        return Err(format!("{} has no branch yet", task.id));
    };
    let tip = match &task.head {
        Some(h) => h.clone(),
        None => repo::git(&repo.root, &["rev-parse", "--verify", &format!("{branch}^{{commit}}")])?,
    };
    let from = baseline(repo, fp, &tip, base);
    let stat = repo::git(&repo.root, &["diff", "--stat=120", &from, &tip])?;
    Ok(format!("git diff {} {}\n{stat}", &from[..from.len().min(12)], &tip[..tip.len().min(12)]))
}

/// `deny` are the secret-file patterns (`deny_paths`): no commit of the task may touch them.
/// Ok = the checked branch commit and the warnings to show.
pub fn check_done(repo: &Repo, task: &Task, base: &str, deny: &[String]) -> Result<(String, Vec<String>), String> {
    let (Some(branch), Some(fp)) = (&task.branch, &task.fork_point) else {
        return Err("the task has no branch: claim it first".into());
    };
    // Every check runs on this commit, the one recorded for review and merge.
    let head = repo::git(&repo.root, &["rev-parse", "--verify", &format!("{branch}^{{commit}}")])?;
    let baseline = baseline(repo, fp, &head, base);
    let path = worktree_path(repo, &task.id);
    let mut warnings = Vec::new();
    if path.exists() {
        let dirty = dirty_files(&path)?;
        if !dirty.is_empty() {
            return Err(format!(
                "uncommitted changes in the worktree ({}): commit or discard them, then repeat task done",
                dirty.join(", ")
            ));
        }
    }
    let range = format!("{baseline}..{head}");
    // A branch whose only commits merge the base in has no work of its own.
    let count: u64 = repo::git(&repo.root, &["rev-list", "--count", "--no-merges", &range])?.parse().unwrap_or(0);
    if count == 0 {
        return Err(format!("no commit on {branch} after the fork point: commit the work before task done"));
    }
    let files: Vec<String> =
        repo::git(&repo.root, &["diff", "--name-only", &baseline, &head])?.lines().map(String::from).collect();
    // All files touched by any commit: a secret added and then removed stays in the history.
    let touched = repo::git(&repo.root, &["log", "--name-only", "--format=", &range])?;
    let mut secrets: Vec<&str> =
        touched.lines().filter(|f| !f.is_empty() && deny.iter().any(|p| glob_match(p, f))).collect();
    secrets.sort_unstable();
    secrets.dedup();
    if !secrets.is_empty() {
        return Err(format!(
            "commits touch files protected by deny_paths ({}): rewrite the branch commits without those files",
            secrets.join(", ")
        ));
    }
    let outside = out_of_scope(&files, &task.paths);
    if !outside.is_empty() {
        return Err(format!(
            "files outside the task scope ({}): only {} allowed. Restore those files to the fork point state or ask the user to widen it with `agentmesh task paths {} --add <paths>`",
            outside.join(", "),
            task.paths.join(", "),
            task.id
        ));
    }
    // Identity: all commits under the user's name, without AI co-authors.
    let expected = repo::git(&repo.root, &["config", "user.email"]).map_err(|_| {
        "user.email is not configured in the repository: AgentMesh does not invent an identity".to_string()
    })?;
    let log = repo::git(&repo.root, &["log", "--format=%h%x09%ae%x09%ce", &range])?;
    let wrong: Vec<&str> = log
        .lines()
        .filter(|l| {
            let mut it = l.split('\t').skip(1);
            it.any(|e| !e.eq_ignore_ascii_case(&expected))
        })
        .map(|l| l.split('\t').next().unwrap_or(""))
        .collect();
    if !wrong.is_empty() {
        return Err(format!(
            "commits with author or committer different from {expected}: {}. Commits must be under the user's name: redo them without setting another identity",
            wrong.join(", ")
        ));
    }
    let coauth = repo::git(
        &repo.root,
        &["log", "--format=%h%x09%(trailers:key=Co-authored-by,valueonly,separator=%x2C)", &range],
    )?;
    let with_coauthor: Vec<&str> = coauth
        .lines()
        .filter(|l| l.split_once('\t').is_some_and(|(_, v)| !v.trim().is_empty()))
        .map(|l| l.split('\t').next().unwrap_or(""))
        .collect();
    if !with_coauthor.is_empty() {
        return Err(format!(
            "commits with a Co-authored-by trailer: {}. Commits are under the user's name only: remove the trailer (git commit --amend or rebase) and use only AgentMesh-Agent",
            with_coauthor.join(", ")
        ));
    }
    let tagged = repo::git(
        &repo.root,
        &["log", "--format=%h%x09%(trailers:key=AgentMesh-Agent,valueonly,separator=%x2C)", &range],
    )?;
    let untagged: Vec<&str> = tagged
        .lines()
        .filter(|l| l.split_once('\t').is_none_or(|(_, v)| v.trim().is_empty()))
        .map(|l| l.split('\t').next().unwrap_or(""))
        .collect();
    if !untagged.is_empty() {
        warnings.push(format!("commits without an AgentMesh-Agent trailer: {}", untagged.join(", ")));
    }
    if !base.is_empty()
        && let Some(conflicts) = base_conflicts(repo, base, &head)
    {
        warnings.push(format!(
            "conflicts with {base} in: {}. Merge {base} into {branch} and resolve them before review",
            conflicts.join(", ")
        ));
    }
    let n = files.len();
    let plural = |k: usize| if k == 1 { "" } else { "s" };
    warnings.insert(0, format!("{count} commit{}, {n} file{}", plural(count as usize), plural(n)));
    Ok((head, warnings))
}

/// Commits on `base` the branch does not have yet (equals fork_point..base until base is merged in).
/// Computed when shown, never stored.
pub fn base_behind(repo: &Repo, task: &Task, base: &str) -> Option<u64> {
    let branch = task.branch.as_ref().filter(|_| !base.is_empty() && !task.is_terminal())?;
    repo::git(&repo.root, &["rev-list", "--count", &format!("{branch}..{base}")]).ok()?.parse().ok()
}

/// Files that conflict when merging `branch` into `base`; None if clean or merge-tree is unavailable.
fn base_conflicts(repo: &Repo, base: &str, branch: &str) -> Option<Vec<String>> {
    let out = repo::git_cmd()
        .args(["merge-tree", "--write-tree", "--name-only", "--no-messages", base, branch])
        .current_dir(&repo.root)
        .output()
        .ok()?;
    // Exit 1 = conflicts; stdout: the tree id, then the conflicting files.
    (out.status.code() == Some(1)).then(|| {
        String::from_utf8_lossy(&out.stdout).lines().skip(1).filter(|l| !l.is_empty()).map(String::from).collect()
    })
}

/// Removes the worktree only if it has no uncommitted changes. The branch stays.
pub fn remove_worktree(repo: &Repo, id: &str) -> Result<(), String> {
    let path = worktree_path(repo, id);
    if !path.exists() {
        return Ok(());
    }
    let dirty = dirty_files(&path)?;
    if !dirty.is_empty() {
        return Err(format!("worktree {} not removed: uncommitted changes ({})", path.display(), dirty.join(", ")));
    }
    repo::git(&repo.root, &["worktree", "remove", &git_path(&path)]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_globs() {
        assert!(glob_match(".env*", "src/.env.local") && glob_match(".env*", ".env"));
        assert!(glob_match("*.pem", "certs/Server.PEM") && glob_match("*.key", "a.key"));
        assert!(!glob_match("*.key", "src/key.rs") && !glob_match(".env*", "src/my.env"));
        assert!(glob_match("config/*.json", "config/prod.json") && !glob_match("config/*.json", "prod.json"));
    }

    #[test]
    fn ids() {
        assert_eq!(parse_task_id("task-7"), Some(7));
        assert_eq!(parse_task_id("7"), Some(7));
        assert_eq!(parse_task_id("task-0"), None);
        assert_eq!(parse_task_id("x"), None);
        assert_eq!(task_id(3), "task-3");
    }

    #[test]
    fn path_normalization() {
        assert_eq!(normalize_path("src\\a.rs").unwrap(), "src/a.rs");
        assert_eq!(normalize_path("./docs/").unwrap(), "docs");
        assert_eq!(normalize_path(".").unwrap(), ".");
        assert!(normalize_path("C:\\x").is_err());
        assert!(normalize_path("/etc").is_err());
        assert!(normalize_path("a/../b").is_err());
        assert!(normalize_path("a//b").is_err());
    }

    #[test]
    fn scope_and_overlap() {
        assert!(covers("src", "src/a.rs"));
        assert!(covers("src", "src"));
        assert!(covers("SRC", "src/a.rs"));
        assert!(!covers("src", "srcx/a.rs"));
        assert!(covers(".", "anything"));
        let a = vec!["src/net".to_string()];
        assert!(paths_overlap(&a, &["src".to_string()]));
        assert!(paths_overlap(&a, &["src/net/tcp.rs".to_string()]));
        assert!(!paths_overlap(&a, &["src/ui".to_string(), "docs".to_string()]));
        let files = vec!["src/net/a.rs".to_string(), "README.md".to_string()];
        assert_eq!(out_of_scope(&files, &a), vec!["README.md".to_string()]);
    }
}
