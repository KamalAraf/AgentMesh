//! CLI argument parsing: strict flags, `--flag=value`, usage exit codes, `inbox --agent` and
//! the user-only guard rail.

mod common;
use common::*;
use std::process::{Command, Output};

/// Runs the exe without the test terminal override: stdin is null, like an agent's.
fn raw(r: &TestRepo, args: &[&str], agent: Option<&str>) -> Output {
    let mut c = Command::new(EXE);
    c.args(args).current_dir(&r.dir).env_remove("AGENTMESH_ASSUME_TERMINAL").env_remove("AGENTMESH_AGENT");
    if let Some(a) = agent {
        c.env("AGENTMESH_AGENT", a);
    }
    c.output().unwrap()
}

fn usage_error(r: &TestRepo, args: &[&str]) -> String {
    let out = r.run(args);
    assert_eq!(out.status.code(), Some(2), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[test]
fn unknown_flags_and_bad_values_are_usage_errors() {
    let r = TestRepo::new("flags-usage", true);
    assert!(usage_error(&r, &["say", "x", "--bogus"]).contains("say: unknown option --bogus"));
    assert!(usage_error(&r, &["say", "x", "--bogus=1"]).contains("unknown option --bogus"));
    // a flag of another command is unknown here
    assert!(usage_error(&r, &["status", "--room", "x"]).contains("unknown option --room"));
    assert!(usage_error(&r, &["status", "--json=yes"]).contains("--json takes no value"));
    assert!(usage_error(&r, &["say", "x", "--room"]).contains("--room requires a value"));
    assert!(usage_error(&r, &["inbox", "--limit", "abc"]).contains("invalid number 'abc'"));
    assert!(usage_error(&r, &["inbox", "--limit=abc"]).contains("invalid number 'abc'"));
    assert!(usage_error(&r, &["stop", "--timeout", "soon"]).contains("invalid --timeout"));
    usage_error(&r, &["bogus-command"]);
    // with --json the usage error is a JSON line on stdout
    let out = r.run(&["inbox", "--limit", "x", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"], "usage");
}

#[test]
fn flag_equals_value_and_inbox_agent() {
    let r = TestRepo::new("flags-eq", true);
    r.start();
    r.ok(&["add", "a-1", "--provider=claude"]);
    // --room=task-1 must reach the room, not general
    let sent = r.json(&["say", "in the room", "--room=task-1"]);
    let room = r.json(&["inbox", "--room=task-1", "--limit=5"]);
    let ids: Vec<&str> = room["messages"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
    assert!(ids.contains(&sent["id"].as_str().unwrap()), "{room}");

    r.ok(&["say", "@a-1 hello"]);
    // inbox --agent reads that agent's stream: the mention is for it, and the cursor advances
    let v = r.json(&["inbox", "--agent", "a-1"]);
    let msgs = v["messages"].as_array().unwrap();
    assert!(msgs.iter().any(|m| m["text"] == "@a-1 hello" && m["to_me"] == true), "{v}");
    assert!(r.json(&["inbox", "--agent=a-1"])["messages"].as_array().unwrap().is_empty());
    // the positional form still works
    r.ok(&["inbox", "a-1"]);
}

#[test]
fn user_only_actions_refused_for_agents() {
    let r = TestRepo::new("flags-guard", true);
    let cases: [&[&str]; 4] = [
        &["task", "cancel", "task-1"],
        &["task", "release", "task-1", "--force", "--yes"],
        &["merge", "apply", "--yes"],
        &["stop", "--force"],
    ];
    for args in cases {
        for agent in [Some("claude-1"), None] {
            // AGENTMESH_AGENT set, or stdin not a console
            let out = raw(&r, args, agent);
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{args:?} {agent:?}: {err}");
            assert!(err.contains("only the user may run this, from their own terminal"), "{args:?}: {err}");
        }
    }
    // the same actions without the dangerous flag are not guarded
    assert!(!String::from_utf8_lossy(&raw(&r, &["stop"], Some("claude-1")).stderr).contains("only the user"));
}
