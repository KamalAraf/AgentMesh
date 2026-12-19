//! `node`: other devices that run helpers for this repository's broker.

use super::{Args, Fail, user, user_only};
use crate::node::{self, NodeConfig};
use crate::repo::Repo;
use serde_json::json;

pub(super) fn run(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let arg = |i: usize, what: &str| a.pos.get(i).cloned().ok_or_else(|| Fail::Usage(format!("node: missing {what}")));
    match a.pos.first().map(String::as_str) {
        Some("add") => {
            user_only("node add")?;
            let name = arg(1, "node name")?;
            let v = user(repo)?.call(json!({"op": "node", "action": "add", "node": name}))?;
            if a.has("json") {
                println!("{v}");
                return Ok(());
            }
            let token = v["token"].as_str().unwrap_or("?");
            match v["listen"].as_str() {
                Some(addr) => println!(
                    "node {name} added. On that device, in a clone of this repository, run:\n  \
agentmesh node join {addr} --name {name} --token {token}\n  agentmesh node run\n\
The token is shown only now; it is saved in .agentmesh/nodes.json, ignored by git."
                ),
                None => println!(
                    "node {name} added (token {token}). Add [hub] listen = \"<tailscale-ip>:7733\" to \
.agentmesh/agentmesh.toml and restart the broker, then on that device run:\n  \
agentmesh node join <tailscale-ip>:7733 --name {name} --token {token}\n  agentmesh node run"
                ),
            }
            Ok(())
        }
        Some("rm") => {
            user_only("node rm")?;
            let name = arg(1, "node name")?;
            let v = user(repo)?.call(json!({"op": "node", "action": "rm", "node": name}))?;
            if a.has("json") {
                println!("{v}");
            } else {
                println!("node {name} removed: its token no longer works");
            }
            Ok(())
        }
        Some("list") | None => {
            let v = user(repo)?.call(json!({"op": "node", "action": "list"}))?;
            if a.has("json") {
                println!("{v}");
                return Ok(());
            }
            let nodes = v["nodes"].as_array().cloned().unwrap_or_default();
            if nodes.is_empty() {
                println!("no nodes (agentmesh node add <name>)");
            }
            for n in &nodes {
                println!("{}", node::describe(n));
            }
            Ok(())
        }
        Some("join") => {
            let hub = arg(1, "hub address (ip:port)")?;
            let name = a.get("name").ok_or_else(|| Fail::Usage("node join: missing --name".into()))?;
            let token = a.get("token").ok_or_else(|| Fail::Usage("node join: missing --token".into()))?;
            node::join(repo, NodeConfig { hub: hub.clone(), name: name.into(), token: token.into() })?;
            println!("joined hub {hub} as {name}: start serving with `agentmesh node run`");
            Ok(())
        }
        Some("run") => Ok(node::run(repo.clone())?),
        Some(other) => Err(Fail::Usage(format!("node: unknown action '{other}' (add, rm, list, join, run)"))),
    }
}
