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

#[test]
fn broker_asks_once_when_an_agent_arrives_after_a_quiet_period() {
    let r = TestRepo::new("summaryonce", true);
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), "summary_every = 3\n").unwrap();
    r.start();
    // Nessun agente online: gli eventi si accumulano oltre più soglie.
    for i in 0..8 {
        r.ok(&["say", &format!("messaggio {i}")]);
    }
    let mut b = Bridge::start(&r, "copilot");
    b.whoami();
    r.ok(&["say", "ancora uno"]);
    let seqs: Vec<u64> = r
        .events()
        .iter()
        .filter(|e| {
            e["from"] == "system" && e["body"]["text"].as_str().is_some_and(|t| t.contains("aggiorna il riassunto"))
        })
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    assert!(!seqs.is_empty(), "l'agente arrivato riceve la richiesta");
    assert!(seqs.windows(2).all(|w| w[1] > w[0] + 1), "mai due richieste di fila: {seqs:?}");
    b.stop();
}

#[test]
fn broker_asks_again_at_the_next_threshold() {
    let r = TestRepo::new("summarynext", true);
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), "summary_every = 3\n").unwrap();
    r.start();
    let mut b = Bridge::start(&r, "copilot");
    b.whoami();
    let asks = |r: &TestRepo| {
        r.events()
            .iter()
            .filter(|e| {
                e["from"] == "system" && e["body"]["text"].as_str().is_some_and(|t| t.contains("aggiorna il riassunto"))
            })
            .count()
    };
    // Ogni soglia vale una richiesta, senza saltarne: 12 eventi nuovi con soglia 3 ne danno 4.
    let start = asks(&r);
    let mut seen = vec![];
    for i in 0..12 {
        r.ok(&["say", &format!("m{i}")]);
        seen.push(asks(&r) - start);
    }
    assert!(seen.windows(2).all(|w| w[1] - w[0] <= 1), "mai più di una richiesta per volta: {seen:?}");
    assert!(*seen.last().unwrap() >= 3, "le soglie successive non si saltano: {seen:?}");
}

#[test]
fn broker_writes_the_agent_guide_and_points_to_it() {
    let r = TestRepo::new("guide", true);
    r.start();
    let guide = std::fs::read_to_string(r.dir.join(".agentmesh/AgentMesh-guide.md")).unwrap();
    assert!(guide.starts_with("# AgentMesh"), "senza frontmatter: {}", &guide[..40.min(guide.len())]);
    assert!(guide.contains("mesh_task"));
    let summary = std::fs::read_to_string(r.dir.join(".agentmesh/AgentMesh-summary.md")).unwrap();
    assert!(summary.contains(".agentmesh/AgentMesh-guide.md"));
    // A restart leaves an unchanged guide alone.
    let path = r.dir.join(".agentmesh/AgentMesh-guide.md");
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    r.ok(&["stop"]);
    r.start();
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), before);
}
