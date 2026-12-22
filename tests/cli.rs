//! Integration tests for broker, messages, MCP bridge and hooks: real binary, real broker.

mod common;

use common::{EXE, TestRepo, mcp_session, seqs};
use serde_json::Value;
use std::process::Command;

#[test]
fn offline_commands_fail_and_never_autostart() {
    let r = TestRepo::new("offline", true);
    for args in [&["say", "hello"][..], &["status"], &["inbox"]] {
        let out = r.run(args);
        assert_eq!(out.status.code(), Some(3), "{args:?} must exit with server_offline");
    }
    assert!(!r.dir.join(".agentmesh/events.jsonl").exists(), "no broker must have started");
    // stop on a stopped broker is harmless
    assert!(r.run(&["stop"]).status.success());
}

#[test]
fn start_keeps_its_state_out_of_git_by_itself() {
    let r = TestRepo::new("noignore", false);
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), "").unwrap();
    assert!(r.run(&["start", "--background"]).status.success());
    // the lines go into .git/info/exclude: the tree stays clean, so the first claim is not refused
    let exclude = r.dir.join(".git/info/exclude");
    let ex = std::fs::read_to_string(&exclude).unwrap();
    assert!(ex.contains("# AgentMesh") && ex.ends_with("!.agentmesh/agentmesh.toml\n"), "{ex}");
    assert_eq!(std::fs::read_to_string(r.dir.join(".gitignore")).unwrap(), "target/\n");
    let status = common::git(&r.dir, &["status", "--porcelain", "--untracked-files=all"]);
    assert_eq!(status, "?? .agentmesh/agentmesh.toml");
    assert!(r.run(&["stop"]).status.success());
    assert!(r.run(&["start", "--background"]).status.success());
    assert_eq!(std::fs::read_to_string(&exclude).unwrap(), ex, "no duplicates");
    assert!(r.run(&["stop"]).status.success());
}

#[test]
fn start_refuses_when_tokens_are_already_committed() {
    let r = TestRepo::new("tracked", false);
    common::commit_file(&r.dir, ".agentmesh/tokens.json", "{}", "oops");
    let out = r.run(&["start", "--background"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("git rm --cached"), "{out:?}");
}

#[test]
fn concurrent_starts_make_one_singleton() {
    let r = TestRepo::new("singleton", true);
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let dir = r.dir.clone();
            std::thread::spawn(move || {
                Command::new(EXE).args(["start", "--background"]).current_dir(dir).output().unwrap()
            })
        })
        .collect();
    for h in handles {
        let out = h.join().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let started = r
        .events()
        .iter()
        .filter(|e| e["body"]["text"].as_str().is_some_and(|t| t.starts_with("broker started")))
        .count();
    assert_eq!(started, 1, "exactly one broker must exist");
}

#[test]
fn subfolder_and_agent_worktree_reach_the_same_broker() {
    let r = TestRepo::new("worktree", true);
    r.start();
    let pid = r.json(&["status"])["pid"].as_u64().unwrap();
    let sub = r.dir.join("a").join("b");
    std::fs::create_dir_all(&sub).unwrap();
    let wt = r.dir.join(".agentmesh").join("worktrees").join("task-1");
    let ok = Command::new("git")
        .args(["worktree", "add", "-q", "-b", "mesh/task-1"])
        .arg(&wt)
        .current_dir(&r.dir)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    for cwd in [&sub, &wt] {
        let out = r.run_in(cwd, &["status", "--json"]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["pid"].as_u64().unwrap(), pid, "{} must reach the same broker", cwd.display());
    }
}

