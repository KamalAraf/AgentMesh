//! Message delivery: the cursor moves only once the bridge delivered, history follows the
//! stream's visibility, control characters never reach a terminal or a model.

mod common;

use common::{EXE, TestRepo, seqs};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

/// MCP bridge with a fixed id, driven line by line (to send notifications and check the order).
struct Mcp {
    child: Child,
    out: BufReader<ChildStdout>,
}

impl Mcp {
    fn start(r: &TestRepo, agent: &str) -> Mcp {
        let mut child = Command::new(EXE)
            .args(["mcp", "--agent", agent])
            .current_dir(&r.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut m = Mcp { child, out };
        m.write(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}));
        m.read();
        m
    }

    fn write(&mut self, v: Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{v}").unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn tool(&mut self, id: u64, name: &str, args: Value) -> String {
        self.write(call(id, name, args));
        let v = self.read();
        assert_eq!(v["id"], id, "{v}");
        v["result"]["content"][0]["text"].as_str().unwrap().to_string()
    }

    fn stop(mut self) {
        drop(self.child.stdin.take());
        self.child.wait().unwrap();
    }
}

fn call(id: u64, name: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}})
}

fn receipts(r: &TestRepo) -> usize {
    r.events().iter().filter(|e| e["kind"] == "receipt").count()
}

#[test]
fn failed_bridge_write_does_not_consume_messages() {
    let r = TestRepo::new("ackfail", true);
    r.start();
    r.ok(&["add", "bot-1", "--provider", "x"]);
    r.ok(&["say", "@bot-1 do not lose me"]);

    // The client is gone: every write of the bridge fails.
    let mut child = Command::new(EXE)
        .args(["mcp", "--agent", "bot-1"])
        .current_dir(&r.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let mut stdin = child.stdin.take().unwrap();
    for l in
        [json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}), call(2, "mesh_inbox", json!({}))]
    {
        writeln!(stdin, "{l}").unwrap();
    }
    drop(stdin);
    child.wait().unwrap();

    assert_eq!(receipts(&r), 0, "nothing presented");
    let v = r.json(&["inbox", "bot-1"]);
    assert_eq!(v["messages"][0]["body"]["text"], "@bot-1 do not lose me", "{v}");
}

#[test]
fn delivered_messages_are_acked_once() {
    let r = TestRepo::new("ackok", true);
    r.start();
    r.ok(&["add", "bot-1", "--provider", "x"]);
    r.ok(&["say", "@bot-1 first"]);
    let mut m = Mcp::start(&r, "bot-1");
    assert!(m.tool(1, "mesh_inbox", json!({})).contains("[FOR YOU]: @bot-1 first"));
    assert_eq!(m.tool(2, "mesh_inbox", json!({})), "no new messages");

    // mesh_wait delivers and acks too
    r.ok(&["say", "@bot-1 second"]);
    assert!(m.tool(3, "mesh_wait", json!({"timeout_s": 5})).contains("second"));
    // the wait thread acks right after its reply, concurrently with the next request
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(m.tool(4, "mesh_inbox", json!({})), "no new messages");
    m.stop();
    assert_eq!(receipts(&r), 2, "one receipt per message");
    assert!(seqs(&r.json(&["inbox", "bot-1"])).is_empty());
}

#[test]
fn cancelled_wait_leaves_messages_unread() {
    let r = TestRepo::new("ackcancel", true);
    r.start();
    r.ok(&["add", "bot-1", "--provider", "x"]);
    let mut m = Mcp::start(&r, "bot-1");
    m.write(call(1, "mesh_wait", json!({"timeout_s": 10})));
    m.write(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}}));
    std::thread::sleep(std::time::Duration::from_millis(300));
    r.ok(&["say", "@bot-1 still here"]);
    std::thread::sleep(std::time::Duration::from_millis(500));
    // no reply to the cancelled wait, and the message is still unread
    assert!(m.tool(2, "mesh_inbox", json!({})).contains("still here"));
    m.stop();
    assert_eq!(receipts(&r), 1);
}

#[test]
fn history_is_filtered_and_says_where_to_continue() {
    let r = TestRepo::new("history", true);
    r.start();
    r.ok(&["add", "bot-1", "--provider", "x"]);
    r.ok(&["say", "secret plan", "--room", "task-9"]);
    for i in 0..3 {
        r.ok(&["say", &format!("note {i}")]);
    }
    let general: Vec<u64> = r
        .events()
        .iter()
        .filter(|e| e["kind"] == "chat" && e["room"] == "general")
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    let mut m = Mcp::start(&r, "bot-1");
    let hidden = m.tool(1, "mesh_inbox", json!({"room": "task-9", "before_seq": 10_000}));
    assert_eq!(hidden, "no new messages", "an unsubscribed room stays hidden");
    let page = m.tool(2, "mesh_inbox", json!({"room": "general", "before_seq": 10_000, "limit": 2}));
    assert!(page.contains("note 2") && !page.contains("note 0"), "{page}");
    assert!(page.contains(&format!("before_seq={}", general[1])), "{page}");
    m.stop();
}

#[test]
fn control_characters_are_neutralised() {
    let r = TestRepo::new("ctrl", true);
    r.start();
    r.ok(&["add", "bot-1", "--provider", "x"]);
    r.ok(&["say", "@bot-1 red \u{1b}[31mX\r\nok\u{7}\tend"]);
    let mut m = Mcp::start(&r, "bot-1");
    let text = m.tool(1, "mesh_inbox", json!({}));
    m.stop();
    assert!(text.contains("red ?[31mX\nok?\tend"), "{text:?}");
    let shown = r.ok(&["inbox", "--limit", "5"]);
    assert!(shown.contains("red ?[31mX\nok?\tend") && !shown.contains('\u{1b}'), "{shown:?}");
}

#[test]
fn a_room_joined_during_a_wait_is_delivered() {
    let r = TestRepo::new("join-wait", true);
    r.start();
    r.ok(&["add", "bot-1", "--provider", "x"]);
    let wait = Command::new(EXE)
        .args(["inbox", "bot-1", "--wait", "15", "--json"])
        .current_dir(&r.dir)
        .env("AGENTMESH_AS_USER", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    // Reviewer of a new task: bot-1 joins its room through an event not addressed to it.
    r.ok(&["task", "new", "X", "--paths", "src", "--reviewer", "bot-1"]);
    r.ok(&["say", "--room", "task-1", "in the new room"]);
    let out = wait.wait_with_output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["messages"].as_array().unwrap().iter().any(|m| m["body"]["text"] == "in the new room"), "{v}");
}
