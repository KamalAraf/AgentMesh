//! Node side: this machine runs helpers for a hub on another device. `node run` polls the hub
//! for jobs, keeps a copy of each task branch in a local worktree, runs the worker there and
//! sends the commits back. It also listens on this clone's local endpoint and relays the
//! helpers' MCP bridges to the hub, so they chat and hand in as if they were on the hub.

use crate::client::{Client, Ident, read_line_limited};
use crate::model::{MAX_FRAME, MAX_RESPONSE};
use crate::repo::{self, Repo};
use crate::sys::{self, Job};
use crate::worker;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const POLL_WAIT_S: u64 = 25;
const RETRY: Duration = Duration::from_secs(5);
/// Tails sent back with the exit report (the whole log stays on the node).
const OUTPUT_SENT: usize = 16 * 1024;

/// `.agentmesh/node.toml`, written by `node join`.
#[derive(Deserialize, Clone)]
pub struct NodeConfig {
    pub hub: String,
    pub name: String,
    pub token: String,
}

fn config_path(repo: &Repo) -> PathBuf {
    repo.dir.join("node.toml")
}

pub fn load_config(repo: &Repo) -> Result<NodeConfig, String> {
    let path = config_path(repo);
    let text = std::fs::read_to_string(&path).map_err(|_| {
        "this clone is not a node: run `agentmesh node join <hub> --name N --token T` first".to_string()
    })?;
    toml::from_str(&text).map_err(|e| format!("{} is invalid: {e}", path.display()))
}

/// One connection to the hub, authenticated as the node.
struct Hub {
    r: BufReader<TcpStream>,
}

impl Hub {
    fn connect(cfg: &NodeConfig) -> Result<Hub, String> {
        let s = TcpStream::connect(&cfg.hub).map_err(|e| format!("cannot reach the hub at {}: {e}", cfg.hub))?;
        let _ = s.set_nodelay(true);
        let mut h = Hub { r: BufReader::new(s) };
        h.call(json!({"op": "node_auth", "node": cfg.name, "token": cfg.token}))?;
        Ok(h)
    }

    fn send(&mut self, req: &Value) -> Result<(), String> {
        let mut line = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        line.push(b'\n');
        self.r.get_ref().write_all(&line).map_err(|e| format!("hub connection: {e}"))
    }

    fn read(&mut self) -> Result<Value, String> {
        loop {
            let line = read_line_limited(&mut self.r, MAX_RESPONSE + MAX_FRAME)
                .map_err(|e| format!("hub connection: {e}"))?
                .ok_or("the hub closed the connection")?;
            if line.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let v: Value = serde_json::from_slice(&line).map_err(|e| e.to_string())?;
            if v["ok"] == Value::Bool(true) {
                return Ok(v);
            }
            return Err(format!("{}: {}", v["error"].as_str().unwrap_or("error"), v["message"].as_str().unwrap_or("")));
        }
    }

    fn call(&mut self, req: Value) -> Result<Value, String> {
        self.send(&req)?;
        self.read()
    }
}

/// `node join`: checks the hub accepts the token, then saves the settings in this clone.
pub fn join(repo: &Repo, cfg: NodeConfig) -> Result<(), String> {
    // A fresh clone has no `.git/info/exclude` lines yet: the same ones `start` writes.
    repo::check_tokens_ignored(repo)?;
    for f in [".agentmesh/node.toml", ".agentmesh/tokens.json"] {
        if !repo::ignored_by_git(repo, f) {
            return Err(format!("{f} would be visible to git: add .agentmesh/* to .gitignore first"));
        }
    }
    Hub::connect(&cfg)?.call(json!({"op": "node_poll", "info": info(repo), "wait_s": 0}))?;
    std::fs::create_dir_all(&repo.dir).map_err(|e| e.to_string())?;
    // JSON strings are valid TOML basic strings.
    let text = format!("hub = {}\nname = {}\ntoken = {}\n", json!(cfg.hub), json!(cfg.name), json!(cfg.token));
    std::fs::write(config_path(repo), text).map_err(|e| e.to_string())
}

/// For `doctor`: the hub accepts this node and `node run` serves this clone.
pub fn check(repo: &Repo, cfg: &NodeConfig) -> Result<String, String> {
    Hub::connect(cfg)?.call(json!({"op": "node_poll", "info": info(repo), "wait_s": 0}))?;
    if sys::connect(&repo.pipe_name).is_err() {
        return Err(format!("{} is accepted by hub {} but `node run` is not running", cfg.name, cfg.hub));
    }
    Ok(format!("{} serving hub {}", cfg.name, cfg.hub))
}

