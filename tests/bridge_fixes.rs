//! MCP bridge: mesh_say size limit, mesh_agents with mode, running worker and rooms.

mod common;

use common::{TestRepo, commit_file, mcp_session};
use serde_json::{Value, json};

fn call(id: u64, name: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}})
}

fn text(v: &Value) -> &str {
    v["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{v}"))
}

#[test]
fn say_over_the_limit_fails_in_the_bridge_and_the_session_continues() {
    let r = TestRepo::new("saylimit", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    let big = "x".repeat(70 * 1024); // over MAX_TEXT and over the frame limit
    let out = mcp_session(
        &r,
        "claude-1",
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            call(2, "mesh_say", json!({"text": big})),
            call(3, "mesh_say", json!({"text": "small"})),
        ],
    );
    assert_eq!(out[1]["result"]["isError"], true, "{}", out[1]);
    let err = text(&out[1]);
    assert!(
        err.contains(&format!("{} bytes", 70 * 1024)) && err.contains("limit 32768") && err.contains("file"),
        "{err}"
    );
    assert!(text(&out[2]).starts_with("posted msg-"), "{}", out[2]);
    assert!(!r.events().iter().any(|e| e["body"]["text"].as_str().is_some_and(|t| t.len() > 1000)));
}

#[test]
fn agents_show_mode_running_worker_and_rooms() {
    let r = TestRepo::new("agentsmode", true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    // `ping` is a worker that keeps running for the test.
    std::fs::write(
        r.dir.join(".agentmesh/agentmesh.toml"),
        "[agents.slow-1]\nworker = [\"ping\", \"-n\", \"30\", \"127.0.0.1\"]\n",
    )
    .unwrap();
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["add", "slow-1", "--provider", "x"]);
    r.ok(&["task", "new", "Slow", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "slow-1"]);

    let out = mcp_session(
        &r,
        "claude-1",
        &[json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}), call(2, "mesh_agents", json!({}))],
    );
    let list = text(&out[1]);
    let line = |id: &str| list.lines().find(|l| l.starts_with(&format!("{id} "))).unwrap_or_else(|| panic!("{list}"));
    let me = line("claude-1");
    assert!(me.contains(", mcp, rooms general") && me.ends_with("<- you"), "{me}");
    let slow = line("slow-1");
    assert!(slow.contains(", worker running task-1, rooms ") && slow.contains("task-1"), "{slow}");
    r.ok(&["task", "cancel", "task-1", "--yes"]);
}
