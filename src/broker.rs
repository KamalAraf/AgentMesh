//! Il broker: postino con registro. Valida, registra e consegna; non decide nulla.
//!
//! Ogni connessione è richiesta/risposta: su una pipe sincrona di Windows una ReadFile
//! bloccata bloccherebbe anche le WriteFile di altri thread sullo stesso handle.
//! I messaggi live arrivano con long-poll (`inbox` con `wait_s`) su una Condvar: zero CPU.

use crate::client::read_line_limited;
use crate::log::{EventLog, LogView};
use crate::model::{
    self, Envelope, GENERAL, MAX_FRAME, MAX_HOPS, MAX_RESPONSE, MAX_TEXT, PROTOCOL_VERSION,
    Subscription, SYSTEM, USER,
};
use crate::repo::{self, Repo};
use crate::win;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Durante un long-poll, ogni KEEPALIVE si scrive una riga vuota: scopre i client spariti.
const KEEPALIVE: Duration = Duration::from_secs(10);
const MAX_WAIT_S: u64 = 120;
const SNAPSHOT_EVERY: u32 = 100;
/// shortcut: dedup limitata alle ultime N coppie (mittente, client_ref); i reinvii arrivano subito.
const DEDUP_CAP: usize = 4096;

#[derive(Debug, Clone)]
struct Agent {
    provider: String,
    subs: Vec<Subscription>,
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
}