/// What the hub needs to place helpers: system, CLIs found and free memory.
fn info(repo: &Repo) -> Value {
    let clis = worker::installed_providers(repo);
    json!({
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "cpus": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        "root": repo.root.display().to_string().replace('\\', "/"),
        "clis": clis,
        "ram_free_mb": ram_free_mb(),
        "version": env!("CARGO_PKG_VERSION"),
    })
}

/// shortcut: only Linux reports free memory (enough for a Raspberry Pi); others count as unknown.
fn ram_free_mb() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
    Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
}

struct Node {
    repo: Repo,
    cfg: NodeConfig,
    /// Running workers by task, for kill orders.
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    /// The task branch tip the hub has, per task: uploads send only what follows it.
    hub_tips: Mutex<HashMap<String, (String, String)>>,
}

/// `node run`: serves until stopped. Reconnects to the hub when it goes away.
pub fn run(repo: Repo) -> Result<(), String> {
    let cfg = load_config(&repo)?;
    let mut listener = sys::Listener::bind(&repo.pipe_name)
        .map_err(|e| format!("a broker or node is already running for this clone ({e})"))?;
    let node = Arc::new(Node { repo, cfg, jobs: Mutex::default(), hub_tips: Mutex::default() });
    let n = Arc::clone(&node);
    std::thread::spawn(move || {
        loop {
            match listener.accept() {
                Ok(local) => {
                    let n = Arc::clone(&n);
                    std::thread::spawn(move || relay(&n, local));
                }
                Err(e) => {
                    eprintln!("local connection failed: {e}");
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    });
    println!("node {} serving hub {} from {}", node.cfg.name, node.cfg.hub, node.repo.root.display());
    // Ids of the jobs received, acknowledged on the next poll (also after a reconnection).
    let mut acked: Vec<Value> = Vec::new();
    loop {
        if let Err(e) = control(&node, &mut acked) {
            eprintln!("{e}; retrying in {}s", RETRY.as_secs());
        }
        std::thread::sleep(RETRY);
    }
}

fn control(node: &Arc<Node>, acked: &mut Vec<Value>) -> Result<(), String> {
    let mut hub = Hub::connect(&node.cfg)?;
    loop {
        let req = json!({"op": "node_poll", "info": info(&node.repo), "wait_s": POLL_WAIT_S, "acked": acked});
        let v = hub.call(req)?;
        let jobs = v["jobs"].as_array().cloned().unwrap_or_default();
        *acked = jobs.iter().map(|j| j["id"].clone()).filter(|id| !id.is_null()).collect();
        for job in &jobs {
            let id = job["task"].as_str().unwrap_or("").to_string();
            match job["kind"].as_str() {
                Some("kill") => {
                    if let Some(j) = node.jobs.lock().unwrap_or_else(|p| p.into_inner()).get(&id) {
                        j.terminate();
                    }
                }
                Some("run") => {
                    let (n, job) = (Arc::clone(node), job.clone());
                    std::thread::spawn(move || run_job(&n, &job));
                }
                _ => {}
            }
        }
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    repo::git(dir, args)
}

fn branch_ref(job: &Value) -> String {
    format!("refs/heads/{}", job["branch"].as_str().unwrap_or_default())
}

/// The helper's token, where its MCP bridge looks for it (git-ignored like on the hub).
fn save_token(repo: &Repo, agent: &str, token: &str) -> Result<(), String> {
    let path = repo.tokens_path();
    let mut map: serde_json::Map<String, Value> =
        std::fs::read(&path).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
    map.insert(agent.to_string(), json!(token));
    std::fs::create_dir_all(&repo.dir).map_err(|e| e.to_string())?;
    std::fs::write(&path, serde_json::to_vec_pretty(&map).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn run_job(node: &Arc<Node>, job: &Value) {
    let (id, agent) = (job["task"].as_str().unwrap_or(""), job["agent"].as_str().unwrap_or(""));
    let mut report =
        json!({"op": "node_exit", "task": id, "agent": agent, "timeout_s": job["timeout_s"], "run": job["run"]});
    match work(node, job, &mut report) {
        Ok(()) => {
            if let Err(e) = upload(node, id) {
                report["upload_error"] = json!(e);
            }
        }
        Err(e) => {
            report["finished"] = json!(true);
            report["prompt_error"] = json!(format!("node {}: {e}", node.cfg.name));
        }
    }
    node.jobs.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    // The report must arrive: the hub keeps the task running until it does (or the node is lost).
    for _ in 0..12 {
        match Hub::connect(&node.cfg).and_then(|mut h| h.call(report.clone())) {
            Ok(_) => return,
            Err(e) => {
                eprintln!("{id}: exit report failed: {e}");
                std::thread::sleep(RETRY);
            }
        }
    }
}

/// Fetch the branch, run the worker in the task worktree; the outcome goes into `report`.
fn work(node: &Arc<Node>, job: &Value, report: &mut Value) -> Result<(), String> {
    let (id, agent) = (job["task"].as_str().unwrap_or(""), job["agent"].as_str().unwrap_or(""));
    crate::model::validate_agent_id(agent)?;
    if crate::task::parse_task_id(id).is_none() {
        return Err(format!("bad task id '{id}'"));
    }
    save_token(&node.repo, agent, job["token"].as_str().unwrap_or(""))?;
    let wt = fetch(node, job)?;
    let argv: Vec<String> = serde_json::from_value(job["argv"].clone()).map_err(|e| format!("bad argv: {e}"))?;
    let argv = worker::expand(&argv, &wt, id, agent);
    let logs = node.repo.dir.join("logs");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    let log_path = logs.join(format!("{id}-{agent}.log"));
    let log = std::fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let (child, j) = worker::spawn(&argv, &wt, log, agent)?;
    let j = Arc::new(j);
    node.jobs.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), Arc::clone(&j));
    let (repo, a, token, ack) =
        (node.repo.clone(), agent.to_string(), job["token"].as_str().unwrap_or("").to_string(), job["ack"].as_u64());
    let prompt = job["prompt"].as_str().unwrap_or("").to_string();
    let timeout = Duration::from_secs(job["timeout_s"].as_u64().unwrap_or(1200));
    let r = worker::run(child, &j, prompt, timeout, move || {
        // Through the relay, as the helper: the messages in the prompt are not read again.
        if let Some(up_to) = ack
            && let Ok(mut c) = Client::connect(&repo, &Ident::Agent { id: a, token, session: false })
        {
            let _ = c.call(json!({"op": "inbox", "ack": up_to}));
        }
    });
    report["finished"] = json!(r.finished);
    report["code"] = json!(r.code);
    report["output"] = json!(worker::tail_chars(&r.output, OUTPUT_SENT));
    report["prompt_error"] = json!(r.prompt_error);
    report["log_tail"] = json!(worker::read_log_tail(&log_path).unwrap_or_default());
    report["log"] = json!(log_path.display().to_string());
    Ok(())
}

/// Brings the task branch from the hub and returns the local worktree, created if missing.
fn fetch(node: &Node, job: &Value) -> Result<PathBuf, String> {
    let (id, root) = (job["task"].as_str().unwrap_or(""), &node.repo.root);
    let branch = branch_ref(job);
    let mut have: Vec<String> = Vec::new();
    for r in [branch.as_str(), "HEAD"] {
        if let Ok(sha) = git(root, &["rev-parse", "--verify", "-q", &format!("{r}^{{commit}}")]) {
            have.push(sha);
        }
    }
    let mut hub = Hub::connect(&node.cfg)?;
    hub.send(&json!({"op": "node_fetch", "task": id, "have": have}))?;
    let v = hub.read()?;
    let tip = v["tip"].as_str().ok_or("the hub sent no tip")?.to_string();
    let bytes = v["bytes"].as_u64().unwrap_or(0);
    if bytes > 0 {
        let file = node.repo.dir.join(format!("{id}-from-hub.bundle"));
        let copied = std::fs::File::create(&file).and_then(|mut f| io::copy(&mut (&mut hub.r).take(bytes), &mut f));
        let fetched = match copied {
            Ok(n) if n == bytes => git(root, &["fetch", "-q", &file.display().to_string(), &branch]).map(drop),
            Ok(n) => Err(format!("bundle cut short: {n} of {bytes} bytes")),
            Err(e) => Err(e.to_string()),
        };
        let _ = std::fs::remove_file(&file);
        fetched?;
    }
    let wt = node.repo.dir.join("worktrees").join(id);
    if wt.exists() {
        git(&wt, &["merge", "-q", "--ff-only", &tip])
            .map_err(|e| format!("the local worktree of {id} has commits the hub lacks: {e}"))?;
    } else {
        let name = job["branch"].as_str().unwrap_or_default();
        git(root, &["worktree", "prune"])?;
        git(root, &["branch", "-f", name, &tip])?;
        git(root, &["worktree", "add", "-q", &wt.display().to_string(), name])?;
    }
    node.hub_tips.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), (branch, tip));
    Ok(wt)
}

/// Sends the commits made after the hub's tip; nothing when there are none.
fn upload(node: &Node, id: &str) -> Result<(), String> {
    let Some((branch, base)) = node.hub_tips.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned() else {
        return Ok(());
    };
    let root = &node.repo.root;
    if git(root, &["rev-list", "--count", &format!("{base}..{branch}")])? == "0" {
        return Ok(());
    }
    let file = node.repo.dir.join(format!("{id}-to-hub.bundle"));
    let path = file.display().to_string();
    let data = git(root, &["bundle", "create", "-q", &path, &branch, "--not", &base])
        .and_then(|_| std::fs::read(&file).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&file);
    let data = data?;
    let mut hub = Hub::connect(&node.cfg)?;
    hub.send(&json!({"op": "node_upload", "task": id, "bytes": data.len()}))?;
    hub.r.get_ref().write_all(&data).map_err(|e| format!("hub connection: {e}"))?;
    let tip = hub.read()?["tip"].as_str().unwrap_or(&base).to_string();
    node.hub_tips.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), (branch, tip));
    Ok(())
}