#[test]
fn mentions_streams_receipts_and_dedup() {
    let r = TestRepo::new("flow", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["add", "copilot-1", "--provider", "copilot"]);

    let sent = r.json(&["say", "@claude look at `@types/node`"]);
    assert_eq!(sent["to"], serde_json::json!(["claude-1"]));
    assert!(!r.run(&["say", "@nobody hello"]).status.success());

    let inbox = r.json(&["inbox", "claude-1"]);
    let msgs = inbox["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1, "only the message: no system or registration events");
    assert_eq!(msgs[0]["to_me"], true);
    assert!(seqs(&r.json(&["inbox", "claude-1"])).is_empty(), "a second read does not present it again");

    // receipt is presented, never "read"
    let receipts: Vec<Value> = r.events().into_iter().filter(|e| e["kind"] == "receipt").collect();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0]["body"]["state"], "presented");

    // copilot-1 also sees the public message not addressed to it
    let c = r.json(&["inbox", "copilot-1"]);
    assert_eq!(c["messages"][0]["to_me"], false);

    // dedup by (sender, client_ref)
    let a = r.json(&["say", "x", "--ref", "r1"]);
    let b = r.json(&["say", "x", "--ref", "r1"]);
    let c2 = r.json(&["say", "x", "--ref", "r1", "--agent", "claude-1"]);
    assert_eq!(a["id"], b["id"]);
    assert_eq!(b["duplicate"], true);
    assert_ne!(a["id"], c2["id"], "the same ref from another sender is another message");
    // the replay at startup keeps the refs
    r.ok(&["stop"]);
    r.start();
    assert_eq!(r.json(&["say", "x", "--ref", "r1"])["id"], a["id"]);
}

#[test]
fn logs_prints_the_newest_worker_log_of_the_task() {
    let r = TestRepo::new("logs", true);
    let logs = r.dir.join(".agentmesh/logs");
    std::fs::create_dir_all(&logs).unwrap();
    for (file, text) in [("task-1-5.log", "first run"), ("task-10-7.log", "other task"), ("task-1-9.log", "second run")]
    {
        std::fs::write(logs.join(file), text).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let out = r.run(&["logs", "task-1"]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "second run");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("older runs:") && err.contains("task-1-5.log") && !err.contains("task-10"), "{err}");
    let e = r.err(&["logs", "task-2"]);
    assert!(e.contains("no worker log for task-2"), "{e}");
}

#[test]
fn role_cli_manages_role_files_and_assignments() {
    let r = TestRepo::new("roles", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);

    let added = r.run(&["role", "add", "reviewer", "--desc", "Checks the changes"]);
    assert!(added.status.success(), "{}", String::from_utf8_lossy(&added.stderr));
    assert!(
        String::from_utf8_lossy(&added.stdout)
            .contains("added the line !.agentmesh/roles/ to .gitignore (remember to commit it)")
    );
    assert!(r.json(&["role", "list"])["roles"][0]["name"] == "reviewer");
    assert!(r.ok(&["role", "show", "reviewer"]).contains("Checks the changes"));

    r.ok(&["role", "set", "claude-1", "reviewer"]);
    assert!(r.ok(&["inbox"]).contains("took the role [reviewer]"));
    assert!(r.ok(&["agents"]).contains("[reviewer]"));
    r.ok(&["role", "note", "reviewer", "Check", "the", "tests"]);
    assert!(r.ok(&["role", "show", "reviewer"]).contains("Check the tests"));
    r.ok(&["role", "clear", "claude-1"]);
    assert!(r.ok(&["agents"]).contains("claude-1"));
    r.ok(&["role", "rm", "reviewer"]);
    r.ok(&["stop"]);
}

#[test]
fn mcp_bridge_applies_agentmesh_role_once() {
    use std::io::Write;

    let r = TestRepo::new("bridge-role", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["role", "add", "reviewer"]);

    let mut child = Command::new(EXE)
        .args(["mcp", "--agent", "claude-1"])
        .env("AGENTMESH_ROLE", "reviewer")
        .current_dir(&r.dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let input = [
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "mesh_agents", "arguments": {}}}),
    ]
    .iter()
    .map(|v| format!("{v}\n"))
    .collect::<String>();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let responses: Vec<Value> =
        String::from_utf8_lossy(&output.stdout).lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(responses.len(), 2);
    assert!(responses[1]["result"]["content"][0]["text"].as_str().unwrap().contains("[reviewer]"));
    let role_events = r
        .events()
        .into_iter()
        .filter(|e| e["kind"] == "agent" && e["body"]["action"] == "role" && e["body"]["agent"] == "claude-1")
        .count();
    assert_eq!(role_events, 1);
    r.ok(&["stop"]);
}

