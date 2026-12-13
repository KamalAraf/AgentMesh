//! Automatic ids: MCP bridges started by plugins without `--agent`, hook that finds the id of
//! its own session, broker started by the bridge in projects already used.

mod common;

use common::{Bridge, EXE, TestRepo};
use serde_json::{Value, json};
use std::process::{Command, Stdio};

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
    // a free id is reused: whoever restarts gets back the lease and tasks of its id
    a.stop();
    let mut c = Bridge::start(&r, "opencode");
    assert_eq!(c.whoami(), ida);
    b.stop();
    c.stop();
    let out = Command::new(EXE).args(["mcp"]).env_remove("AGENTMESH_AGENT").current_dir(&r.dir).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "without id or provider the bridge does not start");
}

#[test]
fn hook_finds_the_id_of_its_own_session() {
    let r = TestRepo::new("hookid", true);
    r.start();
    let mut b = Bridge::start(&r, "claude");
    let id = b.whoami();
    r.ok(&["say", &format!("@{id} are you there?")]);
    // the hook starts from the same process that started the bridge, as the CLI does
    let out = Command::new(EXE)
        .args(["inbox", "--hook"])
        .env_remove("AGENTMESH_AGENT")
        .current_dir(&r.dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    assert_eq!(v["decision"], "block");
    assert!(v["reason"].as_str().unwrap().contains("are you there?"));
    b.stop();
}

#[test]
fn bridge_starts_the_broker_in_a_project_already_used() {
    let r = TestRepo::new("autostart", true);
    r.start();
    r.ok(&["stop"]);
    let mut b = Bridge::start(&r, "copilot");
    assert_eq!(b.whoami(), "copilot-1");
    assert!(r.json(&["status"])["pid"].as_u64().is_some(), "broker started by the bridge");
    b.stop();
}

#[test]
fn sessions_sharing_one_bridge_get_their_own_ids() {
    let r = TestRepo::new("shared", true);
    r.start();
    // OpenCode's service: one bridge, several sessions told apart by _meta.
    let mut b = Bridge::start(&r, "opencode");
    let (s1, s2) = (b.whoami_in(json!("ses_a")), b.whoami_in(json!("ses_b")));
    assert_eq!((s1.as_str(), s2.as_str()), ("opencode-1", "opencode-2"));
    assert_eq!(b.whoami_in(json!("ses_a")), "opencode-1", "each session keeps its own id");
    let agents = r.json(&["agents"]);
    let online = agents["agents"].as_array().unwrap().iter().filter(|a| a["online"] == true).count();
    assert_eq!(online, 2, "no ghost id for initialize: {agents}");
    b.stop();
}
