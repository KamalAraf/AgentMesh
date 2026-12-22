//! Nodes: other devices that run helpers for this hub. A node connects over TCP (loopback or
//! Tailscale), authenticates with its own token, then acts only as the helpers it is running.
//! Code moves as git bundles over the same connection; review, merge and push stay on the hub.

use super::{ApiError, Res, Shared, State, err, tasks, workers};
use crate::repo::{self, Repo};
use crate::task::{self, Task};
use crate::worker::{self, AgentConfig, RunResult};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{self, Read};
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

/// A node that has not polled for this long is lost: its running tasks are blocked.
const LOST_AFTER: Duration = Duration::from_secs(90);
const MAX_POLL_S: u64 = 30;
/// Largest git bundle accepted in either direction.
pub const MAX_BUNDLE: u64 = 512 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Nodes {
    /// Node name -> token, saved in .agentmesh/nodes.json (git-ignored like tokens.json).
    tokens: BTreeMap<String, String>,
    live: HashMap<String, Live>,
    /// Job ids are `<prefix>-<n>`: random per hub run, so an ack meant for a previous run matches nothing.
    prefix: String,
    next_job: u64,
}

struct Live {
    info: Value,
    last_seen: Instant,
    jobs: VecDeque<Value>,
}

fn tokens_path(repo: &Repo) -> PathBuf {
    repo.dir.join("nodes.json")
}

pub(super) fn load(repo: &Repo) -> Nodes {
    let tokens =
        std::fs::read(tokens_path(repo)).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
    let prefix = crate::sys::random_hex(4).unwrap_or_else(|_| format!("{:x}", std::process::id()));
    Nodes { tokens, live: HashMap::new(), prefix, next_job: 0 }
}

fn lock(shared: &Shared) -> MutexGuard<'_, Nodes> {
    shared.nodes.lock().unwrap_or_else(|p| p.into_inner())
}

/// Loopback, or Tailscale (100.64.0.0/10, fd7a:115c:a1e0::/48) whose WireGuard tunnel encrypts the traffic.
fn private_enough(a: &SocketAddr) -> bool {
    match a.ip() {
        IpAddr::V4(ip) => ip.is_loopback() || (ip.octets()[0] == 100 && ip.octets()[1] & 0xC0 == 64),
        IpAddr::V6(ip) => ip.is_loopback() || ip.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

/// Starts the TCP listener of `[hub]`, if configured, and the watchdog of lost nodes.
/// Returns the address it listens on.
pub(super) fn listen(shared: &Arc<Shared>) -> Result<Option<String>, String> {
    let Some(cfg) = worker::hub_config(&shared.repo)? else { return Ok(None) };
    let addr: SocketAddr = cfg.listen.parse().map_err(|e| format!("[hub] listen '{}': {e}", cfg.listen))?;
    if !cfg.allow_insecure_network && !private_enough(&addr) {
        return Err(format!(
            "[hub] listen {addr}: use a loopback or Tailscale address (100.64.0.0/10), whose tunnel encrypts \
the traffic; AgentMesh itself does not (allow_insecure_network = true overrides this)"
        ));
    }
    let listener = TcpListener::bind(addr).map_err(|e| format!("[hub] listen {addr}: {e}"))?;
    let sh = Arc::clone(shared);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    let _ = s.set_nodelay(true);
                    let id = sh.next_conn.fetch_add(1, Ordering::Relaxed);
                    let sh = Arc::clone(&sh);
                    std::thread::spawn(move || super::serve(sh, s, id, true));
                }
                Err(e) => eprintln!("node connection failed: {e}"),
            }
        }
    });
    let sh = Arc::clone(shared);
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(15));
            block_lost(&sh);
        }
    });
    Ok(Some(addr.to_string()))
}

