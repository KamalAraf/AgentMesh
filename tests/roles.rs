//! Agent roles: the broker's `role` operation, `@role` mentions, role in the summary and
//! after a restart. The test speaks the pipe protocol directly, like a client.

mod common;

use common::TestRepo;
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};

/// Broker pipe name: same computation as `repo::discover` (FNV-1a of the common dir).
fn pipe_of(r: &TestRepo) -> String {
    let canon = std::fs::canonicalize(r.dir.join(".git")).unwrap();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in canon.to_string_lossy().to_lowercase().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!(r"\\.\pipe\agentmesh-{h:016x}")
}

struct Conn(BufReader<File>);

impl Conn {
    /// `agent`: None for the user.
    fn open(r: &TestRepo, agent: Option<&str>) -> Conn {
        let f = OpenOptions::new().read(true).write(true).open(pipe_of(r)).unwrap();
        let mut c = Conn(BufReader::new(f));
        let hello = match agent {
            None => json!({"op": "hello"}),
            Some(a) => {
                let tokens: Value =
                    serde_json::from_str(&std::fs::read_to_string(r.dir.join(".agentmesh/tokens.json")).unwrap())
                        .unwrap();
                json!({"op": "hello", "agent": a, "token": tokens[a]})
            }
        };
        assert_eq!(c.call(hello)["ok"], true);
        c
    }

    fn call(&mut self, req: Value) -> Value {
        let mut line = serde_json::to_vec(&req).unwrap();
        line.push(b'\n');
        self.0.get_ref().write_all(&line).unwrap();
        loop {
            let mut resp = String::new();
            self.0.read_line(&mut resp).unwrap();
            if !resp.trim().is_empty() {
                return serde_json::from_str(&resp).unwrap();
            }
        }
    }

    fn ok(&mut self, req: Value) -> Value {
        let v = self.call(req.clone());
        assert_eq!(v["ok"], true, "{req} -> {v}");
        v
    }

    fn fails(&mut self, req: Value, code: &str) {
        let v = self.call(req.clone());
        assert_eq!(v["error"], code, "{req} -> {v}");
    }
}

fn role(action: &str, extra: Value) -> Value {
    let mut v = json!({"op": "role", "action": action});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

#[test]
fn roles_are_created_assigned_noted_and_removed() {
    let r = TestRepo::new("roles", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["add", "copilot-1", "--provider", "copilot"]);
    let mut user = Conn::open(&r, None);
    let mut claude = Conn::open(&r, Some("claude-1"));
    let mut copilot = Conn::open(&r, Some("copilot-1"));

    // Only the user creates roles; the name cannot shadow agent ids or aliases.
    claude.fails(role("add", json!({"name": "tester"})), "forbidden");
    user.fails(role("add", json!({"name": "claude"})), "bad_role");
    user.fails(role("add", json!({"name": "../x"})), "bad_role");
    let added = user.ok(role("add", json!({"name": "tester", "description": "writes and runs the tests"})));
    let file = r.dir.join(".agentmesh/roles/tester.md");
    assert_eq!(std::path::PathBuf::from(added["path"].as_str().unwrap()), file);
    user.fails(role("add", json!({"name": "tester"})), "role_exists");
    user.ok(role("add", json!({"name": "review"})));

    let list = claude.ok(role("list", json!({})));
    assert_eq!(list["roles"][0]["name"], "review");
    assert_eq!(list["roles"][0]["description"], "(no description)");
    assert_eq!(list["roles"][1]["description"], "writes and runs the tests");

    // An agent picks its own role, not the others'; the user can set anyone's.
    claude.fails(role("set", json!({"name": "nobody"})), "unknown_role");
    claude.fails(role("set", json!({"agent": "copilot-1", "name": "tester"})), "forbidden");
    claude.ok(role("set", json!({"name": "tester"})));
    user.ok(role("set", json!({"agent": "copilot-1", "name": "review"})));
    let agents = user.ok(json!({"op": "agents"}));
    let role_of =
        |id: &str| agents["agents"].as_array().unwrap().iter().find(|a| a["id"] == id).unwrap()["role"].clone();
    assert_eq!((role_of("claude-1"), role_of("copilot-1")), (json!("tester"), json!("review")));

    // show without a name: the caller's role.
    let shown = claude.ok(role("show", json!({})));
    assert_eq!(shown["name"], "tester");
    assert!(shown["text"].as_str().unwrap().contains("## Memory"));
    assert_eq!(shown["agents"], json!(["claude-1"]));
    user.fails(role("show", json!({})), "no_role");

    // Memory: only in one's own role, one line at the end, cleaned text.
    copilot.fails(role("note", json!({"name": "tester", "text": "x"})), "forbidden");
    claude.fails(role("note", json!({"text": "  \n "})), "empty_text");
    claude.ok(role("note", json!({"text": "the slow tests\nlive in tests/slow"})));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.ends_with(" claude-1: the slow tests live in tests/slow\n"), "{text}");

    // @role reaches whoever has the role (not the sender); a role with no agents is an error.
    let sent = copilot.ok(json!({"op": "say", "text": "@tester look at the CI"}));
    let ev = r.events().into_iter().find(|e| e["seq"] == sent["seq"]).unwrap();
    assert_eq!(ev["to"], json!(["claude-1"]));
    user.ok(role("add", json!({"name": "empty"})));
    user.fails(json!({"op": "say", "text": "@empty are you there?"}), "bad_mention");

    r.ok(&["summary"]); // the file is written with a throttle: reading the summary flushes it
    let summary = std::fs::read_to_string(r.dir.join(".agentmesh/AgentMesh-summary.md")).unwrap();
    assert!(summary.contains("- claude-1 (claude), role tester,"), "{summary}");

    // The role survives a restart (it is a log event).
    drop((user, claude, copilot));
    r.ok(&["stop"]);
    r.start();
    let mut user = Conn::open(&r, None);
    let agents = user.ok(json!({"op": "agents"}));
    assert_eq!(agents["agents"][0]["role"], "tester");

    // rm removes the role from whoever has it and deletes the file.
    let removed = user.ok(role("rm", json!({"name": "tester"})));
    assert_eq!(removed["cleared"], json!(["claude-1"]));
    assert!(!file.exists());
    assert_eq!(user.ok(json!({"op": "agents"}))["agents"][0]["role"], Value::Null);
    user.fails(role("rm", json!({"name": "tester"})), "unknown_role");
}

