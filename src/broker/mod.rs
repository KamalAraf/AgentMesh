//! The broker: a mail carrier with a ledger. It validates, records and delivers; it decides nothing.
//!
//! Every connection is request/response: on a synchronous Windows pipe a blocked ReadFile
//! would also block the WriteFile calls of other threads on the same handle (see `sys`).
//! Live messages arrive by long-poll (`inbox` with `wait_s`) on a Condvar: zero CPU.

mod admin;
mod merge;
mod messages;
mod nodes;
mod roles;
mod summary;
mod tasks;
mod workers;

use crate::client::read_line_limited;
use crate::log::EventLog;
use crate::model::{self, Envelope, GENERAL, MAX_FRAME, PROTOCOL_VERSION, SYSTEM, Subscription, USER};
use crate::repo::{self, Repo};
use crate::sys;
use crate::sys::Conn;
use crate::task::Task;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{self, BufReader, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// During a long-poll, an empty line is written every KEEPALIVE: it detects clients that are gone.
const KEEPALIVE: Duration = Duration::from_secs(10);
const MAX_WAIT_S: u64 = 120;
const SNAPSHOT_EVERY: u32 = 100;
/// (sender, client_ref) pairs remembered for deduplication: resends arrive right away, so the latest are enough.
const DEDUP_CAP: usize = 4096;

#[derive(Debug, Clone)]
struct Agent {
    provider: String,
    subs: Vec<Subscription>,
    /// Role (tag) chosen by the agent or the user; its file is read only on request.
    role: Option<String>,
}

struct Session {
    conn: u64,
    pid: u64,
}

/// Part of the state saved in state.json (the rest is rebuilt from the log).
#[derive(Serialize, Deserialize, Default)]
struct Persisted {
    session_id: String,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    cursors: BTreeMap<String, u64>,
    /// Last successful `merge preview`, still applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preview: Option<crate::merge::Preview>,
}

struct State {
    log: EventLog,
    persisted: Persisted,
    agents: BTreeMap<String, Agent>,
    tokens: BTreeMap<String, String>,
    sessions: HashMap<String, Session>,
    dedup: HashMap<(String, String), u64>,
    dedup_order: VecDeque<(String, String)>,
    /// Tasks by number (natural order: task-2 before task-10). Changes only through events.
    tasks: BTreeMap<u64, Task>,
    since_snapshot: u32,
    stopping: bool,
    /// `stop --drain` in progress: no new claims or retries.
    draining: bool,
    /// Live headless workers, per task.
    workers: HashMap<String, workers::Worker>,
    /// Ids assigned by `agent_auto` waiting for the bridge to open the session.
    reserved: HashMap<String, Instant>,
    /// Headless helpers created with `task spawn`: their worker is the one of their CLI.
    spawned: HashSet<String>,
    /// CLIs that already ran out of limits or credits on a task: failover does not retry them.
    exhausted: HashMap<String, Vec<String>>,
    /// Summary data that the rest of the state does not keep.
    recent: summary::Recent,
    summary_every: u32,
    summary_dirty: bool,
    summary_written_at: Option<Instant>,
    /// Helpers placed on a node by `task spawn --to <cli>@<node>`: their worker runs there.
    placement: HashMap<String, String>,
}

struct Shared {
    repo: Repo,
    st: Mutex<State>,
    summary_write: Mutex<()>,
    cv: Condvar,
    started: Instant,
    next_conn: AtomicU64,
    /// Separate lock, always taken after `st` when both are needed.
    nodes: Mutex<nodes::Nodes>,
    nodes_cv: Condvar,
    /// `workers::auto_claim`: a pass is running / another pass was requested.
    auto_claim_busy: AtomicBool,
    auto_claim_again: AtomicBool,
}

#[derive(Debug)]
struct ApiError {
    code: &'static str,
    message: String,
}

fn err(code: &'static str, message: impl Into<String>) -> ApiError {
    ApiError { code, message: message.into() }
}

type Res = Result<Value, ApiError>;

#[derive(Clone)]
enum Who {
    User,
    Agent(String),
}

impl Who {
    fn name(&self) -> &str {
        match self {
            Who::User => USER,
            Who::Agent(a) => a,
        }
    }
}

impl State {
    fn lock(shared: &Shared) -> MutexGuard<'_, State> {
        // A panic in another thread must not stop the broker: the state stays consistent
        // because every change happens after a successful append to the log.
        shared.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Builds an event with the next seq, writes it and wakes whoever is waiting.
    fn append(
        &mut self,
        shared: &Shared,
        kind: &str,
        from: &str,
        fill: impl FnOnce(&mut Envelope),
    ) -> io::Result<Envelope> {
        let seq = self.log.last_seq() + 1;
        let mut env = Envelope {
            v: PROTOCOL_VERSION,
            seq,
            id: model::msg_id(seq),
            ts: model::now_rfc3339(),
            kind: kind.into(),
            room: None,
            from: from.into(),
            to: vec![],
            reply_to: None,
            task: None,
            hop: 0,
            client_ref: None,
            body: Value::Null,
        };
        fill(&mut env);
        self.log.append(&env)?;
        self.note_event(&env);
        self.recent.note(&env);
        if matches!(kind, "task" | "chat" | "agent" | "summary") {
            self.summary_dirty = true;
            summary::maybe_ask(self, shared);
        }
        self.since_snapshot += 1;
        if self.since_snapshot >= SNAPSHOT_EVERY {
            self.save_snapshot(&shared.repo);
        }
        shared.cv.notify_all();
        Ok(env)
    }

    /// Updates the state derived from an event (also used in the replay at startup).
    fn note_event(&mut self, env: &Envelope) {
        if env.kind == "task"
            && let Ok(task) = serde_json::from_value::<Task>(env.body["task"].clone())
        {
            // Assignee and reviewer follow the task room from when they join it.
            // The subscription stays after a release: whoever worked on the task follows what comes next.
            for a in task.assignee.iter().chain(task.reviewer.iter()) {
                if let Some(agent) = self.agents.get_mut(a)
                    && !agent.subs.iter().any(|s| s.room == task.id)
                {
                    agent.subs.push(Subscription { room: task.id.clone(), joined_seq: env.seq });
                }
            }
            self.tasks.insert(task.num(), task);
        }
        if env.kind == "agent"
            && env.body["action"] == "added"
            && let Some(id) = env.body["agent"].as_str()
        {
            self.agents.insert(
                id.to_string(),
                Agent {
                    provider: env.body["provider"].as_str().unwrap_or("").to_string(),
                    subs: vec![Subscription { room: GENERAL.into(), joined_seq: env.seq }],
                    role: None,
                },
            );
            self.persisted.cursors.entry(id.to_string()).or_insert(env.seq);
        }
        if env.kind == "agent"
            && env.body["action"] == "role"
            && let Some(agent) = env.body["agent"].as_str().and_then(|id| self.agents.get_mut(id))
        {
            agent.role = env.body["role"].as_str().map(String::from);
        }
        // Helpers and their node survive a restart: a retry or a changes review restarts their worker.
        if env.kind == "agent"
            && let Some(id) = env.body["agent"].as_str()
        {
            match env.body["action"].as_str() {
                Some("helper") => {
                    self.spawned.insert(id.to_string());
                    match env.body["node"].as_str() {
                        Some(n) => self.placement.insert(id.to_string(), n.to_string()),
                        None => self.placement.remove(id),
                    };
                }
                Some("interactive") => {
                    self.spawned.remove(id);
                    self.placement.remove(id);
                }
                _ => {}
            }
        }
        if let Some(r) = &env.client_ref {
            self.note_ref(env.from.clone(), r.clone(), env.seq);
        }
    }

    /// Remembers (sender, client_ref) for deduplication, the latest DEDUP_CAP only.
    fn note_ref(&mut self, from: String, r: String, seq: u64) {
        let key = (from, r);
        if self.dedup.insert(key.clone(), seq).is_none() {
            self.dedup_order.push_back(key);
            if self.dedup_order.len() > DEDUP_CAP
                && let Some(old) = self.dedup_order.pop_front()
            {
                self.dedup.remove(&old);
            }
        }
    }

    fn save_snapshot(&mut self, repo: &Repo) {
        self.since_snapshot = 0;
        if let Ok(data) = serde_json::to_vec_pretty(&self.persisted) {
            let _ = write_atomic(&repo.state_path(), &data);
        }
    }

    fn agent_ids(&self) -> Vec<String> {
        self.agents.keys().cloned().collect()
    }

    /// (agent, role) pairs of the agents that have a role.
    fn roles(&self) -> Vec<(String, String)> {
        self.agents.iter().filter_map(|(id, a)| Some((id.clone(), a.role.clone()?))).collect()
    }
}

fn write_atomic(path: &std::path::Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

fn io_err(e: io::Error) -> ApiError {
    err("io_error", format!("log write failed: {e}"))
}

/// Starts the broker in the current process and does not return until it receives `stop`.
pub fn run(repo: Repo) -> Result<(), String> {
    std::fs::create_dir_all(&repo.dir).map_err(|e| e.to_string())?;
    // Lock first (the endpoint), then the log: two brokers never open the same log.
    let mut listener = sys::Listener::bind(&repo.pipe_name)
        .map_err(|e| format!("broker already running for this repository ({e})"))?;
    let gitignore_warning = repo::check_tokens_ignored(&repo)?;

    let mut persisted: Persisted =
        std::fs::read(repo.state_path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
    if persisted.session_id.is_empty() {
        persisted.session_id = format!("s-{}", sys::random_hex(6).map_err(|e| e.to_string())?);
    }
    if persisted.base.is_none() {
        persisted.base = repo::current_branch(&repo.root);
    }
    let tokens: BTreeMap<String, String> =
        std::fs::read(repo.tokens_path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();

    // The replay rebuilds agents and dedup; cursors come from state.json.
    // Only agent and task events are kept whole; of client refs (every mesh_say has one) only the
    // last DEDUP_CAP matter, so a long log does not sit in memory during the replay.
    let mut replay: Vec<Envelope> = Vec::new();
    let mut refs: VecDeque<(String, String, u64)> = VecDeque::new();
    let mut recent = summary::Recent::default();
    let log = EventLog::open(&repo.events_path(), |e| {
        recent.note(e);
        if let Some(r) = &e.client_ref {
            refs.push_back((e.from.clone(), r.clone(), e.seq));
            if refs.len() > DEDUP_CAP {
                refs.pop_front();
            }
        }
        if e.kind == "agent" || e.kind == "task" {
            let mut e = e.clone();
            e.client_ref = None;
            replay.push(e);
        }
    })
    .map_err(|e| e.to_string())?;
    let mut st = State {
        log,
        persisted,
        agents: BTreeMap::new(),
        tokens,
        sessions: HashMap::new(),
        dedup: HashMap::new(),
        dedup_order: VecDeque::new(),
        tasks: BTreeMap::new(),
        since_snapshot: 0,
        stopping: false,
        draining: false,
        workers: HashMap::new(),
        reserved: HashMap::new(),
        spawned: HashSet::new(),
        exhausted: HashMap::new(),
        recent,
        summary_every: crate::worker::summary_every(&repo),
        summary_dirty: true,
        summary_written_at: None,
        placement: HashMap::new(),
    };
    for e in &replay {
        st.note_event(e);
    }
    drop(replay);
    for (from, r, seq) in refs {
        st.note_ref(from, r, seq);
    }

    let shared = Arc::new(Shared {
        repo: repo.clone(),
        st: Mutex::new(st),
        summary_write: Mutex::new(()),
        cv: Condvar::new(),
        started: Instant::now(),
        next_conn: AtomicU64::new(1),
        nodes: Mutex::new(nodes::load(&repo)),
        nodes_cv: Condvar::new(),
        auto_claim_busy: AtomicBool::new(false),
        auto_claim_again: AtomicBool::new(false),
    });
    // A wrong [hub] section must not stop local work: it is reported in the chat.
    let hub = match nodes::listen(&shared) {
        Ok(Some(addr)) => Some(format!("listening for nodes on {addr}")),
        Ok(None) => None,
        Err(m) => Some(format!("nodes disabled: {m}")),
    };
    {
        let mut st = State::lock(&shared);
        let pid = std::process::id();
        st.append(&shared, "system", SYSTEM, |e| {
            e.room = Some(GENERAL.into());
            e.body = json!({"text": format!("broker started (pid {pid})")});
        })
        .map_err(|e| e.to_string())?;
        for text in gitignore_warning.into_iter().chain(hub) {
            st.append(&shared, "system", SYSTEM, |e| {
                e.room = Some(GENERAL.into());
                e.body = json!({"text": text});
            })
            .map_err(|e| e.to_string())?;
        }
        st.save_snapshot(&repo);
    }
    workers::reconcile(&shared);
    // A summary open in an editor must not stop the broker: logged, retried on the next event.
    if let Err(e) = summary::flush(&shared, true) {
        eprintln!("summary write failed: {e}");
    }
    summary::write_guide(&repo);

    let flush_shared = Arc::clone(&shared);
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(250));
            if let Err(e) = summary::flush(&flush_shared, false) {
                eprintln!("summary write failed: {e}");
            }
            if State::lock(&flush_shared).stopping {
                break;
            }
        }
    });

    loop {
        let pipe = match listener.accept() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("connection failed: {e}");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        let conn_id = shared.next_conn.fetch_add(1, Ordering::Relaxed);
        let sh = Arc::clone(&shared);
        std::thread::spawn(move || serve(sh, pipe, conn_id, false));
    }
}