/// `node add|rm|list` (the user only).
pub(super) fn handle(shared: &Shared, req: &Value) -> Res {
    let name = req["node"].as_str().unwrap_or("");
    match req["action"].as_str().unwrap_or("") {
        "list" => Ok(json!({"nodes": list(shared)})),
        "add" => {
            crate::model::validate_agent_id(name).map_err(|m| err("bad_node", m.replace("agent id", "node name")))?;
            let token = crate::sys::random_hex(16).map_err(|e| err("io_error", e.to_string()))?;
            let mut n = lock(shared);
            if n.tokens.contains_key(name) {
                return Err(err("node_exists", format!("node '{name}' exists: remove it first (node rm {name})")));
            }
            let mut tokens = n.tokens.clone();
            tokens.insert(name.to_string(), token.clone());
            save(&shared.repo, &tokens)?;
            n.tokens = tokens;
            let listen = worker::hub_config(&shared.repo).ok().flatten().map(|c| c.listen);
            Ok(json!({"node": name, "token": token, "listen": listen}))
        }
        "rm" => {
            let mut n = lock(shared);
            if !n.tokens.contains_key(name) {
                return Err(err("unknown_node", format!("no node '{name}'")));
            }
            let mut tokens = n.tokens.clone();
            tokens.remove(name);
            save(&shared.repo, &tokens)?;
            n.tokens = tokens;
            n.live.remove(name);
            Ok(json!({"node": name}))
        }
        a => Err(err("bad_action", format!("node: unknown action '{a}' (add, rm, list)"))),
    }
}

fn save(repo: &Repo, tokens: &BTreeMap<String, String>) -> Result<(), ApiError> {
    if !repo::ignored_by_git(repo, ".agentmesh/nodes.json") {
        return Err(err("not_ignored", "add .agentmesh/* to .gitignore first: node tokens must stay out of git"));
    }
    let data = serde_json::to_vec_pretty(tokens).map_err(|e| err("io_error", e.to_string()))?;
    super::write_atomic(&tokens_path(repo), &data).map_err(|e| err("io_error", e.to_string()))
}

