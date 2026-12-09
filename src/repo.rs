//! Identità del repository e percorsi: un broker per repository, condiviso da sottocartelle,
//! alias del percorso e worktree degli agenti.

use crate::model::fnv1a64;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct Repo {
    /// Cartella del working tree principale.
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

/// Esegue git e restituisce stdout senza spazi finali.
pub fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("impossibile eseguire git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// `\\?\C:\x` -> `C:\x`, `\\?\UNC\srv\x` -> `\\srv\x`: i percorsi "verbatim" di canonicalize
/// non piacciono a tutti i programmi (git compreso, come cartella di lavoro).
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

/// Trova il repository a partire da `cwd`. L'identità usa la *common dir* di git, così un
/// worktree degli agenti trova lo stesso broker del repository principale.
pub fn discover(cwd: &Path) -> Result<Repo, String> {
    let common = git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .map_err(|_| "non sei in un repository git: AgentMesh lavora solo dentro un repository".to_string())?;
    let canon = std::fs::canonicalize(&common)
        .map_err(|e| format!("impossibile risolvere {common}: {e}"))?;
    // shortcut: solo repository con `.git` come cartella (niente bare o submodule); estendere se servirà.
    if canon.file_name().and_then(|n| n.to_str()) != Some(".git") {
        return Err(format!(
            "repository non supportato (bare o submodule): {}",
            strip_verbatim(&canon).display()
        ));
    }
    let key = canon.to_string_lossy().to_lowercase();
    let id = format!("{:016x}", fnv1a64(key.as_bytes()));
    let root = strip_verbatim(canon.parent().unwrap_or(&canon));
    Ok(Repo { dir: root.join(".agentmesh"), root, pipe_name: format!("agentmesh-{id}") })
}

/// AgentMesh usa `git merge-tree --write-tree`, disponibile da git 2.38.
pub fn check_git_version(cwd: &Path) -> Result<(), String> {
    let v = git(cwd, &["--version"])?;
    let num = v.split_whitespace().nth(2).unwrap_or("");
    let mut parts = num.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    if (major, minor) < (2, 38) {
        return Err(format!("serve git >= 2.38, trovato: {v}"));
    }
    Ok(())
}

/// I token non devono mai finire in un commit: `start` rifiuta se git non li ignora.
pub fn check_tokens_ignored(repo: &Repo) -> Result<(), String> {
    let ok = Command::new("git")
        .args(["check-ignore", "-q", ".agentmesh/tokens.json"])
        .current_dir(&repo.root)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return Err(
            ".agentmesh/tokens.json non è ignorato da git. Aggiungi queste righe a .gitignore:\n\n  .agentmesh/*\n  !.agentmesh/agentmesh.toml\n"
                .to_string(),
        );
    }
    Ok(())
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
}
