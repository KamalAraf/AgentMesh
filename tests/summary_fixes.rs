//! Summary flushing and periodic summary requests.

mod common;

use common::{Bridge, TestRepo};
use serde_json::{Value, json};

fn tool_text(v: &Value) -> String {
    v["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{v}")).to_string()
}

#[test]
fn summary_read_flushes_fresh_state_and_normalizes_its_headings() {
    let r = TestRepo::new("summaryfresh", true);
    r.start();
    r.ok(&["say", "fresh summary event"]);

    let mut b = Bridge::start(&r, "copilot");
    b.whoami();
    let situation = "## Situation\n\n## Progress\nThe work is underway.";
    let text = tool_text(&b.request("tools/call", json!({"name": "mesh_summary", "arguments": {"text": situation}})));

    assert!(text.contains("fresh summary event"), "{text}");
    assert_eq!(text.matches("## Situation").count(), 1, "{text}");
    assert!(text.contains("### Progress"), "{text}");
    let file = std::fs::read_to_string(r.dir.join(".agentmesh/AgentMesh-summary.md")).unwrap();
    assert!(file.contains("fresh summary event"), "{file}");
    assert_eq!(file.matches("## Situation").count(), 1, "{file}");
    b.stop();
}

#[test]
fn periodic_summary_request_is_private_and_not_recent_chat() {
    let r = TestRepo::new("summaryprivate", true);
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), "summary_every = 3\n").unwrap();
    r.start();

    let mut b = Bridge::start(&r, "copilot");
    let me = b.whoami();
    for i in 0..3 {
        r.ok(&["say", &format!("summary trigger {i}")]);
    }

    let request = r
        .events()
        .into_iter()
        .find(|e| e["body"]["text"].as_str().is_some_and(|text| text.contains("update the project summary")))
        .expect("broker should request a summary");
    assert_eq!(request["kind"], "system", "{request}");
    assert_eq!(request["from"], "system", "{request}");
    assert_eq!(request["to"], json!([me]), "{request}");

    let summary = tool_text(&b.request("tools/call", json!({"name": "mesh_summary", "arguments": {}})));
    let recent = summary.split("## Recent messages").nth(1).unwrap_or("");
    assert!(!recent.contains("update the project summary"), "{summary}");
    b.stop();
}

#[test]
fn shutdown_flushes_the_latest_summary() {
    let r = TestRepo::new("summaryshutdown", true);
    r.start();
    r.ok(&["say", "written on shutdown"]);
    r.ok(&["stop"]);

    let file = std::fs::read_to_string(r.dir.join(".agentmesh/AgentMesh-summary.md")).unwrap();
    assert!(file.contains("written on shutdown"), "{file}");
}

#[test]
fn summary_write_errors_are_logged_and_retried() {
    let r = TestRepo::new("summaryerror", true);
    r.start();
    r.ok(&["say", "retry after write error"]);
    std::fs::create_dir(r.dir.join(".agentmesh/AgentMesh-summary.tmp")).unwrap();

    let mut b = Bridge::start(&r, "copilot");
    b.whoami();
    b.request("tools/call", json!({"name": "mesh_summary", "arguments": {}}));
    let log = std::fs::read_to_string(r.dir.join(".agentmesh/broker.log")).unwrap();
    assert!(log.contains("summary write failed"), "{log}");

    std::fs::remove_dir(r.dir.join(".agentmesh/AgentMesh-summary.tmp")).unwrap();
    b.request("tools/call", json!({"name": "mesh_summary", "arguments": {}}));
    let file = std::fs::read_to_string(r.dir.join(".agentmesh/AgentMesh-summary.md")).unwrap();
    assert!(file.contains("retry after write error"), "{file}");
    b.stop();
}
