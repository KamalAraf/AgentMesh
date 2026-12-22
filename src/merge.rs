//! Cumulative merge: task order, simulation with merge-tree + commit-tree (git objects
//! only, no checkout) and fast-forward application of the result.

use crate::repo;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

pub const PREVIEW_REF: &str = "refs/agentmesh/preview";

/// A successful preview: what was merged and from which commits. Used by `merge apply` to
/// verify that nothing changed after the simulation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Preview {
    pub base: String,
    pub base_commit: String,
    pub head: String,
    /// (id of the merged task, branch, branch commit at preview time)
    pub steps: Vec<(String, String, String)>,
}

/// One step of the simulation.
pub struct Step {
    pub task: String,
    pub branch: String,
    /// The commit to merge: the one `task done` checked.
    pub head: String,
    pub message: String,
}

pub enum Simulation {
    Clean {
        head: String,
        heads: Vec<String>,
    },
    /// Step `index` conflicts on `files`; `parent` is the last clean commit.
    Conflict {
        index: usize,
        parent: String,
        files: Vec<String>,
    },
}

/// Topological order on `depends_on` (only among the given tasks), ties broken by number.
pub fn order(deps: &BTreeMap<u64, Vec<u64>>) -> Result<Vec<u64>, String> {
    let mut pending: BTreeMap<u64, BTreeSet<u64>> =
        deps.iter().map(|(n, d)| (*n, d.iter().copied().filter(|x| deps.contains_key(x)).collect())).collect();
    let mut out = Vec::with_capacity(pending.len());
    while let Some(next) = pending.iter().find(|(_, d)| d.is_empty()).map(|(n, _)| *n) {
        pending.remove(&next);
        for d in pending.values_mut() {
            d.remove(&next);
        }
        out.push(next);
    }
    if !pending.is_empty() {
        let ids: Vec<String> = pending.keys().map(|n| format!("task-{n}")).collect();
        return Err(format!("circular dependencies among {}", ids.join(", ")));
    }
    Ok(out)
}

/// AgentMesh does not invent an identity: merge commits use the repository's.
pub fn require_identity(root: &Path) -> Result<(), String> {
    for key in ["user.name", "user.email"] {
        repo::git(root, &["config", key]).map_err(|_| {
            format!("{key} is not configured in the repository: set it (git config {key} ...) and retry")
        })?;
    }
    Ok(())
}

pub fn rev_parse(root: &Path, rev: &str) -> Result<String, String> {
    repo::git(root, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")])
        .map_err(|_| format!("'{rev}' not found"))
}

pub fn delete_preview(root: &Path) {
    let _ = repo::git(root, &["update-ref", "-d", PREVIEW_REF]);
}

pub fn set_preview(root: &Path, commit: &str) -> Result<(), String> {
    repo::git(root, &["update-ref", PREVIEW_REF, commit]).map(|_| ())
}

/// `git merge-tree --write-tree`: Ok(tree) if clean, Err(conflicting files) otherwise.
fn merge_tree(root: &Path, ours: &str, theirs: &str) -> Result<Result<String, Vec<String>>, String> {
    let out = Command::new("git")
        .args(["merge-tree", "--write-tree", "--name-only", "--no-messages", ours, theirs])
        .current_dir(root)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut lines = stdout.lines();
    let tree = lines.next().unwrap_or("").to_string();
    match out.status.code() {
        Some(0) => Ok(Ok(tree)),
        Some(1) => Ok(Err(lines.filter(|l| !l.is_empty()).map(String::from).collect())),
        _ => Err(format!("git merge-tree: {}", String::from_utf8_lossy(&out.stderr).trim())),
    }
}

/// Simulates the cumulative merge starting from `base_commit`. Writes only git objects.
pub fn simulate(root: &Path, base_commit: &str, steps: &[Step]) -> Result<Simulation, String> {
    let mut parent = base_commit.to_string();
    let mut heads = Vec::with_capacity(steps.len());
    for (index, s) in steps.iter().enumerate() {
        let head = rev_parse(root, &s.head)?;
        match merge_tree(root, &parent, &head)? {
            Ok(tree) => {
                parent = repo::git(root, &["commit-tree", &tree, "-p", &parent, "-p", &head, "-m", &s.message])?;
                heads.push(head);
            }
            Err(files) => return Ok(Simulation::Conflict { index, parent, files }),
        }
    }
    Ok(Simulation::Clean { head: parent, heads })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_is_topological_then_by_number() {
        let deps = BTreeMap::from([(1, vec![3]), (2, vec![]), (3, vec![]), (4, vec![1, 9])]);
        assert_eq!(order(&deps).unwrap(), vec![2, 3, 1, 4]);
        let cycle = BTreeMap::from([(1, vec![2]), (2, vec![1]), (3, vec![])]);
        assert!(order(&cycle).unwrap_err().contains("task-1"));
    }
}
