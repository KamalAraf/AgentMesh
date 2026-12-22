//! Repository identity and paths: one broker per repository, shared by subfolders,
//! path aliases and agent worktrees.

use crate::model::fnv1a64;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct Repo {
    /// Folder of the main working tree.
    pub root: PathBuf,
    /// `<root>/.agentmesh`
    pub dir: PathBuf,
    pub pipe_name: String,
}

impl Repo {
    pub fn events_path(&self) -> PathBuf {
        self.dir.join("events.jsonl")
    }
    pub fn state_path(&self) -> PathBuf {
        self.dir.join("state.json")
    }
    pub fn tokens_path(&self) -> PathBuf {
        self.dir.join("tokens.json")
    }
}

/// git with paths printed as they are: quoted non-ASCII paths would escape scope and deny_paths checks.
pub fn git_cmd() -> Command {
    let mut c = Command::new("git");
    c.args(["-c", "core.quotePath=false"]);
    c
}

/// Runs git and returns stdout without trailing whitespace.
pub fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = git_cmd().args(args).current_dir(cwd).output().map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// `\\?\C:\x` -> `C:\x`, `\\?\UNC\srv\x` -> `\\srv\x`: the "verbatim" paths from canonicalize
/// are not accepted by every program (git included, as a working directory).
fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

/// Finds the repository starting from `cwd`. The identity uses git's *common dir*, so an
/// agent worktree finds the same broker as the main repository.
pub fn discover(cwd: &Path) -> Result<Repo, String> {
    let common = git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).map_err(|_| {
        if let Ok(version) = git(cwd, &["--version"])
            && let Some(message) = old_git_version_message(&version)
        {
            return message;
        }
        "not in a git repository: AgentMesh works only inside a repository".to_string()
    })?;
    let canon = std::fs::canonicalize(&common).map_err(|e| format!("cannot resolve {common}: {e}"))?;
    // Only repositories with `.git` as a folder: bare repositories and submodules are not supported.
    if canon.file_name().and_then(|n| n.to_str()) != Some(".git") {
        return Err(format!("unsupported repository (bare or submodule): {}", strip_verbatim(&canon).display()));
    }
    let key = canon.to_string_lossy().to_lowercase();
    let id = format!("{:016x}", fnv1a64(key.as_bytes()));
    let root = strip_verbatim(canon.parent().unwrap_or(&canon));
    Ok(Repo { dir: root.join(".agentmesh"), root, pipe_name: format!("agentmesh-{id}") })
}

fn old_git_version_message(version: &str) -> Option<String> {
    let number = version.split_whitespace().nth(2)?;
    let mut parts = number.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    ((major, minor) < (2, 31)).then(|| format!("AgentMesh needs git 2.31 or newer (found {version})"))
}

/// AgentMesh uses `git merge-tree --write-tree`, available since git 2.38.
pub fn check_git_version(cwd: &Path) -> Result<(), String> {
    let v = git(cwd, &["--version"])?;
    let num = v.split_whitespace().nth(2).unwrap_or("");
    let mut parts = num.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    if (major, minor) < (2, 38) {
        return Err(format!("git >= 2.38 required, found: {v}"));
    }
    Ok(())
}

/// Lines that `start` adds to `.git/info/exclude` when git does not already ignore the state.
const IGNORE_BLOCK: &str = "# AgentMesh: local state (tokens, logs, worktrees); only agentmesh.toml and the roles are versioned\n.agentmesh/*\n!.agentmesh/roles/\n!.agentmesh/agentmesh.toml\n";
/// Role files (rules and memory) are shared through git.
const ROLES_LINE: &str = "!.agentmesh/roles/";

/// Tokens must never end up in a commit. If git does not ignore `.agentmesh/` (a project's own
/// .gitignore may already do it), AgentMesh appends its lines to `.git/info/exclude`: shared by all
/// worktrees and never part of the tree, so the first claim does not find it dirty. `start` refuses
/// only if the tokens stay visible to git (for example because they were already committed).
pub fn check_tokens_ignored(repo: &Repo) -> Result<(), String> {
    let ignored = || ignored_by_git(repo, ".agentmesh/tokens.json");
    if ignored() {
        return Ok(());
    }
    let common = git(&repo.root, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let path = PathBuf::from(common).join("info").join("exclude");
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    if !current.contains(".agentmesh/*") {
        let sep = if current.is_empty() || current.ends_with('\n') { "" } else { "\n" };
        let write = std::fs::create_dir_all(path.parent().unwrap_or(&repo.root))
            .and_then(|()| std::fs::write(&path, format!("{current}{sep}{IGNORE_BLOCK}")));
        write.map_err(|e| format!("{}: {e}", path.display()))?;
        if ignored() {
            return Ok(());
        }
    }
    Err(".agentmesh/tokens.json is visible to git (maybe it was already committed): remove it with \
`git rm --cached .agentmesh/tokens.json` and check the .gitignore rules"
        .to_string())
}

pub fn ignored_by_git(repo: &Repo, path: &str) -> bool {
    Command::new("git").args(["check-ignore", "-q", path]).current_dir(&repo.root).status().is_ok_and(|s| s.success())
}

/// Role files are versioned: if the block from a previous version ignores them, adds
/// the line to .gitignore. Called when the user creates a role; true if the file changed.
pub fn version_roles(repo: &Repo) -> Result<bool, String> {
    let path = repo.root.join(".gitignore");
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    if !current.lines().any(|l| l.trim() == ".agentmesh/*")
        || current.lines().any(|l| l.trim() == ROLES_LINE)
        || !ignored_by_git(repo, ".agentmesh/roles/x.md")
    {
        return Ok(false);
    }
    let sep = if current.ends_with('\n') { "" } else { "\n" };
    std::fs::write(&path, format!("{current}{sep}{ROLES_LINE}\n")).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

pub fn current_branch(root: &Path) -> Option<String> {
    git(root, &["rev-parse", "--abbrev-ref", "HEAD"]).ok().filter(|b| b != "HEAD")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbatim_prefix_is_removed() {
        assert_eq!(strip_verbatim(Path::new(r"\\?\C:\a\b")), PathBuf::from(r"C:\a\b"));
        assert_eq!(strip_verbatim(Path::new(r"\\?\UNC\srv\share")), PathBuf::from(r"\\srv\share"));
        assert_eq!(strip_verbatim(Path::new(r"C:\x")), PathBuf::from(r"C:\x"));
    }

    #[test]
    fn this_repo_is_discovered_from_a_subfolder() {
        let here = std::env::current_dir().unwrap();
        let a = discover(&here).unwrap();
        let b = discover(&here.join("src")).unwrap();
        assert_eq!(a.pipe_name, b.pipe_name);
        assert_eq!(a.root, b.root);
        assert!(a.dir.ends_with(".agentmesh"));
        check_git_version(&here).unwrap();
    }

    #[test]
    fn old_git_version_has_a_specific_discovery_error() {
        assert_eq!(
            old_git_version_message("git version 2.30.9.windows.1"),
            Some("AgentMesh needs git 2.31 or newer (found git version 2.30.9.windows.1)".to_string())
        );
        assert_eq!(old_git_version_message("git version 2.31.0"), None);
        assert_eq!(old_git_version_message("unexpected version"), None);
    }
}
