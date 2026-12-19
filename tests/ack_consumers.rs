//! Consumers without the MCP bridge (Stop hook, `inbox <id>`, worker prompt) ack messages only
//! after delivering them: a failed write leaves them unread.

mod common;

use common::{EXE, TestRepo, commit_file};
use serde_json::Value;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn setup(name: &str, toml: &str) -> TestRepo {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), toml).unwrap();
    r.start();
    r
}

/// Runs the CLI with a stdout where every write fails.
fn run_unwritable(r: &TestRepo, args: &[&str]) -> Output {
    let mut cmd = Command::new(EXE);
    cmd.args(args).current_dir(&r.dir).env("AGENTMESH_AS_USER", "1").stdin(Stdio::null());
    if cfg!(windows) {
        // A read-only handle.
        let sink = r.dir.join("readonly-stdout");
        std::fs::write(&sink, "").unwrap();
        return cmd.stdout(std::fs::File::open(&sink).unwrap()).output().unwrap();
    }
    // Unix std ignores writes to a read-only stdout (EBADF); a pipe without reader fails them (EPIPE).
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop(child.stdout.take());
    child.wait_with_output().unwrap()
}

/// Texts of the agent's unread messages, one per line.
fn unread(r: &TestRepo, agent: &str) -> String {
    let v = r.json(&["inbox", agent, "--peek"]);
    let texts: Vec<&str> =
        v["messages"].as_array().unwrap().iter().filter_map(|m| m["body"]["text"].as_str()).collect();
    texts.join("\n")
}

#[test]
fn hook_acks_only_after_writing() {
    let r = setup("hook", "");
    r.ok(&["add", "bot-1", "--provider", "x"]);
    r.ok(&["say", "@bot-1 ping"]);
    run_unwritable(&r, &["inbox", "--hook", "--agent", "bot-1"]);
    assert!(unread(&r, "bot-1").contains("@bot-1 ping"), "failed write must not ack");
    let out = r.ok(&["inbox", "--hook", "--agent", "bot-1"]);
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["decision"], "block");
    assert!(v["reason"].as_str().unwrap().contains("@bot-1 ping"));
    assert!(unread(&r, "bot-1").is_empty(), "delivered messages are acked");
}

#[test]
fn inbox_acks_only_after_writing() {
    let r = setup("inbox", "");
    r.ok(&["add", "bot-1", "--provider", "x"]);
    r.ok(&["say", "hello"]);
    assert!(!run_unwritable(&r, &["inbox", "bot-1"]).status.success());
    assert!(!run_unwritable(&r, &["inbox", "bot-1", "--json"]).status.success());
    assert!(unread(&r, "bot-1").contains("hello"), "failed write must not ack");
    assert!(r.ok(&["inbox", "bot-1"]).contains("hello"));
    assert!(unread(&r, "bot-1").is_empty(), "delivered messages are acked");
}

#[test]
fn worker_prompt_acks_only_after_writing() {
    // The worker exits without reading stdin: writing a prompt larger than the pipe buffer fails.
    let r = setup("worker", "[agents.bot-1]\nworker = [\"git\", \"--bogus\"]\n");
    r.ok(&["add", "bot-1", "--provider", "x"]);
    r.ok(&["task", "new", "work", "--paths", "src"]);
    // Many messages (each under Windows' 32K command line): a prompt of about 1.5 MB.
    let big = "y".repeat(30 * 1024);
    for _ in 0..50 {
        r.ok(&["say", &big]);
    }
    r.ok(&["task", "claim", "task-1", "--agent", "bot-1"]);
    let deadline = Instant::now() + Duration::from_secs(30);
    let task = loop {
        let t = r.json(&["task", "show", "task-1"])["task"].clone();
        if t["state"] != "running" {
            break t;
        }
        assert!(Instant::now() < deadline, "worker did not finish");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(task["reason"].as_str().unwrap().contains("failed to write worker prompt"), "{task}");
    assert!(unread(&r, "bot-1").contains(&format!("{big}\n{big}")), "undelivered messages stay unread");
}
