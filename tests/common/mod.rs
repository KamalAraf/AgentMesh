//! Infrastruttura comune ai test di integrazione: repository git temporanei e binario vero.
#![allow(dead_code)] // ogni file di test usa solo una parte degli helper

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Output, Stdio};

pub const EXE: &str = env!("CARGO_BIN_EXE_agentmesh");

/// Repository git temporaneo; alla fine ferma sempre il broker (anche se il test fallisce),
/// altrimenti l'eseguibile resterebbe in uso e la build successiva fallirebbe.
pub struct TestRepo {
    pub dir: PathBuf,
}

impl TestRepo {
    pub fn new(name: &str, ignore_tokens: bool) -> TestRepo {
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

    pub fn run_in(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(EXE).args(args).current_dir(cwd).output().unwrap()
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.run_in(&self.dir, args)
    }

    /// Esegue e pretende successo; restituisce stdout.
    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?} fallito: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    pub fn json(&self, args: &[&str]) -> Value {
        let mut a = args.to_vec();
        a.push("--json");
        serde_json::from_str(self.ok(&a).trim()).unwrap()
    }

    pub fn start(&self) {
        self.ok(&["start", "--background"]);
    }

    pub fn events(&self) -> Vec<Value> {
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

pub fn seqs(v: &Value) -> Vec<u64> {
    v["messages"].as_array().unwrap().iter().map(|m| m["seq"].as_u64().unwrap()).collect()
}

/// Sessione MCP completa su stdio, come la farebbe un client AI.
pub fn mcp_session(r: &TestRepo, agent: &str, lines: &[Value]) -> Vec<Value> {
    use std::io::Write;
    let mut child = Command::new(EXE)
        .args(["mcp", "--agent", agent])
        .current_dir(&r.dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = String::new();
    for l in lines {
        input += &format!("{l}\n");
    }
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

impl TestRepo {
    /// Esegue e pretende un fallimento; restituisce stderr (contiene il codice d'errore dell'API).
    pub fn err(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?} doveva fallire: {}", String::from_utf8_lossy(&out.stdout));
        String::from_utf8_lossy(&out.stderr).to_string()
    }

    pub fn worktree(&self, task: &str) -> PathBuf {
        self.dir.join(".agentmesh").join("worktrees").join(task)
    }
}

/// git nella cartella indicata; pretende successo e restituisce stdout senza spazi finali.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

/// Scrive un file (creando le cartelle) e lo committa con il messaggio dato.
pub fn commit_file(dir: &Path, file: &str, content: &str, message: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
    git(dir, &["add", "--", file]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// Bridge MCP vivo, con l'id assegnato dal broker per `provider`.
pub struct Bridge {
    child: Child,
    out: BufReader<ChildStdout>,
    next: u64,
}

impl Bridge {
    pub fn start(r: &TestRepo, provider: &str) -> Bridge {
        let mut child = Command::new(EXE)
            .args(["mcp", "--provider", provider])
            .env_remove("AGENTMESH_AGENT")
            .current_dir(&r.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut b = Bridge { child, out, next: 1 };
        b.request("initialize", json!({"protocolVersion": "2025-06-18"}));
        b
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}").unwrap();
        let mut resp = String::new();
        self.out.read_line(&mut resp).unwrap();
        serde_json::from_str(&resp).unwrap()
    }

    /// Il proprio id, da `mesh_agents` (riga marcata "sei tu").
    pub fn whoami(&mut self) -> String {
        self.whoami_in(Value::Null)
    }

    /// Come `whoami`, per la sessione del client indicata in `_meta` (server condiviso di OpenCode).
    pub fn whoami_in(&mut self, session: Value) -> String {
        let mut params = json!({"name": "mesh_agents", "arguments": {}});
        if !session.is_null() {
            params["_meta"] = json!({"ai.opencode/sessionID": session});
        }
        let v = self.request("tools/call", params);
        let text = v["result"]["content"][0]["text"].as_str().unwrap().to_string();
        let line = text.lines().find(|l| l.contains("sei tu")).unwrap_or_else(|| panic!("{text}"));
        line.split_whitespace().next().unwrap().trim_start_matches('-').to_string()
    }

    pub fn stop(mut self) {
        drop(self.child.stdin.take());
        self.child.wait().unwrap();
    }
}
