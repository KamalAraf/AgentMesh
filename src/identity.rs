//! Id dell'agente di una sessione CLI: dal flag `--agent`, dalla variabile `AGENTMESH_AGENT`
//! oppure assegnato dal broker al bridge MCP (`<provider>-N`). L'hook della stessa sessione
//! ritrova l'id automatico tramite il file del bridge e il processo CLI che li ha avviati entrambi.

use crate::client::{Client, ClientError, Ident};
use crate::repo::Repo;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

pub const AGENT_ENV: &str = "AGENTMESH_AGENT";
/// Processi antenati considerati: CLI, eventuale shell intermedia, terminale.
const ANCESTOR_DEPTH: usize = 8;

/// Id esplicito: flag, altrimenti variabile d'ambiente.
pub fn explicit(flag: Option<&str>) -> Option<String> {
    flag.map(String::from)
        .or_else(|| std::env::var(AGENT_ENV).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Chiede al broker un id libero per il provider (registrandolo se serve).
pub fn assign(repo: &Repo, provider: &str) -> Result<String, ClientError> {
    let v = Client::connect(repo, &Ident::User)?.call(json!({"op": "agent_auto", "provider": provider}))?;
    v["agent"].as_str().map(String::from).ok_or_else(|| ClientError::Io("risposta di agent_auto senza id".into()))
}

/// Il file con cui un bridge annuncia l'id ottenuto; si cancella quando il bridge termina.
pub struct BridgeFile(PathBuf);

impl BridgeFile {
    pub fn write(repo: &Repo, agent: &str) -> Option<BridgeFile> {
        let pid = std::process::id();
        let dir = repo.dir.join("run");
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join(format!("bridge-{pid}.json"));
        let data = json!({"agent": agent, "pid": pid, "ancestors": crate::win::ancestors(pid, ANCESTOR_DEPTH)});
        std::fs::write(&path, data.to_string()).ok()?;
        Some(BridgeFile(path))
    }
}

impl Drop for BridgeFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Per l'hook: l'id del bridge avviato dalla stessa CLI. Si risale dal processo corrente e
/// vince il primo antenato che compare tra gli antenati di un solo id (la CLI, non il terminale
/// condiviso da più CLI).
pub fn of_session(repo: &Repo) -> Option<String> {
    let mut owners: HashMap<u32, HashSet<String>> = HashMap::new();
    for entry in std::fs::read_dir(repo.dir.join("run")).ok()?.flatten() {
        let Ok(v) = std::fs::read_to_string(entry.path()).map(|s| serde_json::from_str::<Value>(&s)) else { continue };
        let Ok(v) = v else { continue };
        let (Some(agent), Some(pid)) = (v["agent"].as_str(), v["pid"].as_u64()) else { continue };
        if !crate::win::process_alive(pid as u32) {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        for a in v["ancestors"].as_array().into_iter().flatten().filter_map(Value::as_u64) {
            owners.entry(a as u32).or_default().insert(agent.to_string());
        }
    }
    crate::win::ancestors(std::process::id(), ANCESTOR_DEPTH)
        .into_iter()
        .find_map(|p| owners.get(&p).filter(|ids| ids.len() == 1).and_then(|ids| ids.iter().next().cloned()))
}
