//! Shared infrastructure for the integration tests: temporary git repositories and the real binary.
#![allow(dead_code)] // each test file uses only some of the helpers

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Output, Stdio};

pub const EXE: &str = env!("CARGO_BIN_EXE_agentmesh");

/// Temporary git repository; at the end it always stops the broker (even if the test fails),
/// otherwise the executable would stay in use and the next build would fail.
pub struct TestRepo {
    pub dir: PathBuf,
}

impl TestRepo {
    pub fn new(name: &str, ignore_tokens: bool) -> TestRepo {
        let dir = std::env::temp_dir().join(format!("agentmesh-it-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The path the broker reports: no 8.3 short names (Windows CI), no /var symlink (macOS).
        let real = dir.canonicalize().unwrap();
        let dir = PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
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
        // As the user, also when an agent runs the tests (user-only guard rail).
        Command::new(EXE).args(args).current_dir(cwd).env("AGENTMESH_AS_USER", "1").output().unwrap()
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.run_in(&self.dir, args)
    }

    /// Runs and expects success; returns stdout.
    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?} failed: {}{}",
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

/// Full MCP session over stdio, the way an AI client would run it.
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
    /// Runs and expects a failure; returns stderr (it contains the API error code).
    pub fn err(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?} should have failed: {}", String::from_utf8_lossy(&out.stdout));
        String::from_utf8_lossy(&out.stderr).to_string()
    }

    pub fn worktree(&self, task: &str) -> PathBuf {
        self.dir.join(".agentmesh").join("worktrees").join(task)
    }
}

/// TOML worker command that keeps running for `secs` seconds, without a shell.
pub fn sleep_worker(secs: u32) -> String {
    if cfg!(windows) { format!(r#"["ping", "-n", "{secs}", "127.0.0.1"]"#) } else { format!(r#"["sleep", "{secs}"]"#) }
}

/// true while the process runs (a zombie counts as ended).
pub fn pid_alive(pid: &str) -> bool {
    if cfg!(windows) {
        let out = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
        return String::from_utf8_lossy(&out.stdout).contains(pid);
    }
    let out = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.trim_start().starts_with('Z')
}

/// Raw connection to the broker endpoint (same name computation as `repo::discover` and `sys`).
#[cfg(windows)]
pub type RawConn = std::fs::File;
#[cfg(unix)]
pub type RawConn = std::os::unix::net::UnixStream;

pub fn connect_raw(r: &TestRepo) -> RawConn {
    let canon = std::fs::canonicalize(r.dir.join(".git")).unwrap();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in canon.to_string_lossy().to_lowercase().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    #[cfg(windows)]
    return std::fs::OpenOptions::new().read(true).write(true).open(format!(r"\\.\pipe\agentmesh-{h:016x}")).unwrap();
    #[cfg(unix)]
    {
        let dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
            Some(d) => PathBuf::from(d),
            None => {
                let uid = Command::new("id").arg("-u").output().unwrap();
                std::env::temp_dir().join(format!("agentmesh-{}", String::from_utf8_lossy(&uid.stdout).trim()))
            }
        };
        RawConn::connect(dir.join(format!("agentmesh-{h:016x}.sock"))).unwrap()
    }
}

/// git in the given folder; expects success and returns stdout without trailing whitespace.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

/// Writes a file (creating the folders) and commits it with the given message.
pub fn commit_file(dir: &Path, file: &str, content: &str, message: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, content).unwrap();
    git(dir, &["add", "--", file]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// Live MCP bridge, with the id the broker assigned for `provider`.
pub struct Bridge {
    child: Child,
    out: BufReader<ChildStdout>,
    next: u64,
}

impl Bridge {
    pub fn start(r: &TestRepo, provider: &str) -> Bridge {
        let mut cmd = Command::new(EXE);
        if provider == "claude" {
            // As Claude Code starts a plugin server: in the plugin folder, with the project in CLAUDE_PROJECT_DIR.
            cmd.env("CLAUDE_PROJECT_DIR", &r.dir).current_dir(std::env::temp_dir());
        } else {
            cmd.env_remove("CLAUDE_PROJECT_DIR").current_dir(&r.dir);
        }
        let mut child = cmd
            .args(["mcp", "--provider", provider])
            .env_remove("AGENTMESH_AGENT")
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

    /// Own id, from `mesh_agents` (the line marked "you").
    pub fn whoami(&mut self) -> String {
        self.whoami_in(Value::Null)
    }

    /// Like `whoami`, for the client session given in `_meta` (OpenCode's shared server).
    pub fn whoami_in(&mut self, session: Value) -> String {
        let mut params = json!({"name": "mesh_agents", "arguments": {}});
        if !session.is_null() {
            params["_meta"] = json!({"ai.opencode/sessionID": session});
        }
        let v = self.request("tools/call", params);
        let text = v["result"]["content"][0]["text"].as_str().unwrap().to_string();
        let line = text.lines().find(|l| l.contains("<- you")).unwrap_or_else(|| panic!("{text}"));
        line.split_whitespace().next().unwrap().trim_start_matches('-').to_string()
    }

    pub fn stop(mut self) {
        drop(self.child.stdin.take());
        self.child.wait().unwrap();
    }
}