/// The writing side of a client connection: the local endpoint or TCP from a node.
trait Out: Send + 'static {
    fn send(&self, data: &[u8]) -> io::Result<()>;
    /// Before the process exits: make sure the client got what was written.
    fn flush(&self) {}
}

impl Out for Conn {
    fn send(&self, data: &[u8]) -> io::Result<()> {
        let mut w: &Conn = self;
        w.write_all(data)
    }
    fn flush(&self) {
        sys::flush(self)
    }
}

impl Out for std::net::TcpStream {
    fn send(&self, data: &[u8]) -> io::Result<()> {
        let mut w: &std::net::TcpStream = self;
        w.write_all(data)
    }
}

fn respond(pipe: &dyn Out, v: &Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(v).map_err(io::Error::other)?;
    line.push(b'\n');
    pipe.send(&line)
}

/// One connection. `remote`: TCP from a node, which must authenticate first and then may only
/// use the node operations or say hello as a helper it runs.
fn serve<S: Out>(shared: Arc<Shared>, pipe: S, conn: u64, remote: bool)
where
    for<'a> &'a S: io::Read,
{
    let mut who: Option<Who> = None;
    let mut session_agent: Option<String> = None;
    let mut node: Option<String> = None;
    let mut reader = BufReader::new(&pipe);
    loop {
        let line = match read_line_limited(&mut reader, MAX_FRAME) {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(e) => {
                let _ = respond(&pipe, &json!({"ok": false, "error": "bad_frame", "message": e.to_string()}));
                break;
            }
        };
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let req: Value = match serde_json::from_slice(&line) {
            Ok(v) => v,
            Err(e) => {
                let _ = respond(&pipe, &json!({"ok": false, "error": "bad_json", "message": e.to_string()}));
                break;
            }
        };
        let op = req["op"].as_str().unwrap_or("");
        // Raw bytes sent after the response line (node_fetch).
        let mut extra = Vec::new();
        let authed = node.clone();
        let result = match (&who, op, authed.as_deref()) {
            (None, "node_auth", None) if remote => nodes::auth(&shared, &req).map(|n| {
                node = Some(n);
                json!({})
            }),
            _ if remote && node.is_none() => Err(err("auth_required", "the first request must be node_auth")),
            (None, "node_poll", Some(n)) => nodes::poll(&shared, n, &req),
            (None, "node_fetch", Some(n)) => nodes::fetch(&shared, n, &req).map(|(v, data)| {
                extra = data;
                v
            }),
            (None, "node_upload", Some(n)) => nodes::upload(&shared, n, &req, &mut reader),
            (None, "node_exit", Some(n)) => nodes::exit(&shared, n, &req),
            (None, "hello", n) => admin::hello(&shared, &req, conn, n, &mut who, &mut session_agent),
            (None, ..) => Err(err("hello_required", "the first request must be hello")),
            (Some(w), "say", _) => messages::say(&shared, w, &req),
            (Some(w), "inbox", _) => messages::inbox(&shared, w, &req, Some(&pipe)),
            (Some(_), "agents", _) => Ok(admin::agents(&shared)),
            (Some(_), "status", _) => Ok(admin::status(&shared)),
            (Some(w), "summary", _) => summary::handle(&shared, w, &req),
            (Some(w), "role", _) => roles::handle(&shared, w, &req),
            (Some(Who::User), "add", _) => admin::add(&shared, &req),
            (Some(Who::User), "agent_auto", _) => admin::agent_auto(&shared, &req),
            (Some(w), "task", _) => tasks::handle(&shared, w, &req),
            (Some(w), "review", _) => merge::review(&shared, w, &req),
            (Some(Who::User), "merge", _) => merge::handle(&shared, &req),
            (Some(Who::User), "node", _) => nodes::handle(&shared, &req),
            (Some(Who::User), "stop", _) => match admin::stop(&shared, &req, &pipe) {
                Ok(mut v) => {
                    if let Err(e) = summary::flush(&shared, true) {
                        eprintln!("summary write failed during shutdown: {e}");
                    }
                    v["ok"] = Value::Bool(true);
                    let _ = respond(&pipe, &v);
                    pipe.flush();
                    std::process::exit(0);
                }
                Err(e) => Err(e),
            },
            (Some(Who::Agent(_)), "add" | "agent_auto" | "stop" | "merge" | "node", _) => {
                Err(err("forbidden", format!("'{op}' is reserved to the user")))
            }
            (Some(_), ..) => Err(err("unknown_op", format!("unknown operation: '{op}'"))),
        };
        let resp = match result {
            Ok(mut v) => {
                v["ok"] = Value::Bool(true);
                v
            }
            Err(e) => json!({"ok": false, "error": e.code, "message": e.message}),
        };
        if respond(&pipe, &resp).is_err() || pipe.send(&extra).is_err() {
            break;
        }
        // A node that failed authentication gets no second try on this connection.
        if remote && node.is_none() {
            break;
        }
    }
    if let Some(agent) = session_agent {
        let mut st = State::lock(&shared);
        if st.sessions.get(&agent).is_some_and(|s| s.conn == conn) {
            st.sessions.remove(&agent);
            let _ = st.append(&shared, "agent", SYSTEM, |e| {
                e.room = Some(GENERAL.into());
                e.body = json!({"action": "disconnected", "agent": agent});
            });
        }
    }
}
