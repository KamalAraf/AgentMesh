//! Test di integrazione dei worker headless (fase 5). I worker sono eseguibili veri, senza shell:
//! `git hash-object --stdin -w` salva lo stdin ricevuto, `git commit` simula un lavoro concluso,
//! `ping` un worker che non finisce.

mod common;

use common::{TestRepo, commit_file, git};
use serde_json::Value;
use std::process::Command;
use std::time::{Duration, Instant};

fn setup(name: &str, toml: &str) -> TestRepo {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), toml).unwrap();
    r.start();
    r
}

fn state(r: &TestRepo, task: &str) -> Value {
    r.json(&["task", "show", task])["task"].clone()
}

/// Attende che il task raggiunga `want` (i worker girano in background).
fn wait_state(r: &TestRepo, task: &str, want: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let t = state(r, task);
        if t["state"] == want || Instant::now() > deadline {
            assert_eq!(t["state"], want, "{t}");
            return t;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Testo dei messaggi chat pubblicati nel thread del task.
fn thread_chat(r: &TestRepo, task: &str) -> Vec<String> {
    r.events()
        .into_iter()
        .filter(|e| e["kind"] == "chat" && e["room"] == task)
        .filter_map(|e| e["body"]["text"].as_str().map(String::from))
        .collect()
}

fn pid_alive(pid: &str) -> bool {
    let out = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains(pid)
}

fn worker_pid(claim: &Value) -> String {
    let w =
        claim["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).find(|w| w.contains("pid ")).unwrap();
    w.split("pid ").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap().to_string()
}

#[test]
fn prompt_reaches_the_worker_verbatim_via_stdin() {
    let r = setup("prompt", "[agents.echo-1]\nworker = [\"git\", \"hash-object\", \"--stdin\", \"-w\"]\n");
    r.ok(&["add", "echo-1", "--provider", "x"]);
    let nasty = "virgolette \" & | %PATH% ^ < > `$(x)`\nseconda riga";
    r.ok(&["task", "new", nasty, "--paths", "src"]);
    // Messaggi non letti grandi: il prompt supera i 32K della riga di comando di Windows.
    let big = "y".repeat(30 * 1024);
    for _ in 0..2 {
        r.ok(&["say", &big]);
    }
    r.ok(&["task", "claim", "task-1", "--agent", "echo-1"]);
    // hash-object esce con 0 ma non committa nulla: il task si blocca con il motivo.
    let t = wait_state(&r, "task-1", "blocked");
    assert!(t["reason"].as_str().unwrap().contains("commit"), "{t}");
    let out = thread_chat(&r, "task-1");
    let hash = out.last().expect("output del worker nel thread").trim();
    let prompt = git(&r.dir, &["cat-file", "-p", hash]);
    assert!(prompt.contains(nasty), "titolo arrivato alterato");
    assert!(prompt.len() > 60 * 1024 && prompt.contains(&big), "messaggi non letti nel prompt");
    assert!(!r.dir.join("PATH").exists() && !r.dir.join("x").exists(), "nessun metacarattere eseguito");
    // i messaggi consegnati nel prompt non tornano nell'inbox dell'agente
    let inbox = r.json(&["inbox", "echo-1"]);
    assert!(inbox["messages"].as_array().unwrap().iter().all(|m| m["body"]["text"] != big.as_str()));
}

#[test]
fn auto_start_worker_commits_and_goes_to_review() {
    let r = setup(
        "auto",
        "[agents.bot-1]\nworker = [\"git\", \"commit\", \"--allow-empty\", \"-m\", \"feat: lavoro\\n\\nAgentMesh-Agent: bot-1\"]\nauto_start = true\n",
    );
    r.ok(&["add", "bot-1", "--provider", "x"]);
    let agents = r.ok(&["agents"]);
    assert!(agents.contains("worker auto") && !agents.contains("ATTENZIONE"), "{agents}");
    r.ok(&["task", "new", "Lavoro", "--paths", "src"]);
    let t = wait_state(&r, "task-1", "waiting_review");
    assert_eq!(t["assignee"], "bot-1");
    let head = git(&r.worktree("task-1"), &["log", "-1", "--format=%s"]);
    assert_eq!(head, "feat: lavoro");
}

#[test]
fn timeout_and_cancel_kill_the_whole_worker() {
    let r = setup(
        "kill",
        "[agents.slow-1]\nworker = [\"ping\", \"-n\", \"60\", \"127.0.0.1\"]\ntimeout = \"2s\"\n\n\
[agents.slow-2]\nworker = [\"ping\", \"-n\", \"60\", \"127.0.0.1\"]\n\n\
[agents.yolo-1]\nworker = [\"x\", \"--dangerously-skip-permissions\"]\n",
    );
    for a in ["slow-1", "slow-2", "yolo-1"] {
        r.ok(&["add", a, "--provider", "x"]);
    }
    assert!(
        r.ok(&["agents"])
            .contains("ATTENZIONE: il worker gira senza controllo dei permessi (--dangerously-skip-permissions)")
    );
    r.ok(&["task", "new", "Lento", "--paths", "src"]);
    r.ok(&["task", "new", "Annullato", "--paths", "docs"]);
    r.ok(&["task", "new", "Senza programma", "--paths", "lib"]);

    let pid = worker_pid(&r.json(&["task", "claim", "task-1", "--agent", "slow-1"]));
    assert!(pid_alive(&pid));
    let t = wait_state(&r, "task-1", "blocked");
    assert!(t["reason"].as_str().unwrap().contains("timeout"), "{t}");
    assert!(!pid_alive(&pid), "worker sopravvissuto al timeout");

    let pid = worker_pid(&r.json(&["task", "claim", "task-2", "--agent", "slow-2"]));
    r.ok(&["task", "cancel", "task-2", "--yes"]);
    assert!(!pid_alive(&pid), "worker sopravvissuto al cancel");
    assert_eq!(state(&r, "task-2")["state"], "cancelled");

    // un worker che non parte blocca il task con il motivo
    r.ok(&["task", "claim", "task-3", "--agent", "yolo-1"]);
    let t = state(&r, "task-3");
    assert_eq!(t["state"], "blocked");
    assert!(t["reason"].as_str().unwrap().contains("non trovato"), "{t}");
}

/// CLI finte per gli aiutanti: `alpha` si ferma come una CLI senza crediti (git stampa "quota"
/// nel suo errore), `beta` committa e chiude.
const HELPERS: &str = "failover = [\"alpha\", \"beta\"]\n\
[providers.alpha]\nworker = [\"git\", \"quota-exceeded\"]\n\
[providers.beta]\nworker = [\"git\", \"commit\", \"--allow-empty\", \"-m\", \"feat: continuo\\n\\nAgentMesh-Agent: beta-1\"]\n";

#[test]
fn out_of_credits_hands_the_task_to_the_next_cli() {
    let r = setup("failover", HELPERS);
    r.ok(&["task", "new", "Lavoro", "--paths", "src"]);
    let v = r.json(&["task", "spawn", "task-1", "--to", "alpha", "--note", "parti da src/a.rs"]);
    assert_eq!(v["agent"], "alpha-1");
    let t = wait_state(&r, "task-1", "waiting_review");
    assert_eq!(t["assignee"], "beta-1", "il task è passato alla CLI successiva");
    let chat = thread_chat(&r, "task-1");
    assert!(chat.iter().any(|m| m.contains("alpha-1 ha esaurito limiti o crediti, continua beta-1")), "{chat:?}");
    let notes: Vec<String> = r
        .events()
        .into_iter()
        .filter(|e| e["body"]["action"] == "handoff")
        .map(|e| e["body"]["text"].as_str().unwrap().to_string())
        .collect();
    assert!(notes[0].contains("parti da src/a.rs") && notes[1].contains("riparti da lì"), "{notes:?}");
    // l'aiutante entra nell'elenco degli agenti con la sua CLI
    let agents = r.ok(&["agents"]);
    assert!(agents.lines().any(|l| l.starts_with("beta-1") && l.contains("helper")), "{agents}");
}

#[test]
fn spawn_respects_who_holds_the_task() {
    let r = setup("spawnrules", HELPERS);
    for a in ["mcp-1", "mcp-2"] {
        r.ok(&["add", a, "--provider", "beta"]);
    }
    r.ok(&["task", "new", "Lavoro", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "mcp-1"]);
    let e = r.err(&["task", "spawn", "task-1", "--agent", "mcp-2"]);
    assert!(e.contains("puoi affidare solo task open o tuoi"), "{e}");
    let e = r.err(&["task", "spawn", "task-1", "--to", "gamma"]);
    assert!(e.contains("[providers.gamma]"), "{e}");
    // l'utente riprende il task di una sessione interattiva ferma e lo affida a un aiutante
    let v = r.json(&["task", "spawn", "task-1", "--to", "beta"]);
    assert_eq!(v["agent"], "beta-1");
    let t = wait_state(&r, "task-1", "waiting_review");
    assert_eq!(t["assignee"], "beta-1");
}
