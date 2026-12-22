//! `doctor`: read-only diagnostics, one line per item with the command that fixes it.

use super::{Args, Fail, setup};
use crate::client::{Client, ClientError, Ident};
use crate::repo::{self, Repo};
use serde_json::{Value, json};
use std::path::PathBuf;

struct Check {
    name: String,
    ok: bool,
    /// Not applicable yet (for example before the first `start`): counts as ok.
    skipped: bool,
    detail: String,
    fix: String,
}

fn ok(name: impl Into<String>, detail: impl Into<String>) -> Check {
    Check { name: name.into(), ok: true, skipped: false, detail: detail.into(), fix: String::new() }
}

fn skip(name: &str, detail: &str) -> Check {
    Check { skipped: true, ..ok(name, detail) }
}

fn bad(name: impl Into<String>, detail: impl Into<String>, fix: impl Into<String>) -> Check {
    Check { name: name.into(), ok: false, skipped: false, detail: detail.into(), fix: fix.into() }
}

pub(super) fn run(a: &Args) -> Result<(), Fail> {
    let cwd = std::env::current_dir().map_err(|e| Fail::Other(e.to_string()))?;
    let mut checks = vec![match repo::check_git_version(&cwd) {
        Ok(()) => ok("git", repo::git(&cwd, &["--version"]).unwrap_or_default()),
        Err(e) => bad("git", e, "winget upgrade Git.Git"),
    }];
    match repo::discover(&cwd) {
        Ok(r) => repo_checks(&r, &mut checks),
        Err(e) => checks.push(bad("repository", e, "cd into the project's git repository (or: git init)")),
    }
    checks.push(installed_exe());
    checks.extend(plugins());
    let all_ok = checks.iter().all(|c| c.ok);
    if a.has("json") {
        let items: Vec<Value> = checks
            .iter()
            .map(|c| json!({"name": c.name, "ok": c.ok, "skipped": c.skipped, "detail": c.detail, "fix": c.fix}))
            .collect();
        println!("{}", json!({"ok": all_ok, "checks": items}));
    } else {
        for c in &checks {
            if c.skipped {
                println!("SKIP  {}: {}", c.name, c.detail);
            } else if c.ok {
                println!("OK    {}: {}", c.name, c.detail);
            } else {
                println!("FAIL  {}: {}\n      fix: {}", c.name, c.detail, c.fix);
            }
        }
    }
    if !all_ok {
        // Exit 1 without the generic error line: the report above already says what is wrong.
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::process::exit(1);
    }
    Ok(())
}

fn repo_checks(r: &Repo, checks: &mut Vec<Check>) {
    // A node clone has no broker: its endpoint is the relay to the hub.
    let node = crate::node::load_config(r).ok();
    let status = if node.is_some() {
        Err(ClientError::Offline)
    } else {
        Client::connect(r, &Ident::User).and_then(|mut c| c.call(json!({"op": "status"})).map(|s| (c, s)))
    };
    let base = status.as_ref().ok().and_then(|(_, s)| s["base"].as_str().map(String::from));
    checks.push(match base.or_else(|| repo::current_branch(&r.root)) {
        Some(b) => ok("repository", format!("{} (base branch {b})", r.root.display())),
        None => bad("repository", format!("{}: no base branch (detached HEAD)", r.root.display()), "git switch main"),
    });
    checks.push(match repo::git(&r.root, &["config", "user.email"]) {
        Ok(e) if !e.is_empty() => ok("user.email", e),
        _ => bad("user.email", "not configured", "git config --global user.email \"you@example.com\""),
    });
    if let Some(cfg) = node {
        checks.push(match crate::node::check(r, &cfg) {
            Ok(d) => ok("node", d),
            Err(e) => bad(
                "node",
                e,
                "agentmesh node run (here); if the token was revoked: node add on the hub, then node join",
            ),
        });
        return;
    }
    let (mut active, mut node_checks) = (None, vec![]);
    checks.push(match status {
        Ok((mut c, s)) => {
            active = c.call(json!({"op": "task", "action": "list"})).ok();
            if let Ok(v) = c.call(json!({"op": "node", "action": "list"})) {
                node_checks = nodes(&v);
            }
            // shortcut: the broker's status has no version field, so only the pid is shown; add one there.
            ok("broker", format!("running (pid {})", s["pid"]))
        }
        Err(ClientError::Offline) => bad("broker", "not running", "agentmesh start --background"),
        Err(e) => bad("broker", e.to_string(), "agentmesh stop --force; agentmesh start --background"),
    });
    checks.extend(node_checks);
    // `git check-ignore` exits 1 when the file is not ignored: repo::git turns that into Err.
    checks.push(match repo::git(&r.root, &["check-ignore", "-q", ".agentmesh/tokens.json"]) {
        Ok(_) => ok("tokens", ".agentmesh/tokens.json is ignored by git"),
        Err(_) if !r.dir.exists() => skip("tokens", "created by agentmesh start"),
        Err(_) => bad(
            "tokens",
            ".agentmesh/tokens.json is visible to git",
            "agentmesh start (adds the ignore lines); if already committed: git rm --cached .agentmesh/tokens.json",
        ),
    });
    let cfg = crate::worker::config_path(r);
    checks.push(if !cfg.exists() {
        ok("agentmesh.toml", "not present (defaults)")
    } else {
        // Loads the whole config with its schema; an empty agent id never has an entry.
        match crate::worker::agent_config(r, "") {
            Ok(_) => ok("agentmesh.toml", cfg.display().to_string()),
            Err(e) => bad("agentmesh.toml", e, format!("edit {}", cfg.display())),
        }
    });
    checks.push(worktrees(r, active.as_ref()));
}