struct State {
    log: EventLog,
    persisted: Persisted,
    agents: BTreeMap<String, Agent>,
    tokens: BTreeMap<String, String>,
    sessions: HashMap<String, Session>,
    dedup: HashMap<(String, String), u64>,
    dedup_order: VecDeque<(String, String)>,
    since_snapshot: u32,
    stopping: bool,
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
        self.since_snapshot += 1;
        if self.since_snapshot >= SNAPSHOT_EVERY {
            self.save_snapshot(&shared.repo);
        }
        shared.cv.notify_all();
        Ok(env)
    }

    /// Aggiorna lo stato derivato da un evento (usato anche nel replay all'avvio).
    fn note_event(&mut self, env: &Envelope) {
        if env.kind == "agent" && env.body["action"] == "added" {
            if let Some(id) = env.body["agent"].as_str() {
                self.agents.insert(
                    id.to_string(),
                    Agent {
                        provider: env.body["provider"].as_str().unwrap_or("").to_string(),
                        subs: vec![Subscription { room: GENERAL.into(), joined_seq: env.seq }],
                    },
                );
                self.persisted.cursors.entry(id.to_string()).or_insert(env.seq);
            }
        }
        if let Some(r) = &env.client_ref {
            let key = (env.from.clone(), r.clone());
            if self.dedup.insert(key.clone(), env.seq).is_none() {
                self.dedup_order.push_back(key);
                if self.dedup_order.len() > DEDUP_CAP {
                    if let Some(old) = self.dedup_order.pop_front() {
                        self.dedup.remove(&old);
                    }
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

    let mut persisted: Persisted = std::fs::read(repo.state_path())
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default();
    if persisted.session_id.is_empty() {
        persisted.session_id = format!("s-{}", win::random_hex(6).map_err(|e| e.to_string())?);
    }
    if persisted.base.is_none() {
        persisted.base = repo::current_branch(&repo.root);
    }
    let tokens: BTreeMap<String, String> = std::fs::read(repo.tokens_path())
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default();

    // Il replay ricostruisce agenti e dedup; i cursori vengono da state.json.
    let mut replay: Vec<Envelope> = Vec::new();
    let log = EventLog::open(&repo.events_path(), |e| {
        if e.kind == "agent" || e.client_ref.is_some() {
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
        since_snapshot: 0,
        stopping: false,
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
    }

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
            (None, "hello") => hello(&shared, &req, conn, &mut who, &mut session_agent),
            (None, _) => Err(err("hello_required", "la prima richiesta deve essere hello")),
            (Some(w), "say") => say(&shared, w, &req),
            (Some(w), "inbox") => inbox(&shared, w, &req, &pipe),
            (Some(_), "agents") => Ok(agents(&shared)),
            (Some(_), "status") => Ok(status(&shared)),
            (Some(Who::User), "add") => add(&shared, &req),
            (Some(Who::User), "stop") => match stop(&shared, &req) {
                Ok(mut v) => {
                    v["ok"] = Value::Bool(true);
                    let _ = respond(&pipe, &v);
                    win::flush_pipe(&pipe);
                    std::process::exit(0);
                }
                Err(e) => Err(e),
            },
            (Some(Who::Agent(_)), "add" | "stop") => {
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

fn hello(
    shared: &Shared,
    req: &Value,
    conn: u64,
    who: &mut Option<Who>,
    session_agent: &mut Option<String>,
) -> Res {
    let mut st = State::lock(shared);
    let ident = match req["agent"].as_str() {
        None => Who::User,
        Some(agent) => {
            if !st.agents.contains_key(agent) {
                return Err(err("unknown_agent", format!("agente '{agent}' non registrato")));
            }
            let token = req["token"].as_str().unwrap_or("");
            if st.tokens.get(agent).map(String::as_str) != Some(token) {
                return Err(err("bad_token", format!("token non valido per '{agent}'")));
            }
            if req["session"] == Value::Bool(true) {
                if let Some(s) = st.sessions.get(agent) {
                    return Err(err(
                        "agent_already_connected",
                        format!(
                            "'{agent}' ha già una sessione attiva (bridge pid {}); per due sessioni contemporanee usa id distinti, per esempio {}-2",
                            s.pid,
                            model::alias_of(agent)
                        ),
                    ));
                }
                let pid = req["pid"].as_u64().unwrap_or(0);
                st.sessions.insert(agent.to_string(), Session { conn, pid });
                *session_agent = Some(agent.to_string());
                let a = agent.to_string();
                st.append(shared, "agent", SYSTEM, |e| {
                    e.room = Some(GENERAL.into());
                    e.body = json!({"action": "connected", "agent": a});
                })
                .map_err(io_err)?;
            }
            Who::Agent(agent.to_string())
        }
    };
    let out = json!({
        "session_id": st.persisted.session_id,
        "you": ident.name(),
        "last_seq": st.log.last_seq(),
        "protocol": PROTOCOL_VERSION,
    });
    *who = Some(ident);
    Ok(out)
}

fn valid_room(room: &str) -> bool {
    !room.is_empty()
        && room.len() <= 40
        && room.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Legge un evento dal log per seq (fuori dal lock).
fn read_event(view: &LogView, seq: u64) -> Option<Envelope> {
    let mut found = None;
    let _ = view.forward(seq, |e| {
        if e.seq == seq {
            found = Some(e);
        }
        false
    });
    found
}

fn say(shared: &Shared, who: &Who, req: &Value) -> Res {
    let text = req["text"].as_str().unwrap_or("").trim_end();
    if text.trim().is_empty() {
        return Err(err("empty_text", "messaggio vuoto"));
    }
    if text.len() > MAX_TEXT {
        return Err(err(
            "too_large",
            format!("messaggio di {} byte, il limite è {MAX_TEXT}: per contenuti grandi passa un path", text.len()),
        ));
    }
    let room = req["room"].as_str().unwrap_or(GENERAL).to_string();
    if !valid_room(&room) {
        return Err(err("bad_room", format!("stanza non valida: '{room}'")));
    }
    let client_ref = req["client_ref"].as_str().map(String::from);
    let from = who.name().to_string();

    // Il messaggio a cui si risponde si legge fuori dal lock: è immutabile.
    let parent = match req["reply_to"].as_str() {
        None => None,
        Some(id) => {
            let seq = model::parse_msg_id(id).ok_or_else(|| err("bad_reply_to", format!("id non valido: '{id}'")))?;
            let view = State::lock(shared).log.view();
            let p = read_event(&view, seq).ok_or_else(|| err("unknown_message", format!("messaggio {id} inesistente")))?;
            Some(p)
        }
    };

    let mut st = State::lock(shared);
    if let Some(r) = &client_ref {
        if let Some(seq) = st.dedup.get(&(from.clone(), r.clone())) {
            return Ok(json!({"id": model::msg_id(*seq), "seq": seq, "duplicate": true}));
        }
    }
    let mentions = model::parse_mentions(text);
    let to = model::resolve_mentions(&mentions, &st.agent_ids(), &from)
        .map_err(|e| err("bad_mention", e.to_string()))?;
    let hop = model::hop_for(&from, parent.as_ref().map(|p| p.hop));
    let suppressed = from != USER && hop > MAX_HOPS && to.iter().any(|t| t != USER);
    let (to_final, suppressed_to) = if suppressed {
        let (users, agents): (Vec<String>, Vec<String>) = to.into_iter().partition(|t| t == USER);
        (users, agents)
    } else {
        (to, vec![])
    };
    let text = text.to_string();
    let env = st
        .append(shared, "chat", &from, |e| {
            e.room = Some(room);
            e.to = to_final;
            e.reply_to = parent.as_ref().map(|p| p.id.clone());
            e.hop = hop;
            e.client_ref = client_ref;
            e.body = if suppressed_to.is_empty() {
                json!({"text": text})
            } else {
                json!({"text": text, "suppressed_to": suppressed_to})
            };
        })
        .map_err(io_err)?;
    if suppressed {
        let (id, f) = (env.id.clone(), env.from.clone());
        st.append(shared, "system", SYSTEM, |e| {
            e.room = env.room.clone();
            e.to = vec![USER.into()];
            e.body = json!({"text": format!(
                "catena di risposte troppo lunga (hop {hop} > {MAX_HOPS}): {id} di {f} è pubblicato ma non consegnato agli agenti"
            )});
        })
        .map_err(io_err)?;
    }
    Ok(json!({"id": env.id, "seq": env.seq, "to": env.to, "hop": env.hop, "suppressed": suppressed}))
}

/// Cosa vede un lettore: l'agente il proprio stream, l'utente tutto.
fn visible(who: &Who, subs: &[Subscription], e: &Envelope) -> bool {
    match who {
        Who::User => true,
        Who::Agent(a) => model::in_agent_stream(e, a, subs),
    }
}

fn with_to_me(e: &Envelope, me: &str) -> Value {
    let mut v = serde_json::to_value(e).unwrap_or(Value::Null);
    v["to_me"] = Value::Bool(e.to.iter().any(|t| t == me));
    v
}

fn inbox(shared: &Shared, who: &Who, req: &Value, pipe: &File) -> Res {
    let limit = req["limit"].as_u64().unwrap_or(50).clamp(1, 500) as usize;
    let me = who.name().to_string();

    // Storico: messaggi precedenti a before_seq, senza toccare il cursore.
    if let Some(before) = req["before_seq"].as_u64() {
        let room = req["room"].as_str().map(String::from);
        let view = State::lock(shared).log.view();
        let msgs = view
            .backward(before, limit, |e| {
                let is_msg = matches!(e.kind.as_str(), "chat" | "system");
                match &room {
                    // Una stanza precisa: solo i suoi messaggi.
                    Some(r) => is_msg && e.room.as_ref() == Some(r),
                    // Senza stanza: l'utente vede tutto, un agente i messaggi di tutte le stanze.
                    None => matches!(who, Who::User) || is_msg,
                }
            })
            .map_err(|e| err("io_error", e.to_string()))?;
        let more = msgs.len() == limit;
        let msgs: Vec<Value> = msgs.iter().map(|e| with_to_me(e, &me)).collect();
        return Ok(json!({"messages": msgs, "more": more}));
    }

    let peek = req["peek"] == Value::Bool(true);
    let wait = Duration::from_secs(req["wait_s"].as_u64().unwrap_or(0).min(MAX_WAIT_S));
    let deadline = Instant::now() + wait;

    let (subs, start_after) = {
        let st = State::lock(shared);
        match who {
            Who::User => (vec![], req["after_seq"].as_u64().unwrap_or(st.log.last_seq())),
            Who::Agent(a) => (
                st.agents.get(a).map(|x| x.subs.clone()).unwrap_or_default(),
                st.persisted.cursors.get(a).copied().unwrap_or(0),
            ),
        }
    };

    let mut scanned = start_after;
    let mut msgs: Vec<Envelope> = Vec::new();
    let mut bytes = 0usize;
    let mut more = false;
    loop {
        let view = State::lock(shared).log.view();
        let upto = view.last_seq();
        view.forward(scanned + 1, |e| {
            if visible(who, &subs, &e) {
                let size = serde_json::to_vec(&e).map(|v| v.len()).unwrap_or(0) + 16;
                if msgs.len() >= limit || (!msgs.is_empty() && bytes + size > MAX_RESPONSE) {
                    more = true;
                    return false;
                }
                bytes += size;
                msgs.push(e);
            }
            true
        })
        .map_err(|e| err("io_error", e.to_string()))?;
        if !more {
            scanned = upto;
        }
        if !msgs.is_empty() || Instant::now() >= deadline {
            break;
        }
        // Niente di nuovo: si dorme finché arriva un evento o scade l'attesa.
        let mut st = State::lock(shared);
        while st.log.last_seq() <= scanned && !st.stopping {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let slice = (deadline - now).min(KEEPALIVE);
            let (g, t) = shared.cv.wait_timeout(st, slice).unwrap_or_else(|p| p.into_inner());
            st = g;
            if t.timed_out() && st.log.last_seq() <= scanned && Instant::now() < deadline {
                drop(st);
                // Keepalive: se il client è sparito la scrittura fallisce e si chiude.
                let mut w = pipe;
                w.write_all(b"\n").map_err(|e| err("io_error", e.to_string()))?;
                st = State::lock(shared);
            }
        }
        if st.stopping || st.log.last_seq() <= scanned {
            break;
        }
    }

    let last_returned = msgs.last().map(|e| e.seq);
    if let (Who::Agent(a), false) = (who, peek) {
        let mut st = State::lock(shared);
        let new_cursor = if more { last_returned.unwrap_or(start_after) } else { scanned };
        let cur = st.persisted.cursors.entry(a.clone()).or_insert(0);
        if new_cursor > *cur {
            *cur = new_cursor;
        }
        for m in msgs.iter().filter(|m| m.to.iter().any(|t| t == a)) {
            let (id, a2) = (m.id.clone(), a.clone());
            st.append(shared, "receipt", &a2, |e| {
                e.room = m.room.clone();
                e.body = json!({"msg": id, "state": "presented"});
            })
            .map_err(io_err)?;
        }
    }
    let cursor = match who {
        Who::Agent(a) => State::lock(shared).persisted.cursors.get(a).copied(),
        Who::User => last_returned.or(Some(scanned)),
    };
    let out: Vec<Value> = msgs.iter().map(|e| with_to_me(e, &me)).collect();
    Ok(json!({"messages": out, "more": more, "cursor": cursor}))
}

fn agents(shared: &Shared) -> Value {
    let st = State::lock(shared);
    let list: Vec<Value> = st
        .agents
        .iter()
        .map(|(id, a)| {
            json!({
                "id": id,
                "provider": a.provider,
                "online": st.sessions.contains_key(id),
                "cursor": st.persisted.cursors.get(id),
                "rooms": a.subs.iter().map(|s| s.room.clone()).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({"agents": list, "last_seq": st.log.last_seq()})
}

fn status(shared: &Shared) -> Value {
    let st = State::lock(shared);
    json!({
        "pid": std::process::id(),
        "session_id": st.persisted.session_id,
        "root": shared.repo.root.display().to_string(),
        "base": st.persisted.base,
        "last_seq": st.log.last_seq(),
        "uptime_s": shared.started.elapsed().as_secs(),
        "agents": st.agents.len(),
        "online": st.sessions.keys().cloned().collect::<Vec<_>>(),
        "tasks_running": 0,
    })
}

fn add(shared: &Shared, req: &Value) -> Res {
    let id = req["agent"].as_str().unwrap_or("");
    model::validate_agent_id(id).map_err(|m| err("bad_agent_id", m))?;
    let provider = req["provider"].as_str().unwrap_or("");
    if provider.is_empty() || !provider.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        return Err(err("bad_provider", "provider mancante o non valido (claude, copilot, opencode, ...)"));
    }
    let mut st = State::lock(shared);
    if st.agents.contains_key(id) {
        return Err(err("agent_exists", format!("'{id}' è già registrato")));
    }
    let token = win::random_hex(16).map_err(|e| err("io_error", e.to_string()))?;
    let mut tokens = st.tokens.clone();
    tokens.insert(id.to_string(), token);
    let data = serde_json::to_vec_pretty(&tokens).map_err(|e| err("io_error", e.to_string()))?;
    write_atomic(&shared.repo.tokens_path(), &data).map_err(|e| err("io_error", e.to_string()))?;
    st.tokens = tokens;
    let (i, p) = (id.to_string(), provider.to_string());
    let env = st
        .append(shared, "agent", SYSTEM, |e| {
            e.room = Some(GENERAL.into());
            e.body = json!({"action": "added", "agent": i, "provider": p});
        })
        .map_err(io_err)?;
    st.save_snapshot(&shared.repo);
    Ok(json!({"agent": id, "provider": provider, "seq": env.seq}))
}

fn stop(shared: &Shared, req: &Value) -> Res {
    // Fase 1: non esistono ancora task, quindi stop, --drain e --force si comportano allo stesso modo.
    let _ = (req["drain"].as_bool(), req["force"].as_bool());
    let mut st = State::lock(shared);
    st.stopping = true;
    st.append(shared, "system", SYSTEM, |e| {
        e.room = Some(GENERAL.into());
        e.body = json!({"text": "broker arrestato"});
    })
    .map_err(io_err)?;
    let _ = st.log.sync();
    st.save_snapshot(&shared.repo);
    shared.cv.notify_all();
    Ok(json!({"stopped": true}))
}
