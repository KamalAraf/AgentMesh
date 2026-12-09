//! Id automatici: bridge MCP avviati dai plugin senza `--agent`, hook che ritrova l'id della
//! propria sessione, broker avviato dal bridge nei progetti già usati.

mod common;

use common::{EXE, TestRepo};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

/// Bridge MCP vivo, con l'id assegnato dal broker per `provider`.
struct Bridge {
    child: Child,
    out: BufReader<ChildStdout>,
    next: u64,
}

impl Bridge {
    fn start(r: &TestRepo, provider: &str) -> Bridge {
        let mut child = Command::new(EXE)
            .args(["mcp", "--provider", provider])
            .env_remove("AGENTMESH_AGENT")
            .current_dir(&r.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut b = Bridge { child, out, next: 1 };
        b.request("initialize", json!({"protocolVersion": "2025-06-18"}));
        b
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}").unwrap();
        let mut resp = String::new();
        self.out.read_line(&mut resp).unwrap();
        serde_json::from_str(&resp).unwrap()
    }

    /// Il proprio id, da `mesh_agents` (riga marcata "sei tu").
    fn whoami(&mut self) -> String {
        self.whoami_in(Value::Null)
    }

    /// Come `whoami`, per la sessione del client indicata in `_meta` (server condiviso di OpenCode).
    fn whoami_in(&mut self, session: Value) -> String {
        let mut params = json!({"name": "mesh_agents", "arguments": {}});
        if !session.is_null() {
            params["_meta"] = json!({"ai.opencode/sessionID": session});
        }
        let v = self.request("tools/call", params);
        let text = v["result"]["content"][0]["text"].as_str().unwrap().to_string();
        let line = text.lines().find(|l| l.contains("sei tu")).unwrap_or_else(|| panic!("{text}"));
        line.split_whitespace().next().unwrap().trim_start_matches('-').to_string()
    }

    fn stop(mut self) {
        drop(self.child.stdin.take());
        self.child.wait().unwrap();
    }
}

#[test]
fn bridges_without_id_get_distinct_ids_and_reuse_free_ones() {
    let r = TestRepo::new("autoid", true);
    r.start();
    let mut a = Bridge::start(&r, "opencode");
    let mut b = Bridge::start(&r, "opencode");
    let (ida, idb) = (a.whoami(), b.whoami());
    let mut ids = [ida.clone(), idb];
    ids.sort();
    assert_eq!(ids, ["opencode-1", "opencode-2"]);
    // un id libero si riusa: chi riparte ritrova lease e task del suo id
    a.stop();
    let mut c = Bridge::start(&r, "opencode");
    assert_eq!(c.whoami(), ida);
    b.stop();
    c.stop();
    let out = Command::new(EXE).args(["mcp"]).env_remove("AGENTMESH_AGENT").current_dir(&r.dir).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "senza id né provider il bridge non parte");
}

#[test]
fn hook_finds_the_id_of_its_own_session() {
    let r = TestRepo::new("hookid", true);
    r.start();
    let mut b = Bridge::start(&r, "claude");
    let id = b.whoami();
    r.ok(&["say", &format!("@{id} ci sei?")]);
    // l'hook parte dallo stesso processo che ha avviato il bridge, come fa la CLI
    let out = Command::new(EXE)
        .args(["inbox", "--hook"])
        .env_remove("AGENTMESH_AGENT")
        .current_dir(&r.dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    assert_eq!(v["decision"], "block");
    assert!(v["reason"].as_str().unwrap().contains("ci sei?"));
    b.stop();
}

#[test]
fn bridge_starts_the_broker_in_a_project_already_used() {
    let r = TestRepo::new("autostart", true);
    r.start();
    r.ok(&["stop"]);
    let mut b = Bridge::start(&r, "copilot");
    assert_eq!(b.whoami(), "copilot-1");
    assert!(r.json(&["status"])["pid"].as_u64().is_some(), "broker avviato dal bridge");
    b.stop();
}

#[test]
fn sessions_sharing_one_bridge_get_their_own_ids() {
    let r = TestRepo::new("shared", true);
    r.start();
    // Il servizio di OpenCode: un solo bridge, più sessioni distinte da _meta.
    let mut b = Bridge::start(&r, "opencode");
    let (s1, s2) = (b.whoami_in(json!("ses_a")), b.whoami_in(json!("ses_b")));
    assert_eq!((s1.as_str(), s2.as_str()), ("opencode-1", "opencode-2"));
    assert_eq!(b.whoami_in(json!("ses_a")), "opencode-1", "ogni sessione tiene il suo id");
    let agents = r.json(&["agents"]);
    let online = agents["agents"].as_array().unwrap().iter().filter(|a| a["online"] == true).count();
    assert_eq!(online, 2, "nessun id fantasma per l'initialize: {agents}");
    b.stop();
}
