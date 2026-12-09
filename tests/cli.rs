//! Test di integrazione: binario vero, broker vero, repository git temporanei.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EXE: &str = env!("CARGO_BIN_EXE_agentmesh");

/// Repository git temporaneo; alla fine ferma sempre il broker (anche se il test fallisce),
/// altrimenti l'eseguibile resterebbe in uso e la build successiva fallirebbe.
struct TestRepo {
    dir: PathBuf,
}

impl TestRepo {
    fn new(name: &str, ignore_tokens: bool) -> TestRepo {
        let dir = std::env::temp_dir().join(format!("agentmesh-it-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let ok = Command::new("git").args(args).current_dir(&dir).output().unwrap().status.success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        let ignore = if ignore_tokens { ".agentmesh/*\n!.agentmesh/agentmesh.toml\n" } else { "target/\n" };
        std::fs::write(dir.join(".gitignore"), ignore).unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        TestRepo { dir }
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(EXE).args(args).current_dir(cwd).output().unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(&self.dir, args)
    }

    /// Esegue e pretende successo; restituisce stdout.
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?} fallito: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut a = args.to_vec();
        a.push("--json");
        serde_json::from_str(self.ok(&a).trim()).unwrap()
    }

    fn start(&self) {
        self.ok(&["start", "--background"]);
    }

    fn events(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.join(".agentmesh/events.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

impl Drop for TestRepo {
    fn drop(&mut self) {
        let _ = self.run(&["stop", "--force"]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn seqs(v: &Value) -> Vec<u64> {
    v["messages"].as_array().unwrap().iter().map(|m| m["seq"].as_u64().unwrap()).collect()
}

#[test]
fn offline_commands_fail_and_never_autostart() {
    let r = TestRepo::new("offline", true);
    for args in [&["say", "ciao"][..], &["status"], &["inbox"]] {
        let out = r.run(args);
        assert_eq!(out.status.code(), Some(3), "{args:?} deve uscire con server_offline");
    }
    assert!(!r.dir.join(".agentmesh/events.jsonl").exists(), "nessun broker deve essere partito");
    // stop su un broker spento è innocuo
    assert!(r.run(&["stop"]).status.success());
}

#[test]
fn start_refuses_when_tokens_are_not_ignored() {
    let r = TestRepo::new("noignore", false);
    let out = r.run(&["start", "--background"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("non è ignorato da git"));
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
        .filter(|e| e["body"]["text"].as_str().is_some_and(|t| t.starts_with("broker avviato")))
        .count();
    assert_eq!(started, 1, "deve esistere un solo broker");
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
        assert_eq!(v["pid"].as_u64().unwrap(), pid, "da {} serve lo stesso broker", cwd.display());
    }
}

#[test]
fn mentions_streams_receipts_and_dedup() {
    let r = TestRepo::new("flow", true);
    r.start();
    r.ok(&["add", "claude-1", "--provider", "claude"]);
    r.ok(&["add", "copilot-1", "--provider", "copilot"]);

    let sent = r.json(&["say", "@claude guarda `@types/node`"]);
    assert_eq!(sent["to"], serde_json::json!(["claude-1"]));
    assert!(!r.run(&["say", "@nessuno ciao"]).status.success());

    let inbox = r.json(&["inbox", "claude-1"]);
    let msgs = inbox["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1, "solo il messaggio: niente eventi di sistema o di registrazione");
    assert_eq!(msgs[0]["to_me"], true);
    assert!(seqs(&r.json(&["inbox", "claude-1"])).is_empty(), "una seconda lettura non ripresenta");

    // ricevuta presented, mai "read"
    let receipts: Vec<Value> = r.events().into_iter().filter(|e| e["kind"] == "receipt").collect();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0]["body"]["state"], "presented");

    // copilot-1 vede anche il messaggio pubblico non indirizzato a lui
    let c = r.json(&["inbox", "copilot-1"]);
    assert_eq!(c["messages"][0]["to_me"], false);

    // dedup per (mittente, client_ref)
    let a = r.json(&["say", "x", "--ref", "r1"]);
    let b = r.json(&["say", "x", "--ref", "r1"]);
    let c2 = r.json(&["say", "x", "--ref", "r1", "--agent", "claude-1"]);
    assert_eq!(a["id"], b["id"]);
    assert_eq!(b["duplicate"], true);
    assert_ne!(a["id"], c2["id"], "lo stesso ref da un altro mittente è un altro messaggio");
}

#[test]
fn hop_limit_stops_agent_ping_pong() {
    let r = TestRepo::new("hops", true);
    r.start();
    r.ok(&["add", "a-1", "--provider", "x"]);
    r.ok(&["add", "b-1", "--provider", "x"]);
    let mut parent = r.json(&["say", "@a-1 via"])["id"].as_str().unwrap().to_string();
    let mut last = Value::Null;
    for i in 0..8 {
        let (from, to) = if i % 2 == 0 { ("a-1", "b-1") } else { ("b-1", "a-1") };
        last = r.json(&["say", &format!("@{to} r{i}"), "--agent", from, "--reply", &parent]);
        parent = last["id"].as_str().unwrap().to_string();
        assert_eq!(last["suppressed"], i >= 6, "hop {}", last["hop"]);
    }
    assert_eq!(last["hop"], 8);
    // i messaggi soppressi non arrivano agli agenti, nemmeno come messaggi pubblici
    let a = r.json(&["inbox", "a-1", "--limit", "100"]);
    let b = r.json(&["inbox", "b-1", "--limit", "100"]);
    for m in a["messages"].as_array().unwrap().iter().chain(b["messages"].as_array().unwrap()) {
        assert!(m["body"]["suppressed_to"].is_null(), "consegnato un messaggio soppresso: {m}");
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
    assert!(chats.windows(2).all(|w| w[0] < w[1]), "ordine strettamente crescente");
    // a-1 vede i messaggi di utente e b-1 (non i propri) nello stesso ordine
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
    r.ok(&["say", "@claude-1 primo"]);
    assert_eq!(seqs(&r.json(&["inbox", "claude-1"])).len(), 1);
    r.ok(&["stop"]);
    r.start();
    assert!(seqs(&r.json(&["inbox", "claude-1"])).is_empty(), "il cursore è sopravvissuto al riavvio");
    let hist = r.json(&["inbox"]);
    assert!(
        hist["messages"].as_array().unwrap().iter().any(|m| m["body"]["text"] == "@claude-1 primo"),
        "la cronologia è sopravvissuta"
    );
    // token sbagliato rifiutato
    std::fs::write(r.dir.join(".agentmesh/tokens.json"), r#"{"claude-1":"sbagliato"}"#).unwrap();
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
        let out = Command::new(EXE)
            .args(["inbox", "claude-1", "--wait", "30", "--json"])
            .current_dir(dir)
            .output()
            .unwrap();
        (t.elapsed(), out)
    });
    std::thread::sleep(std::time::Duration::from_millis(800));
    r.ok(&["say", "@claude-1 sveglia"]);
    let (elapsed, out) = waiter.join().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["messages"].as_array().unwrap().len(), 1);
    assert!(elapsed.as_secs() < 10, "svegliato in {elapsed:?}, non alla scadenza");
}
