//! Riassunto del progetto: stato generato dal broker, situazione scritta dagli agenti e
//! richiesta periodica di aggiornarla a un agente connesso.

mod common;

use common::{Bridge, TestRepo};
use serde_json::{Value, json};

fn tool_text(v: &Value) -> String {
    v["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{v}")).to_string()
}

#[test]
fn summary_keeps_the_state_and_the_situation_written_by_an_agent() {
    let r = TestRepo::new("summary", true);
    r.start();
    r.ok(&["task", "new", "Aggiungi il retry", "--paths", "src"]);
    r.ok(&["say", "usiamo un backoff esponenziale"]);
    let file = r.dir.join(".agentmesh/AgentMesh-summary.md");
    let text = std::fs::read_to_string(&file).unwrap();
    for want in ["### Da prendere", "**task-1** Aggiungi il retry", "backoff esponenziale", "Nessun agente l'ha ancora"]
    {
        assert!(text.contains(want), "manca {want:?} in:\n{text}");
    }

    let mut b = Bridge::start(&r, "claude");
    let me = b.whoami();
    let situation = "Stiamo aggiungendo il retry perché le chiamate di rete falliscono a intermittenza.";
    let out = tool_text(&b.request("tools/call", json!({"name": "mesh_summary", "arguments": {"text": situation}})));
    assert!(out.contains(&format!("Scritta da {me}")) && out.contains(situation), "{out}");
    b.stop();

    // la situazione sopravvive al riavvio (è un evento del log) e a broker spento si legge il file
    r.ok(&["stop"]);
    r.start();
    assert!(r.ok(&["summary"]).contains(situation));
    r.ok(&["stop"]);
    assert!(r.ok(&["summary"]).contains(situation), "riassunto letto dal file");
}

#[test]
fn broker_asks_a_connected_agent_and_stops_once_it_is_written() {
    let r = TestRepo::new("summaryask", true);
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), "summary_every = 3\n").unwrap();
    r.start();
    let mut b = Bridge::start(&r, "copilot");
    let me = b.whoami();
    for i in 0..3 {
        r.ok(&["say", &format!("messaggio {i}")]);
    }
    let asks = |r: &TestRepo| {
        r.events()
            .iter()
            .filter(|e| {
                e["from"] == "system" && e["body"]["text"].as_str().is_some_and(|t| t.contains("aggiorna il riassunto"))
            })
            .count()
    };
    let inbox = tool_text(&b.request("tools/call", json!({"name": "mesh_inbox", "arguments": {}})));
    assert!(inbox.contains("aggiorna il riassunto") && inbox.contains("[A TE]"), "{inbox}");
    assert!(inbox.contains(&format!("@{me}")));
    let before = asks(&r);

    b.request("tools/call", json!({"name": "mesh_summary", "arguments": {"text": "tutto tranquillo"}}));
    for i in 0..2 {
        r.ok(&["say", &format!("dopo {i}")]);
    }
    assert_eq!(asks(&r), before, "scritta la situazione, il conteggio riparte");
    b.stop();
}