/// A local client (a helper's MCP bridge or CLI) talks to the hub through this node, one request
/// then its response (sequential: Windows serializes I/O on a synchronous pipe handle).
/// `task done` first sends the commits, so the hub checks the work it is handed.
fn relay(node: &Node, local: sys::Conn) {
    let reply = |code: &str, msg: String| {
        let _ = (&local).write_all(format!("{}\n", json!({"ok": false, "error": code, "message": msg})).as_bytes());
    };
    let mut hub = match Hub::connect(&node.cfg) {
        Ok(h) => h,
        Err(e) => return reply("hub_offline", e),
    };
    let mut r = BufReader::new(&local);
    while let Ok(Some(line)) = read_line_limited(&mut r, MAX_FRAME) {
        // The broker does not answer blank lines.
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let req: Value = serde_json::from_slice(&line).unwrap_or_default();
        if req["op"].as_str().is_some_and(|op| op.starts_with("node_")) {
            reply("forbidden", "node operations are not relayed".into());
            continue;
        }
        if req["op"] == "task"
            && req["action"] == "done"
            && let Some(id) = req["task"].as_str()
            && let Err(e) = upload(node, id)
        {
            eprintln!("{id}: sending the commits before done failed: {e}");
        }
        if hub.r.get_ref().write_all(&line).and_then(|_| hub.r.get_ref().write_all(b"\n")).is_err() {
            return reply("hub_offline", "the hub connection dropped".into());
        }
        // Keepalives (blank lines), then the response.
        loop {
            let Ok(Some(resp)) = read_line_limited(&mut hub.r, MAX_RESPONSE + MAX_FRAME) else { return };
            if (&local).write_all(&resp).and_then(|_| (&local).write_all(b"\n")).is_err() {
                return;
            }
            if !resp.iter().all(|b| b.is_ascii_whitespace()) {
                break;
            }
        }
    }
}

/// For `node list` printing: a human line per node.
pub fn describe(n: &Value) -> String {
    let state = if n["online"] == Value::Bool(true) { "online" } else { "offline" };
    let info = &n["info"];
    let clis: Vec<&str> = info["clis"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let ram = info["ram_free_mb"].as_u64().map(|m| format!(", {m} MB free")).unwrap_or_default();
    let running: Vec<&str> = n["running"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    format!(
        "{} {state}{}{ram}{}{}",
        n["node"].as_str().unwrap_or("?"),
        info["os"].as_str().map(|o| format!(", {o}/{}", info["arch"].as_str().unwrap_or("?"))).unwrap_or_default(),
        if clis.is_empty() { String::new() } else { format!(", CLIs: {}", clis.join(" ")) },
        if running.is_empty() { String::new() } else { format!(", running: {}", running.join(" ")) },
    )
}
