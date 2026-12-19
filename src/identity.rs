//! Agent id of a CLI session: from the `--agent` flag, the `AGENTMESH_AGENT` variable
//! or assigned by the broker to the MCP bridge (`<provider>-N`). The hook of the same session
//! finds the automatic id again through the bridge file and the CLI process that started both.

use crate::client::{Client, ClientError, Ident};
use crate::repo::Repo;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

pub const AGENT_ENV: &str = "AGENTMESH_AGENT";
/// Ancestor processes considered: CLI, any intermediate shell, terminal.
const ANCESTOR_DEPTH: usize = 8;

/// Explicit id: flag, otherwise environment variable.
pub fn explicit(flag: Option<&str>) -> Option<String> {
    flag.map(String::from)
        .or_else(|| std::env::var(AGENT_ENV).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Asks the broker for a free id for the provider (registering it if needed).
pub fn assign(repo: &Repo, provider: &str) -> Result<String, ClientError> {
    let v = Client::connect(repo, &Ident::User)?.call(json!({"op": "agent_auto", "provider": provider}))?;
    v["agent"].as_str().map(String::from).ok_or_else(|| ClientError::Io("agent_auto response without an id".into()))
}

/// The file with which a bridge announces its assigned id; deleted when the bridge exits.
pub struct BridgeFile(PathBuf);

impl BridgeFile {
    pub fn write(repo: &Repo, agent: &str) -> Option<BridgeFile> {
        let pid = std::process::id();
        let dir = repo.dir.join("run");
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("bridge-{pid}.json"));
        let data = json!({"agent": agent, "pid": pid, "ancestors": crate::sys::ancestors(pid, ANCESTOR_DEPTH)});
        std::fs::write(&path, data.to_string()).ok()?;
        Some(BridgeFile(path))
    }
}

impl Drop for BridgeFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// For the hook: the id of the bridge started by the same CLI. Walk up from the current process and
/// the first ancestor that appears among the ancestors of a single id wins (the CLI, not the terminal
/// shared by several CLIs).
pub fn of_session(repo: &Repo) -> Option<String> {
    let mut owners: HashMap<u32, HashSet<String>> = HashMap::new();
    for entry in std::fs::read_dir(repo.dir.join("run")).ok()?.flatten() {
        let Ok(v) = std::fs::read_to_string(entry.path()).map(|s| serde_json::from_str::<Value>(&s)) else { continue };
        let Ok(v) = v else { continue };
        let (Some(agent), Some(pid)) = (v["agent"].as_str(), v["pid"].as_u64()) else { continue };
        if !crate::sys::process_alive(pid as u32) {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        for a in v["ancestors"].as_array().into_iter().flatten().filter_map(Value::as_u64) {
            owners.entry(a as u32).or_default().insert(agent.to_string());
        }
    }
    crate::sys::ancestors(std::process::id(), ANCESTOR_DEPTH)
        .into_iter()
        .find_map(|p| owners.get(&p).filter(|ids| ids.len() == 1).and_then(|ids| ids.iter().next().cloned()))
}