#[test]
fn role_edge_cases_conflicts_utf8_and_hand_edits() {
    let r = TestRepo::new("rolesedge", true);
    r.start();
    let mut user = Conn::open(&r, None);
    // An agent cannot take the name of an existing role as id or alias.
    user.ok(role("add", json!({"name": "gemini"})));
    user.ok(role("add", json!({"name": "ops-1"})));
    user.fails(json!({"op": "add", "agent": "gemini-1", "provider": "gemini"}), "role_conflict");
    user.fails(json!({"op": "add", "agent": "ops-1", "provider": "claude"}), "role_conflict");
    user.fails(json!({"op": "agent_auto", "provider": "gemini"}), "role_conflict");
    r.ok(&["add", "claude-1", "--provider", "claude"]);

    // The description is cut at 120 characters, not bytes.
    let long = "è".repeat(130);
    user.ok(role("add", json!({"name": "long", "description": long})));
    let list = user.ok(role("list", json!({})));
    let long = list["roles"].as_array().unwrap().iter().find(|x| x["name"] == "long").unwrap();
    assert_eq!(long["description"].as_str().unwrap().chars().count(), 120);

    // A multibyte character straddling the 4096 bytes read for the description does not erase it.
    let head = "# Role: long\n\nreal description\n\n<!-- ";
    let pad = "x".repeat(4095 - head.len());
    std::fs::write(r.dir.join(".agentmesh/roles/long.md"), format!("{head}{pad}è -->\n")).unwrap();
    let list = user.ok(role("list", json!({})));
    let long = list["roles"].as_array().unwrap().iter().find(|x| x["name"] == "long").unwrap();
    assert_eq!(long["description"], "real description");
    // ...and if the description itself is cut, no invented character appears.
    let head = format!("# Role: long\n<!-- {} -->\n", "x".repeat(4060));
    let desc = format!("{head}{}", "è".repeat(20));
    std::fs::write(r.dir.join(".agentmesh/roles/long.md"), &desc).unwrap();
    let list = user.ok(role("list", json!({})));
    let got = list["roles"].as_array().unwrap().iter().find(|x| x["name"] == "long").unwrap()["description"].clone();
    let got = got.as_str().unwrap();
    assert!(!got.is_empty() && got.chars().all(|c| c == 'è'), "{got:?}");
    // A short file ending with invalid bytes: not a cut, so U+FFFD.
    std::fs::write(r.dir.join(".agentmesh/roles/long.md"), b"# Role: long\n\nbroken \xC3").unwrap();
    let list = user.ok(role("list", json!({})));
    let got = list["roles"].as_array().unwrap().iter().find(|x| x["name"] == "long").unwrap()["description"].clone();
    assert_eq!(got, "broken \u{FFFD}");

    // A hand-edited file without a trailing newline: the note stays on its own line.
    let file = r.dir.join(".agentmesh/roles/gemini.md");
    std::fs::write(&file, "# Role: gemini\n\nrule written by hand").unwrap();
    user.ok(role("note", json!({"name": "gemini", "text": "first note"})));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("rule written by hand\n- ") && text.ends_with(" user: first note\n"), "{text}");

    // A hand-deleted file: the assigned role stays visible as missing, show and set report it.
    user.ok(role("set", json!({"agent": "claude-1", "name": "gemini"})));
    std::fs::remove_file(&file).unwrap();
    let list = user.ok(role("list", json!({})));
    let gem = list["roles"].as_array().unwrap().iter().find(|x| x["name"] == "gemini").unwrap();
    assert_eq!((gem["missing"].clone(), gem["agents"].clone()), (json!(true), json!(["claude-1"])));
    user.fails(role("show", json!({"name": "gemini"})), "unknown_role");
    user.fails(role("set", json!({"agent": "claude-1", "name": "gemini"})), "unknown_role");
    // rm of a role with no file but still assigned removes it anyway.
    assert_eq!(user.ok(role("rm", json!({"name": "gemini"})))["cleared"], json!(["claude-1"]));
}