#[test]
fn hop_limit_stops_agent_ping_pong() {
    let r = TestRepo::new("hops", true);
    r.start();
    r.ok(&["add", "a-1", "--provider", "x"]);
    r.ok(&["add", "b-1", "--provider", "x"]);
    let mut parent = r.json(&["say", "@a-1 go"])["id"].as_str().unwrap().to_string();
    let mut last = Value::Null;
    for i in 0..8 {
        let (from, to) = if i % 2 == 0 { ("a-1", "b-1") } else { ("b-1", "a-1") };
        last = r.json(&["say", &format!("@{to} r{i}"), "--agent", from, "--reply", &parent]);
        parent = last["id"].as_str().unwrap().to_string();
        assert_eq!(last["suppressed"], i >= 6, "hop {}", last["hop"]);
    }
    assert_eq!(last["hop"], 8);
    // suppressed messages do not reach the agents, not even as public messages
    let a = r.json(&["inbox", "a-1", "--limit", "100"]);
    let b = r.json(&["inbox", "b-1", "--limit", "100"]);
    for m in a["messages"].as_array().unwrap().iter().chain(b["messages"].as_array().unwrap()) {
        assert!(m["body"]["suppressed_to"].is_null(), "a suppressed message was delivered: {m}");
    }
}

#[test]
fn concurrent_writers_produce_one_order_for_every_reader() {
    let r = TestRepo::new("order", true);
    r.start();
    r.ok(&["add", "a-1", "--provider", "x"]);
    r.ok(&["add", "b-1", "--provider", "x"]);
    let writers: Vec<_> = [None, Some("a-1"), Some("b-1")]
        .into_iter()
        .map(|agent| {
            let dir = r.dir.clone();
            std::thread::spawn(move || {
                for i in 0..10 {
                    let mut args = vec!["say".to_string(), format!("m{i}")];
                    if let Some(a) = agent {
                        args.extend(["--agent".into(), a.into()]);
                    }
                    let out = Command::new(EXE).args(&args).current_dir(&dir).output().unwrap();
                    assert!(out.status.success());
                }
            })
        })
        .collect();
    for w in writers {
        w.join().unwrap();
    }
    let all = r.json(&["inbox", "--limit", "500"]);
    let chats: Vec<u64> = all["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["kind"] == "chat")
        .map(|m| m["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(chats.len(), 30);
    assert!(chats.windows(2).all(|w| w[0] < w[1]), "strictly increasing order");
    // a-1 sees the messages of the user and b-1 (not its own) in the same order
    let a = seqs(&r.json(&["inbox", "a-1", "--limit", "500"]));
    let expected: Vec<u64> = all["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["kind"] == "chat" && m["from"] != "a-1" && m["seq"].as_u64().unwrap() > 3)
        .map(|m| m["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(a, expected);
}

#[test]
fn restart_keeps_history_and_cursors() {
    let r = TestRepo::new("restart", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["say", "@claude-1 first"]);
    assert_eq!(seqs(&r.json(&["inbox", "claude-1"])).len(), 1);
    r.ok(&["stop"]);
    r.start();
    assert!(seqs(&r.json(&["inbox", "claude-1"])).is_empty(), "the cursor survived the restart");
    let hist = r.json(&["inbox"]);
    assert!(
        hist["messages"].as_array().unwrap().iter().any(|m| m["body"]["text"] == "@claude-1 first"),
        "the history survived"
    );
    // wrong token rejected
    std::fs::write(r.dir.join(".agentmesh/tokens.json"), r#"{"claude-1":"wrong"}"#).unwrap();
    let out = r.run(&["inbox", "claude-1"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("bad_token"));
}

#[test]
fn long_poll_wakes_on_new_message() {
    let r = TestRepo::new("longpoll", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    let dir = r.dir.clone();
    let waiter = std::thread::spawn(move || {
        let t = std::time::Instant::now();
        let out =
            Command::new(EXE).args(["inbox", "claude-1", "--wait", "30", "--json"]).current_dir(dir).output().unwrap();
        (t.elapsed(), out)
    });
    std::thread::sleep(std::time::Duration::from_millis(800));
    r.ok(&["say", "@claude-1 wake up"]);
    let (elapsed, out) = waiter.join().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["messages"].as_array().unwrap().len(), 1);
    assert!(elapsed.as_secs() < 10, "woken in {elapsed:?}, not at the timeout");
}

#[test]
fn mcp_bridge_reads_and_replies() {
    use serde_json::json;
    let r = TestRepo::new("mcp", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["role", "add", "reviewer"]);
    let ask = r.json(&["say", "@claude-1 what is 2+2?"])["id"].as_str().unwrap().to_string();
    let call = |id: u64, name: &str, args: Value| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let resp = mcp_session(
        &r,
        "claude-1",
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            call(3, "mesh_inbox", json!({})),
            call(4, "mesh_say", json!({"text": "4", "reply_to": ask})),
            json!({"jsonrpc": "2.0", "id": 5, "method": "bogus"}),
            call(6, "mesh_role", json!({"action": "set", "name": "reviewer"})),
            call(7, "mesh_role", json!({"action": "list"})),
            call(8, "mesh_agents", json!({})),
        ],
    );
    assert_eq!(resp.len(), 8, "one response per request, none for the notification: {resp:?}");
    assert_eq!(resp[0]["result"]["protocolVersion"], "2025-06-18");
    assert!(resp[0]["result"]["instructions"].as_str().unwrap().contains("claude-1"));
    let tools: Vec<&str> =
        resp[1]["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        tools,
        ["mesh_inbox", "mesh_say", "mesh_wait", "mesh_task", "mesh_review", "mesh_summary", "mesh_agents", "mesh_role"]
    );
    let inbox = resp[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(inbox.contains(&format!("[{ask}]")) && inbox.contains("[FOR YOU]"), "{inbox}");
    assert_eq!(resp[3]["result"]["isError"], false);
    assert_eq!(resp[4]["error"]["code"], -32601);
    assert_eq!(resp[5]["result"]["isError"], false);
    assert!(resp[6]["result"]["content"][0]["text"].as_str().unwrap().contains("reviewer"));
    assert!(resp[7]["result"]["content"][0]["text"].as_str().unwrap().contains("claude-1 [reviewer]"));
    // the reply is in the chat, linked to the question
    let reply = r.events().into_iter().find(|e| e["from"] == "claude-1" && e["kind"] == "chat").unwrap();
    assert_eq!(reply["reply_to"], ask.as_str());
}

#[test]
fn mcp_bridge_explains_offline_broker() {
    use serde_json::json;
    let r = TestRepo::new("mcpoff", true);
    let session = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "mesh_inbox", "arguments": {}}}),
    ];
    let error_text = |resp: &[Value]| {
        assert!(resp[0]["result"]["serverInfo"].is_object(), "initialize always succeeds");
        assert_eq!(resp[1]["result"]["isError"], true);
        resp[1]["result"]["content"][0]["text"].as_str().unwrap().to_string()
    };
    // agent never registered: the model is pointed to `add`
    assert!(error_text(&mcp_session(&r, "claude-1", &session)).contains("agentmesh add claude-1"));
    // agent registered but broker stopped: the model is pointed to `start`
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["stop"]);
    assert!(error_text(&mcp_session(&r, "claude-1", &session)).contains("agentmesh start"));
}

#[test]
fn stop_hook_blocks_only_on_new_mentions() {
    use std::io::Write;
    let r = TestRepo::new("hook", true);
    let hook = |r: &TestRepo| {
        let mut c = Command::new(EXE)
            .args(["inbox", "claude-1", "--hook"])
            .current_dir(&r.dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(b"{}").unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "the hook must never fail");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    assert_eq!(hook(&r), "", "broker stopped: no block");
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["say", "public"]);
    assert_eq!(hook(&r), "", "without mentions it does not block");
    r.ok(&["say", "@claude-1 answer"]);
    let v: Value = serde_json::from_str(&hook(&r)).unwrap();
    assert_eq!(v["decision"], "block");
    assert!(v["reason"].as_str().unwrap().contains("@claude-1 answer"));
    assert_eq!(hook(&r), "", "an already presented mention does not block again");
}
