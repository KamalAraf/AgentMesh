//! Infrastruttura comune ai test di integrazione: repository git temporanei e binario vero.
#![allow(dead_code)] // ogni file di test usa solo una parte degli helper

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
