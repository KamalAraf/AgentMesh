//! Operazioni di gestione: identificazione, agenti, stato, registrazione e arresto.

use super::{ApiError, KEEPALIVE, Res, Session, Shared, State, Who, err, io_err, tasks, workers, write_atomic};
use crate::task::Task;
use std::fs::File;
use std::io::Write;
use std::time::{Duration, Instant};

/// Attesa massima di `stop --drain` se non indicata.
const DEFAULT_DRAIN_S: u64 = 600;
/// Quanto resta riservato un id automatico prima che il bridge apra la sessione.
const RESERVATION: Duration = Duration::from_secs(30);
use crate::model::{self, GENERAL, PROTOCOL_VERSION, SYSTEM, USER};
use crate::win;
use serde_json::{Value, json};

pub(super) fn hello(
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
                st.reserved.remove(agent);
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

pub(super) fn agents(shared: &Shared) -> Value {
    let st = State::lock(shared);
    let list: Vec<Value> = st
        .agents
        .iter()
        .map(|(id, a)| {
            json!({
                "id": id,
                "provider": a.provider,
                "role": a.role,
                "online": st.sessions.contains_key(id),
                "cursor": st.persisted.cursors.get(id),
                "rooms": a.subs.iter().map(|s| s.room.clone()).collect::<Vec<_>>(),
                "worker": workers::describe(shared, id, st.spawned.contains(id)),
            })
        })
        .collect();
    json!({"agents": list, "last_seq": st.log.last_seq()})
}

pub(super) fn status(shared: &Shared) -> Value {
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
        "tasks_running": tasks::running(&st).iter().map(|t| json!({"id": t.id, "assignee": t.assignee})).collect::<Vec<_>>(),
        "tasks": st.tasks.len(),
    })
}

pub(super) fn add(shared: &Shared, req: &Value) -> Res {
    let id = req["agent"].as_str().unwrap_or("");
    model::validate_agent_id(id).map_err(|m| err("bad_agent_id", m))?;
    let provider = valid_provider(req)?;
    let mut st = State::lock(shared);
    if st.agents.contains_key(id) {
        return Err(err("agent_exists", format!("'{id}' è già registrato")));
    }
    let (_, seq) = register(&mut st, shared, id, provider)?;
    Ok(json!({"agent": id, "provider": provider, "seq": seq}))
}

fn valid_provider(req: &Value) -> Result<&str, ApiError> {
    let provider = req["provider"].as_str().unwrap_or("");
    if provider.is_empty() || !provider.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        return Err(err("bad_provider", "provider mancante o non valido (claude, copilot, opencode, ...)"));
    }
    Ok(provider)
}

/// Registra l'agente e ne salva il token; restituisce token e seq dell'evento.
fn register(st: &mut State, shared: &Shared, id: &str, provider: &str) -> Result<(String, u64), ApiError> {
    // `@nome` deve restare non ambiguo: un id o un alias uguale a un ruolo ne ruberebbe le menzioni.
    for name in [id, model::alias_of(id)] {
        if super::roles::exists(shared, name) {
            return Err(err(
                "role_conflict",
                format!(
                    "'{name}' è il nome di un ruolo: rinomina il ruolo (agentmesh role rm {name}) o scegli un altro id"
                ),
            ));
        }
    }
    let token = win::random_hex(16).map_err(|e| err("io_error", e.to_string()))?;
    let mut tokens = st.tokens.clone();
    tokens.insert(id.to_string(), token.clone());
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
    Ok((token, env.seq))
}

/// Id automatico per un bridge senza id: il primo `<provider>-N` registrato e non connesso,
/// altrimenti uno nuovo. Resta riservato finché il bridge non apre la sessione.
pub(super) fn agent_auto(shared: &Shared, req: &Value) -> Res {
    let provider = valid_provider(req)?;
    let mut st = State::lock(shared);
    let (id, token, created) = auto_id(&mut st, shared, provider)?;
    // L'id va a una sessione interattiva: non è più un aiutante con worker.
    st.spawned.remove(&id);
    Ok(json!({"agent": id, "token": token, "created": created}))
}

