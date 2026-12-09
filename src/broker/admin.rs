//! Operazioni di gestione: identificazione, agenti, stato, registrazione e arresto.

use super::{Res, Session, Shared, State, Who, err, io_err, write_atomic};
use crate::model::{self, GENERAL, PROTOCOL_VERSION, SYSTEM};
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
                "online": st.sessions.contains_key(id),
                "cursor": st.persisted.cursors.get(id),
                "rooms": a.subs.iter().map(|s| s.room.clone()).collect::<Vec<_>>(),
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
        "tasks_running": 0,
    })
}

pub(super) fn add(shared: &Shared, req: &Value) -> Res {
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

pub(super) fn stop(shared: &Shared, req: &Value) -> Res {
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