/// On a hub: one line per offline node (nothing when there are no nodes).
fn nodes(v: &Value) -> Vec<Check> {
    let all = v["nodes"].as_array().cloned().unwrap_or_default();
    let offline: Vec<&str> = all.iter().filter(|n| n["online"] != true).filter_map(|n| n["node"].as_str()).collect();
    match (all.len(), offline.is_empty()) {
        (0, _) => vec![],
        (n, true) => vec![ok("nodes", format!("{n} online"))],
        (_, false) => vec![bad(
            "nodes",
            format!("offline: {}", offline.join(", ")),
            "on each device: agentmesh node run (or node rm <name> if it is gone)",
        )],
    }
}

/// Folders under .agentmesh/worktrees whose task is merged, cancelled or unknown.
fn worktrees(r: &Repo, tasks: Option<&Value>) -> Check {
    let dir = r.dir.join("worktrees");
    let Ok(entries) = std::fs::read_dir(&dir) else { return ok("worktrees", "none") };
    // Without the broker there is no task list: its own line already says how to start it.
    let Some(tasks) = tasks else { return skip("worktrees", "broker not running") };
    let active: Vec<&str> = tasks["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| !matches!(t["state"].as_str(), Some(crate::task::MERGED | crate::task::CANCELLED)))
        .filter_map(|t| t["id"].as_str())
        .collect();
    let stale: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.path().is_dir() && !active.contains(&e.file_name().to_string_lossy().as_ref()))
        .map(|e| e.path())
        .collect();
    if stale.is_empty() {
        return ok("worktrees", "no leftovers");
    }
    let names: Vec<String> = stale.iter().map(|p| p.display().to_string()).collect();
    let fix: Vec<String> = stale.iter().map(|p| format!("git worktree remove \"{}\"", p.display())).collect();
    bad(
        "worktrees",
        format!("leftovers not belonging to active tasks: {}", names.join(", ")),
        format!("git worktree prune; {}", fix.join("; ")),
    )
}

/// The copy that `setup` installs for the plugins must be this version.
fn installed_exe() -> Check {
    let fix = "agentmesh setup all";
    let Some(exe) = crate::sys::data_dir().map(|d| d.join("bin").join(crate::sys::exe_name("agentmesh"))) else {
        return bad("installed exe", "data folder variable missing", fix);
    };
    if !exe.exists() {
        return bad("installed exe", format!("{} missing", exe.display()), fix);
    }
    let out = std::process::Command::new(&exe).arg("version").output();
    let found = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let mine = format!("AgentMesh {}", env!("CARGO_PKG_VERSION"));
    if found == mine {
        ok("installed exe", format!("{} ({mine})", exe.display()))
    } else {
        bad("installed exe", format!("{} is '{found}', this is {mine}", exe.display()), fix)
    }
}

/// One line per supported CLI that is installed (same test as `setup all`).
fn plugins() -> Vec<Check> {
    let (home, data) = (crate::sys::home().unwrap_or_default(), crate::sys::data_dir().unwrap_or_default());
    let has = |p: &PathBuf| std::fs::read_to_string(p).is_ok_and(|t| t.contains("agentmesh"));
    setup::TARGETS
        .iter()
        .filter(|t| setup::installed(t, &home))
        .map(|t| {
            let name = format!("plugin {t}");
            if setup::config_files(t, &home, &data).iter().any(has) {
                ok(name, "configured")
            } else {
                bad(name, "not configured", format!("agentmesh setup {t}"))
            }
        })
        .collect()
}