/// Il primo `<provider>-N` registrato, non connesso, senza worker vivo né riservato; altrimenti
/// uno nuovo. Lo riserva (finché la sessione non si apre) e restituisce id, token e se è nuovo.
pub(super) fn auto_id(st: &mut State, shared: &Shared, provider: &str) -> Result<(String, String, bool), ApiError> {
    st.reserved.retain(|_, at| at.elapsed() < RESERVATION);
    let prefix = format!("{provider}-");
    let mut numbers: Vec<u64> =
        st.agents.keys().filter_map(|id| id.strip_prefix(&prefix)?.parse().ok()).filter(|n| *n > 0).collect();
    numbers.sort_unstable();
    let free = numbers.iter().map(|n| format!("{prefix}{n}")).find(|id| {
        !st.sessions.contains_key(id) && !st.reserved.contains_key(id) && !st.workers.values().any(|w| w.agent == *id)
    });
    let (id, token, created) = match free {
        Some(id) => {
            let token =
                st.tokens.get(&id).cloned().ok_or_else(|| err("io_error", format!("token di '{id}' mancante")))?;
            (id, token, false)
        }
        None => {
            let id = format!("{prefix}{}", numbers.last().copied().unwrap_or(0) + 1);
            model::validate_agent_id(&id).map_err(|m| err("bad_agent_id", m))?;
            let (token, _) = register(st, shared, &id, provider)?;
            (id, token, true)
        }
    };
    st.reserved.insert(id.clone(), Instant::now());
    Ok((id, token, created))
}

pub(super) fn provider_of(st: &State, agent: &str) -> Option<String> {
    st.agents.get(agent).map(|a| a.provider.clone())
}

/// Arresto. Con task running: senza opzioni rifiuta, `force` li blocca (worktree e lease
/// intatti), `drain` aspetta che escano da running; se scade il timeout o il client sparisce
/// (Ctrl+C) il drain si annulla e il broker resta operativo.
pub(super) fn stop(shared: &Shared, req: &Value, pipe: &File) -> Res {
    let (drain, force) = (req["drain"] == Value::Bool(true), req["force"] == Value::Bool(true));
    if drain && force {
        return Err(err("bad_request", "usa --drain oppure --force, non entrambi"));
    }
    {
        let mut st = State::lock(shared);
        let running = tasks::running(&st);
        if !running.is_empty() {
            if force {
                tasks::block_all_running(&mut st, shared, "stop forzato")?;
            } else if drain {
                st.draining = true;
                tasks::announce_drain(&mut st, shared)?;
            } else {
                return Err(err(
                    "tasks_running",
                    format!(
                        "task in corso: {}. Usa stop --drain (attende che finiscano) o stop --force (li blocca)",
                        describe(&running)
                    ),
                ));
            }
        }
    }
    if drain {
        let timeout = Duration::from_secs(req["timeout_s"].as_u64().unwrap_or(DEFAULT_DRAIN_S));
        wait_drained(shared, pipe, Instant::now() + timeout)?;
    }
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

fn describe(tasks: &[Task]) -> String {
    tasks.iter().map(|t| format!("{} ({})", t.id, t.assignee.as_deref().unwrap_or("?"))).collect::<Vec<_>>().join(", ")
}

/// Attende che nessun task sia running. Ogni evento sveglia la Condvar; il keepalive scopre
/// un client sparito. In caso di timeout o abbandono il drain si annulla.
fn wait_drained(shared: &Shared, pipe: &File, deadline: Instant) -> Result<(), ApiError> {
    let mut st = State::lock(shared);
    loop {
        let running = tasks::running(&st);
        if running.is_empty() {
            return Ok(());
        }
        let now = Instant::now();
        let abandoned = if now >= deadline {
            Some(format!("drain scaduto, task ancora running: {}", describe(&running)))
        } else {
            let (g, t) = shared.cv.wait_timeout(st, (deadline - now).min(KEEPALIVE)).unwrap_or_else(|p| p.into_inner());
            st = g;
            if t.timed_out() {
                drop(st);
                let mut w = pipe;
                let gone = w
                    .write_all(
                        b"
",
                    )
                    .is_err();
                st = State::lock(shared);
                gone.then(|| "drain annullato dall'utente".to_string())
            } else {
                None
            }
        };
        if let Some(why) = abandoned {
            st.draining = false;
            let text = format!("{why}: il broker resta attivo e accetta di nuovo claim");
            st.append(shared, "system", SYSTEM, |e| {
                e.room = Some(GENERAL.into());
                e.to = vec![USER.into()];
                e.body = json!({"text": text});
            })
            .map_err(io_err)?;
            return Err(err("drain_cancelled", why));
        }
    }
}
