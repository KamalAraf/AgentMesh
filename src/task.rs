//! Task: modello, regole sui path e operazioni git (worktree, controlli al `done`).
//! Le transizioni di stato le applica il broker; qui solo logica pura e chiamate a git.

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

/// Stati in cui l'assegnatario tiene la lease del worktree.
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
    /// Ruolo richiesto per il claim (e dato agli aiutanti del task).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_point: Option<String>,
    /// Per un task `resolve`: il task di cui risolve i conflitti (lo sostituisce nel merge).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolves: Option<String>,
    /// Motivo dell'ultimo blocco.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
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

/// Accetta `task-7` e `7`.
pub fn parse_task_id(s: &str) -> Option<u64> {
    s.trim().strip_prefix("task-").unwrap_or(s.trim()).parse().ok().filter(|n| *n > 0)
}

/// Path relativo alla radice del repository, con `/`. `.` indica tutto il repository.
pub fn normalize_path(p: &str) -> Result<String, String> {
    let s = p.trim().replace('\\', "/");
    let s = s.trim_start_matches("./").trim_end_matches('/');
    if s.is_empty() || s == "." {
        return Ok(".".into());
    }
    if s.starts_with('/') || s.contains(':') {
        return Err(format!("path assoluto non ammesso: '{p}' (usa un path relativo alla radice del repository)"));
    }
    if s.split('/').any(|c| c == ".." || c == "." || c.is_empty()) {
        return Err(format!("path non valido: '{p}'"));
    }
    Ok(s.to_string())
}

/// `scope` copre `file` se è lo stesso path o una sua cartella. Windows non distingue maiuscole.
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

/// File modificati o non tracciati secondo `git status --porcelain`.
pub fn dirty_files(dir: &std::path::Path) -> Result<Vec<String>, String> {
    let out = repo::git(dir, &["status", "--porcelain", "--untracked-files=all"])?;
    Ok(out
        .lines()
        .filter(|l| l.len() > 3)
        .map(|l| {
            let p = &l[3..];
            // rinomina: "vecchio -> nuovo"
            let p = p.rsplit(" -> ").next().unwrap_or(p);
            p.trim_matches('"').to_string()
        })
        .filter(|p| !p.starts_with(".agentmesh/"))
        .collect())
}

/// Esito della preparazione del worktree al claim/retry.
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub fork_point: String,
}

