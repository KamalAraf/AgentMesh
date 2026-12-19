//! Nodes over loopback: a second clone joins the hub, runs a helper's worker and sends the
//! commit back; the hub refuses connections that are not an authenticated node.

mod common;

use common::{EXE, TestRepo, commit_file, git};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// `node run` in the node clone; killed and removed at the end.
struct NodeProc {
    child: Child,
    dir: PathBuf,
}

impl Drop for NodeProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn hub(name: &str, port: u16) -> TestRepo {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    let toml = format!(
        "[hub]\nlisten = \"127.0.0.1:{port}\"\n\n[providers.git]\nworker = [\"git\", \"commit\", \"--allow-empty\", \"-m\", \"feat: remote\\n\\nAgentMesh-Agent: {{agent}}\"]\n"
    );
    commit_file(&r.dir, ".agentmesh/agentmesh.toml", &toml, "agentmesh config");
    r.start();
    r
}

/// Raw request on a fresh TCP connection: the response lines, until the hub closes or `n` arrive.
fn tcp(port: u16, reqs: &[Value]) -> Vec<Value> {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut out = Vec::new();
    for req in reqs {
        if (&s).write_all(format!("{req}\n").as_bytes()).is_err() {
            break;
        }
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        out.push(serde_json::from_str(&line).unwrap());
    }
    out
}

#[test]
fn a_node_runs_the_helper_and_sends_the_commit_back() {
    let port = free_port();
    let r = hub("nodes-hub", port);
    let added = r.json(&["node", "add", "n1"]);
    let token = added["token"].as_str().unwrap().to_string();
    assert_eq!(added["listen"], format!("127.0.0.1:{port}"));

    let dir = std::env::temp_dir().join(format!("agentmesh-it-{}-nodes-n1", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    git(&r.dir, &["clone", "-q", &r.dir.display().to_string(), &dir.display().to_string()]);
    git(&dir, &["config", "user.name", "Test"]);
    git(&dir, &["config", "user.email", "test@example.invalid"]);
    let hub_addr = format!("127.0.0.1:{port}");
    let out = r.run_in(&dir, &["node", "join", &hub_addr, "--name", "n1", "--token", &token]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let node_log = std::env::temp_dir().join(format!("agentmesh-it-{}-nodes-n1.log", std::process::id()));
    let child = Command::new(EXE)
        .args(["node", "run"])
        .current_dir(&dir)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&node_log).unwrap())
        .spawn()
        .unwrap();
    let _node = NodeProc { child, dir };

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let n = r.json(&["node", "list"])["nodes"][0].clone();
        if n["online"] == true && n["info"]["clis"].as_array().unwrap().contains(&json!("git")) {
            break;
        }
        assert!(Instant::now() < deadline, "node never came online: {n}");
        std::thread::sleep(Duration::from_millis(200));
    }

    r.ok(&["task", "new", "Work", "--paths", "src"]);
    let v = r.json(&["task", "spawn", "task-1", "--to", "git@n1", "--yes"]);
    let helper = v["agent"].as_str().unwrap().to_string();
    let deadline = Instant::now() + Duration::from_secs(60);
    let t = loop {
        let t = r.json(&["task", "show", "task-1"])["task"].clone();
        if t["state"] == "waiting_review" || Instant::now() > deadline {
            break t;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    let node_err = std::fs::read_to_string(&node_log).unwrap_or_default();
    let _ = std::fs::remove_file(&node_log);
    assert_eq!(t["state"], "waiting_review", "{t}\nnode stderr:\n{node_err}");
    let branch = t["branch"].as_str().unwrap();
    let log = git(&r.dir, &["log", "-1", "--format=%s%n%b", branch]);
    assert!(log.starts_with("feat: remote") && log.contains(&format!("AgentMesh-Agent: {helper}")), "{log}");
    assert!(v.to_string().contains("queued on node n1"), "{v}");
    let doctor = r.run_in(&_node.dir, &["doctor"]);
    let doctor = String::from_utf8_lossy(&doctor.stdout);
    assert!(doctor.contains("n1 serving hub"), "{doctor}");
    // Other checks (installed exe, plugins) may fail on a test machine: only the line counts.
    let hub_doctor = String::from_utf8_lossy(&r.run(&["doctor"]).stdout).to_string();
    assert!(hub_doctor.contains("1 online"), "{hub_doctor}");
    // The helper is told the worktree on its own device, not the hub's.
    let chat = r.ok(&["inbox", "--limit", "50"]);
    assert!(chat.contains("nodes-n1/.agentmesh/worktrees/task-1"), "{chat}");
}

#[test]
fn the_hub_accepts_only_authenticated_nodes_acting_as_their_helpers() {
    let port = free_port();
    let r = hub("nodes-auth", port);
    let token = r.json(&["node", "add", "n2"])["token"].as_str().unwrap().to_string();
    // Anything before node_auth is refused, and the connection closes.
    let v = tcp(port, &[json!({"op": "hello"}), json!({"op": "status"})]);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0]["error"], "auth_required", "{v:?}");
    let v = tcp(port, &[json!({"op": "node_auth", "node": "n2", "token": "wrong"})]);
    assert_eq!(v[0]["error"], "bad_token");
    // A node never acts as the user, nor as an agent it does not run.
    r.ok(&["add", "someone", "--provider", "x"]);
    let agent_token: Value =
        serde_json::from_str(&std::fs::read_to_string(r.dir.join(".agentmesh/tokens.json")).unwrap()).unwrap();
    let v = tcp(
        port,
        &[
            json!({"op": "node_auth", "node": "n2", "token": token}),
            json!({"op": "hello"}),
            json!({"op": "hello", "agent": "someone", "token": agent_token["someone"]}),
            json!({"op": "node_fetch", "task": "task-1"}),
        ],
    );
    assert_eq!(v[0]["ok"], true, "{v:?}");
    assert_eq!(v[1]["error"], "forbidden");
    assert_eq!(v[2]["error"], "forbidden");
    assert_eq!(v[3]["ok"], false);
    // A removed node's token stops working.
    r.ok(&["node", "rm", "n2"]);
    let v = tcp(port, &[json!({"op": "node_auth", "node": "n2", "token": token})]);
    assert_eq!(v[0]["error"], "bad_token");
}