fn list(shared: &Shared) -> Vec<Value> {
    let running: Vec<(String, String)> =
        State::lock(shared).workers.iter().filter_map(|(task, w)| Some((w.node.clone()?, task.clone()))).collect();
    let n = lock(shared);
    n.tokens
        .keys()
        .map(|name| {
            let live = n.live.get(name);
            json!({
                "node": name,
                "online": live.is_some_and(|l| l.last_seen.elapsed() < LOST_AFTER),
                "last_seen_s": live.map(|l| l.last_seen.elapsed().as_secs()),
                "info": live.map(|l| l.info.clone()).unwrap_or(Value::Null),
                "running": running.iter().filter(|(nd, _)| nd == name).map(|(_, t)| t).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// First request of a TCP connection: the node's name if its token is right.
pub(super) fn auth(shared: &Shared, req: &Value) -> Result<String, ApiError> {
    let (name, token) = (req["node"].as_str().unwrap_or(""), req["token"].as_str().unwrap_or(""));
    match lock(shared).tokens.get(name) {
        Some(t) if !token.is_empty() && t == token => Ok(name.to_string()),
        _ => Err(err("bad_token", format!("unknown node '{name}' or wrong token"))),
    }
}

/// A node may say hello only as a helper it is running.
pub(super) fn runs_agent(st: &State, node: &str, agent: &str) -> bool {
    st.workers.values().any(|w| w.agent == agent && w.node.as_deref() == Some(node))
}

fn owns(st: &State, node: &str, task: &str) -> bool {
    st.workers.get(task).is_some_and(|w| w.node.as_deref() == Some(node))
}

/// Error unless the node polled recently.
pub(super) fn online(shared: &Shared, node: &str) -> Result<(), String> {
    let n = lock(shared);
    if !n.tokens.contains_key(node) {
        return Err(format!("no node '{node}' (agentmesh node list)"));
    }
    match n.live.get(node) {
        Some(l) if l.last_seen.elapsed() < LOST_AFTER => Ok(()),
        _ => Err(format!("node '{node}' is offline: start `agentmesh node run` there")),
    }
}

pub(super) fn has_cli(shared: &Shared, node: &str, cli: &str) -> bool {
    lock(shared).live.get(node).is_some_and(|l| l.info["clis"].as_array().is_some_and(|c| c.iter().any(|x| x == cli)))
}

/// `cli@auto`: the online node with the CLI and the fewest running workers (then the most free
/// memory), or the hub itself (None) when it has the CLI and is no busier.
pub(super) fn choose(shared: &Shared, provider: &str) -> Result<Option<String>, ApiError> {
    let busy: HashMap<Option<String>, usize> = State::lock(shared).workers.values().fold(HashMap::new(), |mut m, w| {
        *m.entry(w.node.clone()).or_default() += 1;
        m
    });
    let mut best: Option<(usize, i64, Option<String>)> = None;
    if worker::available(&shared.repo, provider).is_ok() {
        best = Some((busy.get(&None).copied().unwrap_or(0), 0, None));
    }
    for (name, l) in lock(shared).live.iter().filter(|(_, l)| l.last_seen.elapsed() < LOST_AFTER) {
        if !l.info["clis"].as_array().is_some_and(|c| c.iter().any(|x| x == provider)) {
            continue;
        }
        let load = busy.get(&Some(name.clone())).copied().unwrap_or(0);
        let ram = l.info["ram_free_mb"].as_i64().unwrap_or(0);
        if best.as_ref().is_none_or(|(b, r, _)| (load, -ram) < (*b, -*r)) {
            best = Some((load, ram, Some(name.clone())));
        }
    }
    best.map(|(_, _, n)| n).ok_or_else(|| err("no_worker", format!("no online node or local install has '{provider}'")))
}

/// The task's worktree on the node (it reports its repository root), for the prompt.
pub(super) fn worktree_of(shared: &Shared, node: &str, task: &str) -> Result<PathBuf, String> {
    online(shared, node)?;
    let root = lock(shared).live.get(node).and_then(|l| l.info["root"].as_str().map(String::from));
    let root = root.ok_or_else(|| format!("node '{node}' did not report its repository"))?;
    Ok(PathBuf::from(format!("{root}/.agentmesh/worktrees/{task}")))
}

/// Queues the run of the helper's worker on the node and records it as the task's worker.
pub(super) fn run_on(
    shared: &Shared,
    node: &str,
    t: &Task,
    agent: &str,
    cfg: &AgentConfig,
    prompt: String,
    ack: Option<u64>,
) -> Result<(), String> {
    let mut st = State::lock(shared);
    let token = st.tokens.get(agent).cloned().ok_or_else(|| format!("token of '{agent}' missing"))?;
    let run = st.log.last_seq();
    let job = json!({
        "kind": "run", "task": t.id, "agent": agent, "token": token, "argv": cfg.worker,
        "timeout_s": cfg.timeout_s(), "prompt": prompt, "ack": ack,
        "branch": t.branch, "fork_point": t.fork_point, "run": run,
    });
    st.workers.insert(t.id.clone(), workers::remote(agent, node, run));
    drop(st);
    queue(shared, node, job);
    Ok(())
}

pub(super) fn queue(shared: &Shared, node: &str, mut job: Value) {
    let mut n = lock(shared);
    if n.tokens.contains_key(node) {
        n.next_job += 1;
        job["id"] = json!(format!("{}-{}", n.prefix, n.next_job));
        // A node not seen since the hub started gets the job on its first poll; it is not online yet.
        let unseen = Instant::now().checked_sub(LOST_AFTER).unwrap_or_else(Instant::now);
        let l = n.live.entry(node.to_string()).or_insert_with(|| Live {
            info: Value::Null,
            last_seen: unseen,
            jobs: VecDeque::new(),
        });
        l.jobs.push_back(job);
    }
    shared.nodes_cv.notify_all();
}

/// Before the hub exits: wait up to `max` for the online nodes to acknowledge their queued jobs.
pub(super) fn wait_acked(shared: &Shared, max: Duration) {
    let deadline = Instant::now() + max;
    let mut n = lock(shared);
    while n.live.values().any(|l| !l.jobs.is_empty() && l.last_seen.elapsed() < LOST_AFTER) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let slice = (deadline - now).min(Duration::from_millis(100));
        n = shared.nodes_cv.wait_timeout(n, slice).unwrap_or_else(|p| p.into_inner()).0;
    }
}

/// `node_poll`: records the node's info and returns its queued jobs, waiting up to `wait_s`.
/// A job stays queued, and is sent again, until a poll lists its id in `acked`: a dropped
/// connection does not lose it. Nodes that send no `acked` get each job once.
pub(super) fn poll(shared: &Shared, node: &str, req: &Value) -> Res {
    let acked = req["acked"].as_array();
    let wait = Duration::from_secs(req["wait_s"].as_u64().unwrap_or(0).min(MAX_POLL_S));
    let deadline = Instant::now() + wait;
    let mut n = lock(shared);
    loop {
        if !n.tokens.contains_key(node) {
            return Err(err("bad_token", format!("node '{node}' was removed")));
        }
        let l = n.live.entry(node.to_string()).or_insert_with(|| Live {
            info: Value::Null,
            last_seen: Instant::now(),
            jobs: VecDeque::new(),
        });
        l.last_seen = Instant::now();
        if !req["info"].is_null() {
            l.info = req["info"].clone();
        }
        if let Some(acked) = acked {
            l.jobs.retain(|j| !acked.contains(&j["id"]));
        }
        let now = Instant::now();
        if !l.jobs.is_empty() || now >= deadline {
            let jobs: Vec<Value> = match acked {
                Some(_) => l.jobs.iter().cloned().collect(),
                None => l.jobs.drain(..).collect(),
            };
            return Ok(json!({"jobs": jobs}));
        }
        n = shared.nodes_cv.wait_timeout(n, deadline - now).unwrap_or_else(|p| p.into_inner()).0;
    }
}

fn task_of(shared: &Shared, node: &str, req: &Value) -> Result<Task, ApiError> {
    let st = State::lock(shared);
    let t = tasks::get(&st, req)?;
    if !owns(&st, node, &t.id) {
        return Err(err("forbidden", format!("{} is not running on node '{node}'", t.id)));
    }
    Ok(t)
}

fn git(dir: &std::path::Path, args: &[&str]) -> Result<String, ApiError> {
    repo::git(dir, args).map_err(|m| err("git_error", m))
}

fn bundle_file(repo: &Repo, name: String) -> Result<PathBuf, ApiError> {
    let dir = repo.dir.join("bundles");
    std::fs::create_dir_all(&dir).map_err(|e| err("io_error", e.to_string()))?;
    Ok(dir.join(name))
}

/// `node_fetch`: the task branch as a bundle, without the commits the node says it has.
/// An empty bundle (the node has the tip) is returned as 0 bytes.
pub(super) fn fetch(shared: &Shared, node: &str, req: &Value) -> Result<(Value, Vec<u8>), ApiError> {
    let t = task_of(shared, node, req)?;
    let root = &shared.repo.root;
    let branch = format!("refs/heads/{}", t.branch.as_deref().unwrap_or_default());
    let tip = git(root, &["rev-parse", &branch])?;
    let have: Vec<&str> = req["have"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|h| matches!(h.len(), 40 | 64) && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .take(50)
        .filter(|h| repo::git(root, &["cat-file", "-e", &format!("{h}^{{commit}}")]).is_ok())
        .collect();
    if have.contains(&tip.as_str()) {
        return Ok((json!({"tip": tip, "bytes": 0}), vec![]));
    }
    let file = bundle_file(&shared.repo, format!("{}-to-{node}.bundle", t.id))?;
    let path = file.display().to_string();
    let mut args = vec!["bundle", "create", "-q", &path, &branch];
    if !have.is_empty() {
        args.push("--not");
        args.extend(&have);
    }
    git(root, &args)?;
    let data = std::fs::read(&file).map_err(|e| err("io_error", e.to_string()));
    let _ = std::fs::remove_file(&file);
    let data = data?;
    Ok((json!({"tip": tip, "bytes": data.len()}), data))
}

/// `node_upload`: `bytes` raw bytes follow the request line: the task branch as made on the node.
/// The hub worktree fast-forwards to it; then `done` checks it like local work.
pub(super) fn upload(shared: &Shared, node: &str, req: &Value, body: &mut impl Read) -> Res {
    let bytes = req["bytes"].as_u64().unwrap_or(0);
    if bytes > MAX_BUNDLE {
        return Err(err("too_large", format!("bundle of {bytes} bytes: the limit is {MAX_BUNDLE}")));
    }
    // Read the body first, so the connection stays in step even when the upload is refused.
    let id = task::parse_task_id(req["task"].as_str().unwrap_or("")).map(task::task_id).unwrap_or_default();
    let file = bundle_file(&shared.repo, format!("{id}-from-{node}.bundle"))?;
    let copied = std::fs::File::create(&file).and_then(|mut f| io::copy(&mut body.take(bytes), &mut f));
    let result = match copied {
        Ok(n) if n == bytes => apply_upload(shared, node, req, &file),
        Ok(n) => Err(err("io_error", format!("upload cut short: {n} of {bytes} bytes"))),
        Err(e) => Err(err("io_error", e.to_string())),
    };
    let _ = std::fs::remove_file(&file);
    result
}

fn apply_upload(shared: &Shared, node: &str, req: &Value, file: &std::path::Path) -> Res {
    let t = task_of(shared, node, req)?;
    let wt = task::worktree_path(&shared.repo, &t.id);
    let branch = format!("refs/heads/{}", t.branch.as_deref().unwrap_or_default());
    git(&wt, &["fetch", "-q", &file.display().to_string(), &branch])?;
    git(&wt, &["merge", "-q", "--ff-only", "FETCH_HEAD"])
        .map_err(|e| err("diverged", format!("{}: the hub branch has other commits: {}", t.id, e.message)))?;
    Ok(json!({"tip": git(&wt, &["rev-parse", "HEAD"])?}))
}

/// `node_exit`: how the worker ended on the node; same outcome rules as a local worker.
pub(super) fn exit(shared: &Arc<Shared>, node: &str, req: &Value) -> Res {
    let (id, agent) = (req["task"].as_str().unwrap_or(""), req["agent"].as_str().unwrap_or(""));
    // A cancel, release or retry already replaced the record: this report is stale.
    // Nodes older than the `run` field are matched by node and agent only.
    let current = State::lock(shared).workers.get(id).and_then(|w| {
        let same = w.node.as_deref() == Some(node) && w.agent == agent;
        (same && req["run"].as_u64().is_none_or(|r| r == w.run)).then_some(w.run)
    });
    let Some(run_id) = current else { return Ok(json!({"ignored": true})) };
    let output = req["output"].as_str().unwrap_or("").to_string();
    if let Some(e) = req["upload_error"].as_str() {
        let reason = format!("node {node}: sending the work back failed: {e}");
        workers::finish(shared, id, agent, run_id, output.trim(), Err(reason));
        return Ok(json!({}));
    }
    let run = RunResult {
        finished: req["finished"].as_bool().unwrap_or(false),
        code: req["code"].as_i64().map(|c| c as i32),
        output,
        prompt_error: req["prompt_error"].as_str().map(String::from),
    };
    let log = format!("log on node {node}: {}", req["log"].as_str().unwrap_or("?"));
    let log_tail = req["log_tail"].as_str().unwrap_or("").to_string();
    workers::conclude(shared, id, agent, run_id, run, || log_tail, &log, req["timeout_s"].as_u64().unwrap_or(0));
    Ok(json!({}))
}

/// Blocks the tasks running on nodes that stopped polling.
fn block_lost(shared: &Shared) {
    let lost: Vec<String> = {
        let n = lock(shared);
        n.tokens
            .keys()
            .filter(|k| n.live.get(*k).is_none_or(|l| l.last_seen.elapsed() >= LOST_AFTER))
            .cloned()
            .collect()
    };
    let stranded: Vec<(String, String, String)> = {
        let mut st = State::lock(shared);
        let ids: Vec<String> = st
            .workers
            .iter()
            .filter(|(_, w)| w.node.as_ref().is_some_and(|n| lost.contains(n) || !lock(shared).tokens.contains_key(n)))
            .map(|(id, _)| id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|id| st.workers.remove(&id).map(|w| (id, w.agent, w.node.unwrap_or_default())))
            .collect()
    };
    for (id, agent, node) in stranded {
        let reason = format!("node {node} unreachable for {}s: retry or release the task", LOST_AFTER.as_secs());
        tasks::block_by_system(shared, &id, &agent, &reason);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_and_tailscale_are_private_enough() {
        let ok = |s: &str| private_enough(&s.parse().unwrap());
        assert!(ok("127.0.0.1:7733") && ok("[::1]:7733"));
        assert!(ok("100.64.0.1:7733") && ok("100.127.255.254:7733"));
        assert!(ok("[fd7a:115c:a1e0::1]:7733"));
        assert!(!ok("100.128.0.1:7733") && !ok("192.168.1.10:7733") && !ok("0.0.0.0:7733"));
    }
}
