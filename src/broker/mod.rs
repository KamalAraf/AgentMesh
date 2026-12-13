//! Il broker: postino con registro. Valida, registra e consegna; non decide nulla.
//!
//! Ogni connessione è richiesta/risposta: su una pipe sincrona di Windows una ReadFile
//! bloccata bloccherebbe anche le WriteFile di altri thread sullo stesso handle.
//! I messaggi live arrivano con long-poll (`inbox` con `wait_s`) su una Condvar: zero CPU.

mod admin;
mod merge;
mod messages;
mod roles;
mod summary;
mod tasks;
mod workers;

use crate::client::read_line_limited;
use crate::log::EventLog;
use crate::model::{self, Envelope, GENERAL, MAX_FRAME, PROTOCOL_VERSION, SYSTEM, Subscription, USER};
use crate::repo::{self, Repo};
use crate::task::Task;
use crate::win;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Durante un long-poll, ogni KEEPALIVE si scrive una riga vuota: scopre i client spariti.
const KEEPALIVE: Duration = Duration::from_secs(10);
const MAX_WAIT_S: u64 = 120;
const SNAPSHOT_EVERY: u32 = 100;
/// Coppie (mittente, client_ref) ricordate per la deduplica: i reinvii arrivano subito, quindi bastano le ultime.
const DEDUP_CAP: usize = 4096;

#[derive(Debug, Clone)]
struct Agent {
    provider: String,
    subs: Vec<Subscription>,
    /// Ruolo (tag) scelto dall'agente o dall'utente; il suo file si legge solo a richiesta.
    role: Option<String>,
}

struct Session {
    conn: u64,
    pid: u64,
}

/// Parte dello stato salvata in state.json (il resto si ricostruisce dal log).
#[derive(Serialize, Deserialize, Default)]
struct Persisted {
    session_id: String,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    cursors: BTreeMap<String, u64>,
    /// Ultimo `merge preview` riuscito, ancora applicabile.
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
    /// Task per numero (ordine naturale: task-2 prima di task-10). Cambia solo tramite eventi.
    tasks: BTreeMap<u64, Task>,
    since_snapshot: u32,
    stopping: bool,
    /// `stop --drain` in corso: niente nuovi claim né retry.
    draining: bool,
    /// Worker headless vivi, per task.
    workers: HashMap<String, workers::Worker>,
    /// Id assegnati da `agent_auto` in attesa che il bridge apra la sessione.
    reserved: HashMap<String, Instant>,
    /// Aiutanti headless creati con `task spawn`: il loro worker è quello della loro CLI.
    spawned: HashSet<String>,
    /// CLI che hanno già esaurito limiti o crediti su un task: il failover non le riprova.
    exhausted: HashMap<String, Vec<String>>,
    /// Dati del riassunto che il resto dello stato non tiene.
    recent: summary::Recent,
    summary_every: u32,
}