#[test]
fn role_files_are_versioned_with_git() {
    let r = TestRepo::new("rolesgit", true);
    // Block from a previous version (without the roles line): start does not touch it,
    // the first `role add` adds the line, the second does not.
    r.start();
    assert!(common::git(&r.dir, &["status", "--porcelain"]).is_empty());
    let mut user = Conn::open(&r, None);
    assert_eq!(user.ok(role("add", json!({"name": "tester"})))["gitignore_updated"], true);
    assert_eq!(user.ok(role("add", json!({"name": "review"})))["gitignore_updated"], false);
    let gitignore = std::fs::read_to_string(r.dir.join(".gitignore")).unwrap();
    assert_eq!(gitignore.lines().filter(|l| *l == "!.agentmesh/roles/").count(), 1, "{gitignore}");
    let status = common::git(&r.dir, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(status.contains(".agentmesh/roles/tester.md"), "{status}");
    assert!(!status.contains("tokens.json"), "{status}");
}

#[test]
fn tasks_with_a_role_are_claimed_only_by_its_holders() {
    let r = TestRepo::new("taskroles", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["add", "copilot-1", "--provider", "copilot"]);
    let mut user = Conn::open(&r, None);
    let mut claude = Conn::open(&r, Some("claude-1"));
    let task = |extra: Value| {
        let mut v = json!({"op": "task", "action": "new", "title": "test", "paths": ["src"]});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };
    user.fails(task(json!({"role": "tester"})), "unknown_role");
    user.ok(role("add", json!({"name": "tester"})));
    user.ok(role("set", json!({"agent": "copilot-1", "name": "tester"})));
    let t = user.ok(task(json!({"role": "tester"})));
    assert_eq!(t["task"]["role"], "tester");
    // Whoever has the role is notified on creation.
    let new_ev = r.events().into_iter().rev().find(|e| e["kind"] == "task").unwrap();
    assert_eq!(new_ev["to"], json!(["copilot-1"]));

    // Without the role the claim is refused; once the role is taken, it passes.
    let claim = json!({"op": "task", "action": "claim", "task": "task-1"});
    let v = claude.call(claim.clone());
    assert_eq!(v["error"], "role_required", "{v}");
    assert!(v["message"].as_str().unwrap_or_default().contains("(you: none)"), "{v}");
    claude.ok(role("set", json!({"name": "tester"})));
    claude.ok(claim);

    // Role deleted: the constraint drops, the work does not get stuck.
    let t2 = user.ok(task(json!({"role": "tester", "paths": ["docs"]})));
    let id = t2["task"]["id"].as_str().unwrap().to_string();
    user.ok(role("rm", json!({"name": "tester"})));
    let mut copilot = Conn::open(&r, Some("copilot-1"));
    copilot.ok(json!({"op": "task", "action": "claim", "task": id}));
}

#[test]
fn helpers_spawned_for_a_task_get_its_role() {
    let r = TestRepo::new("spawnrole", true);
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), "[providers.beta]\nworker = [\"git\", \"--version\"]\n")
        .unwrap();
    r.start();
    let mut user = Conn::open(&r, None);
    user.ok(role("add", json!({"name": "tester"})));
    user.ok(json!({"op": "task", "action": "new", "title": "test", "paths": ["src"], "role": "tester"}));
    // The helper's claim requires the role: the spawn succeeds only if it receives it.
    let v = user.ok(json!({"op": "task", "action": "spawn", "task": "task-1", "provider": "beta"}));
    let helper = v["agent"].as_str().unwrap().to_string();
    let agents = user.ok(json!({"op": "agents"}));
    let me = agents["agents"].as_array().unwrap().iter().find(|a| a["id"] == helper.as_str()).unwrap();
    assert_eq!(me["role"], "tester");
}