/// Crea o riusa il worktree del task. Un task che ha già un branch lo riprende (con i commit
/// del precedente assegnatario); un worktree cancellato a mano si ricrea dal branch, mai da base.
pub fn ensure_worktree(repo: &Repo, task: &Task, base: &str) -> Result<Worktree, String> {
    let path = worktree_path(repo, &task.id);
    if let (Some(branch), Some(fp)) = (&task.branch, &task.fork_point) {
        let alive = path.join(".git").exists() && repo::git(&path, &["rev-parse", "--is-inside-work-tree"]).is_ok();
        if !alive {
            if path.exists() {
                return Err(format!(
                    "{} esiste ma non è un worktree git valido: spostalo o eliminalo e riprova",
                    path.display()
                ));
            }
            repo::git(&repo.root, &["worktree", "prune"])?;
            repo::git(&repo.root, &["worktree", "add", &git_path(&path), branch])
                .map_err(|e| format!("ricreazione del worktree dal branch {branch} fallita: {e}"))?;
        }
        return Ok(Worktree { path, branch: branch.clone(), fork_point: fp.clone() });
    }
    let branch = branch_name(&task.id);
    if repo::git(&repo.root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok() {
        return Err(format!(
            "il branch {branch} esiste già ma il task non lo conosce: rinominalo o eliminalo (git branch -m/-d) e riprova"
        ));
    }
    let fork_point = repo::git(&repo.root, &["rev-parse", "--verify", &format!("{base}^{{commit}}")])
        .map_err(|e| format!("branch base '{base}' non trovato: {e}"))?;
    if path.exists() {
        return Err(format!("{} esiste già: spostalo o eliminalo e riprova", path.display()));
    }
    repo::git(&repo.root, &["worktree", "add", "-b", &branch, &git_path(&path), &fork_point])
        .map_err(|e| format!("creazione del worktree fallita: {e}"))?;
    Ok(Worktree { path, branch, fork_point })
}

/// Controlli di `task done`. Errore = il task resta `running`; Ok = avvisi da mostrare.
/// Glob minimo: `*` vale qualsiasi sequenza. Un pattern senza `/` si confronta con il nome del
/// file, uno con `/` con il percorso intero.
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

/// `deny` sono i pattern dei file segreti (`deny_paths`): nessun commit del task può toccarli.
pub fn check_done(repo: &Repo, task: &Task, deny: &[String]) -> Result<Vec<String>, String> {
    let (Some(branch), Some(fp)) = (&task.branch, &task.fork_point) else {
        return Err("il task non ha un branch: fai prima claim".into());
    };
    let path = worktree_path(repo, &task.id);
    let mut warnings = Vec::new();
    if path.exists() {
        let dirty = dirty_files(&path)?;
        if !dirty.is_empty() {
            return Err(format!(
                "modifiche non committate nel worktree ({}): committale o annullale, poi ripeti task done",
                dirty.join(", ")
            ));
        }
    }
    let range = format!("{fp}..{branch}");
    let count: u64 = repo::git(&repo.root, &["rev-list", "--count", &range])?.parse().unwrap_or(0);
    if count == 0 {
        return Err(format!("nessun commit su {branch} dopo il fork point: committa il lavoro prima di task done"));
    }
    let files: Vec<String> =
        repo::git(&repo.root, &["diff", "--name-only", fp, branch])?.lines().map(String::from).collect();
    // Tutti i file toccati da qualsiasi commit: un segreto aggiunto e poi tolto resta nella storia.
    let touched = repo::git(&repo.root, &["log", "--name-only", "--format=", &range])?;
    let mut secrets: Vec<&str> =
        touched.lines().filter(|f| !f.is_empty() && deny.iter().any(|p| glob_match(p, f))).collect();
    secrets.sort_unstable();
    secrets.dedup();
    if !secrets.is_empty() {
        return Err(format!(
            "i commit toccano file protetti da deny_paths ({}): riscrivi i commit del branch senza quei file",
            secrets.join(", ")
        ));
    }
    let outside = out_of_scope(&files, &task.paths);
    if !outside.is_empty() {
        return Err(format!(
            "file fuori dallo scope del task ({}): ammessi solo {}. Riporta quei file allo stato del fork point oppure chiedi all'utente di allargare lo scope",
            outside.join(", "),
            task.paths.join(", ")
        ));
    }
    // Identità: tutti i commit a nome dell'utente, senza co-autori AI.
    let expected = repo::git(&repo.root, &["config", "user.email"])
        .map_err(|_| "user.email non configurata nel repository: AgentMesh non inventa un'identità".to_string())?;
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
            "commit con autore o committer diverso da {expected}: {}. I commit devono essere a nome dell'utente: rifalli senza impostare un'altra identità",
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
            "commit con trailer Co-authored-by: {}. I commit sono solo a nome dell'utente: togli il trailer (git commit --amend o rebase) e usa solo AgentMesh-Agent",
            with_coauthor.join(", ")
        ));
    }
    let tagged = repo::git(&repo.root, &["log", "--format=%h%x09%(trailers:key=AgentMesh-Agent,valueonly)", &range])?;
    let untagged: Vec<&str> = tagged
        .lines()
        .filter(|l| l.split_once('\t').is_none_or(|(_, v)| v.trim().is_empty()))
        .map(|l| l.split('\t').next().unwrap_or(""))
        .collect();
    if !untagged.is_empty() {
        warnings.push(format!("commit senza trailer AgentMesh-Agent: {}", untagged.join(", ")));
    }
    warnings.insert(0, format!("{count} commit, {} file", files.len()));
    Ok(warnings)
}

/// Rimuove il worktree solo se non ha modifiche non committate. Il branch resta.
pub fn remove_worktree(repo: &Repo, id: &str) -> Result<(), String> {
    let path = worktree_path(repo, id);
    if !path.exists() {
        return Ok(());
    }
    let dirty = dirty_files(&path)?;
    if !dirty.is_empty() {
        return Err(format!(
            "worktree {} non rimosso: modifiche non committate ({})",
            path.display(),
            dirty.join(", ")
        ));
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