struct Shared {
    repo: Repo,
    st: Mutex<State>,
    cv: Condvar,
    started: Instant,
    next_conn: AtomicU64,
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
        // Un panic in un altro thread non deve fermare il broker: lo stato resta coerente
        // perché ogni modifica avviene dopo l'append riuscito sul log.
        shared.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Costruisce un evento con il prossimo seq, lo scrive e sveglia chi aspetta.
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
            summary::write(self, shared);
            summary::maybe_ask(self, shared);
        }
        self.since_snapshot += 1;
        if self.since_snapshot >= SNAPSHOT_EVERY {
            self.save_snapshot(&shared.repo);
        }
        shared.cv.notify_all();
        Ok(env)
    }

    /// Aggiorna lo stato derivato da un evento (usato anche nel replay all'avvio).
    fn note_event(&mut self, env: &Envelope) {
        if env.kind == "task"
            && let Ok(task) = serde_json::from_value::<Task>(env.body["task"].clone())
        {
            // Assegnatario e reviewer seguono la stanza del task da quando ne fanno parte.
            // L'iscrizione resta anche dopo un release: chi ha lavorato al task ne segue il seguito.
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
        if let Some(r) = &env.client_ref {
            let key = (env.from.clone(), r.clone());
            if self.dedup.insert(key.clone(), env.seq).is_none() {
                self.dedup_order.push_back(key);
                if self.dedup_order.len() > DEDUP_CAP
                    && let Some(old) = self.dedup_order.pop_front()
                {
                    self.dedup.remove(&old);
                }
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

    /// Coppie (agente, ruolo) degli agenti che hanno un ruolo.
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
    err("io_error", format!("scrittura del log fallita: {e}"))
}

/// Avvia il broker nel processo corrente e non ritorna finché non riceve `stop`.
pub fn run(repo: Repo) -> Result<(), String> {
    std::fs::create_dir_all(&repo.dir).map_err(|e| e.to_string())?;
    let sec = win::PipeSecurity::current_user_only().map_err(|e| e.to_string())?;
    // Prima il lock (prima istanza della pipe), poi il log: due broker non aprono mai lo stesso log.
    let first = win::create_pipe_instance(&repo.pipe_name, &sec, true)
        .map_err(|e| format!("broker già attivo per questo repository ({e})"))?;

    let mut persisted: Persisted =
        std::fs::read(repo.state_path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
    if persisted.session_id.is_empty() {
        persisted.session_id = format!("s-{}", win::random_hex(6).map_err(|e| e.to_string())?);
    }
    if persisted.base.is_none() {
        persisted.base = repo::current_branch(&repo.root);
    }
    let tokens: BTreeMap<String, String> =
        std::fs::read(repo.tokens_path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();

    // Il replay ricostruisce agenti e dedup; i cursori vengono da state.json.
    let mut replay: Vec<Envelope> = Vec::new();
    let mut recent = summary::Recent::default();
    let log = EventLog::open(&repo.events_path(), |e| {
        recent.note(e);
        if e.kind == "agent" || e.kind == "task" || e.client_ref.is_some() {
            replay.push(e.clone());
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
    };
    for e in &replay {
        st.note_event(e);
    }
    drop(replay);

    let shared = Arc::new(Shared {
        repo: repo.clone(),
        st: Mutex::new(st),
        cv: Condvar::new(),
        started: Instant::now(),
        next_conn: AtomicU64::new(1),
    });
    {
        let mut st = State::lock(&shared);
        let pid = std::process::id();
        st.append(&shared, "system", SYSTEM, |e| {
            e.room = Some(GENERAL.into());
            e.body = json!({"text": format!("broker avviato (pid {pid})")});
        })
        .map_err(|e| e.to_string())?;
        st.save_snapshot(&repo);
        summary::write(&st, &shared);
    }
    summary::write_guide(&repo);

    let mut pipe = first;
    loop {
        if let Err(e) = win::wait_for_client(&pipe) {
            eprintln!("connessione fallita: {e}");
            continue;
        }
        // Subito una nuova istanza, così i client successivi non trovano la pipe occupata.
        let next = win::create_pipe_instance(&repo.pipe_name, &sec, false).map_err(|e| e.to_string())?;
        let conn_id = shared.next_conn.fetch_add(1, Ordering::Relaxed);
        let sh = Arc::clone(&shared);
        std::thread::spawn(move || serve(sh, pipe, conn_id));
        pipe = next;
    }
}

fn respond(pipe: &File, v: &Value) -> io::Result<()> {
    let mut line = serde_json::to_vec(v).map_err(io::Error::other)?;
    line.push(b'\n');
    let mut w = pipe;
    w.write_all(&line)
}

fn serve(shared: Arc<Shared>, pipe: File, conn: u64) {
    let mut who: Option<Who> = None;
    let mut session_agent: Option<String> = None;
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
        let result = match (&who, op) {
            (None, "hello") => admin::hello(&shared, &req, conn, &mut who, &mut session_agent),
            (None, _) => Err(err("hello_required", "la prima richiesta deve essere hello")),
            (Some(w), "say") => messages::say(&shared, w, &req),
            (Some(w), "inbox") => messages::inbox(&shared, w, &req, Some(&pipe)),
            (Some(_), "agents") => Ok(admin::agents(&shared)),
            (Some(_), "status") => Ok(admin::status(&shared)),
            (Some(w), "summary") => summary::handle(&shared, w, &req),
            (Some(w), "role") => roles::handle(&shared, w, &req),
            (Some(Who::User), "add") => admin::add(&shared, &req),
            (Some(Who::User), "agent_auto") => admin::agent_auto(&shared, &req),
            (Some(w), "task") => tasks::handle(&shared, w, &req),
            (Some(w), "review") => merge::review(&shared, w, &req),
            (Some(Who::User), "merge") => merge::handle(&shared, &req),
            (Some(Who::User), "stop") => match admin::stop(&shared, &req, &pipe) {
                Ok(mut v) => {
                    v["ok"] = Value::Bool(true);
                    let _ = respond(&pipe, &v);
                    win::flush_pipe(&pipe);
                    std::process::exit(0);
                }
                Err(e) => Err(e),
            },
            (Some(Who::Agent(_)), "add" | "agent_auto" | "stop" | "merge") => {
                Err(err("forbidden", format!("'{op}' è riservato all'utente")))
            }
            (Some(_), _) => Err(err("unknown_op", format!("operazione sconosciuta: '{op}'"))),
        };
        let resp = match result {
            Ok(mut v) => {
                v["ok"] = Value::Bool(true);
                v
            }
            Err(e) => json!({"ok": false, "error": e.code, "message": e.message}),
        };
        if respond(&pipe, &resp).is_err() {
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
