//! Management operations: identification, agents, status, registration and shutdown.

use super::{
    ApiError, KEEPALIVE, Out, Res, Session, Shared, State, Who, err, io_err, nodes, tasks, workers, write_atomic,
};
use crate::task::{LEASED, Task};
use std::time::{Duration, Instant};

/// Maximum wait of `stop --drain` if not given.
const DEFAULT_DRAIN_S: u64 = 600;
/// How long an automatic id stays reserved before the bridge opens the session.
const RESERVATION: Duration = Duration::from_secs(30);
use crate::model::{self, GENERAL, PROTOCOL_VERSION, SYSTEM, USER};
use crate::sys;
use serde_json::{Value, json};

pub(super) fn hello(
    shared: &Shared,
    req: &Value,
    conn: u64,
    node: Option<&str>,
    who: &mut Option<Who>,
    session_agent: &mut Option<String>,
) -> Res {
    let mut st = State::lock(shared);
    // A node acts only as the helpers it runs, never as the user.
    if let Some(n) = node
        && !req["agent"].as_str().is_some_and(|a| nodes::runs_agent(&st, n, a))
    {
        return Err(err("forbidden", format!("node '{n}' may only connect as the helpers it runs")));
    }
    let ident = match req["agent"].as_str() {
        None => Who::User,
        Some(agent) => {
            if !st.agents.contains_key(agent) {
                return Err(err("unknown_agent", format!("agent '{agent}' not registered")));
            }
            let token = req["token"].as_str().unwrap_or("");
            if st.tokens.get(agent).map(String::as_str) != Some(token) {
                return Err(err("bad_token", format!("invalid token for '{agent}'")));
            }
            if req["session"] == Value::Bool(true) {
                if let Some(s) = st.sessions.get(agent) {
                    return Err(err(
                        "agent_already_connected",
                        format!(
                            "'{agent}' already has an active session (bridge pid {}); for two simultaneous sessions use distinct ids, for example {}-2",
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
    let cfg = crate::worker::agent_configs(&shared.repo);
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
                "worker": workers::describe(&cfg, id, st.spawned.contains(id)),
                "running": st.workers.iter().find(|(_, w)| w.agent == *id).map(|(task, _)| task),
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
        return Err(err("agent_exists", format!("'{id}' is already registered")));
    }
    let (_, seq) = register(&mut st, shared, id, provider)?;
    Ok(json!({"agent": id, "provider": provider, "seq": seq}))
}

fn valid_provider(req: &Value) -> Result<&str, ApiError> {
    let provider = req["provider"].as_str().unwrap_or("");
    if provider.is_empty() || !provider.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        return Err(err("bad_provider", "provider missing or invalid (claude, copilot, opencode, ...)"));
    }
    Ok(provider)
}

/// Register the agent and save its token; returns the token and the event seq.
fn register(st: &mut State, shared: &Shared, id: &str, provider: &str) -> Result<(String, u64), ApiError> {
    // `@name` must stay unambiguous: an id or alias equal to a role would steal its mentions.
    for name in [id, model::alias_of(id)] {
        if super::roles::exists(shared, name) {
            return Err(err(
                "role_conflict",
                format!(
                    "'{name}' is the name of a role: rename the role (agentmesh role rm {name}) or choose another id"
                ),
            ));
        }
    }
    let token = sys::random_hex(16).map_err(|e| err("io_error", e.to_string()))?;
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

/// Automatic id for a bridge without an id: the first registered `<provider>-N` that is not
/// connected, otherwise a new one. It stays reserved until the bridge opens the session.
pub(super) fn agent_auto(shared: &Shared, req: &Value) -> Res {
    let provider = valid_provider(req)?;
    let mut st = State::lock(shared);
    let (id, token, created) = auto_id(&mut st, shared, provider, false)?;
    // The id goes to an interactive session: it is no longer a helper with a worker.
    if st.spawned.contains(&id) {
        let a = id.clone();
        st.append(shared, "agent", SYSTEM, |e| {
            e.room = Some(GENERAL.into());
            e.body = json!({"action": "interactive", "agent": a});
        })
        .map_err(io_err)?;
    }
    Ok(json!({"agent": id, "token": token, "created": created}))
}

/// The first registered `<provider>-N` that is not connected, has no live worker and is not
/// reserved; otherwise a new one. It reserves it (until the session opens) and returns id, token and whether it is new.
/// A `helper` reuses only a former helper's id that holds no leased task.
pub(super) fn auto_id(
    st: &mut State,
    shared: &Shared,
    provider: &str,
    helper: bool,
) -> Result<(String, String, bool), ApiError> {
    st.reserved.retain(|_, at| at.elapsed() < RESERVATION);
    let prefix = format!("{provider}-");
    let mut numbers: Vec<u64> =
        st.agents.keys().filter_map(|id| id.strip_prefix(&prefix)?.parse().ok()).filter(|n| *n > 0).collect();
    numbers.sort_unstable();
    let leased =
        |id: &str| st.tasks.values().any(|t| t.assignee.as_deref() == Some(id) && LEASED.contains(&t.state.as_str()));
    let free = numbers.iter().map(|n| format!("{prefix}{n}")).find(|id| {
        !st.sessions.contains_key(id)
            && !st.reserved.contains_key(id)
            && !st.workers.values().any(|w| w.agent == *id)
            && (!helper || (st.spawned.contains(id) && !leased(id)))
    });
    let (id, token, created) = match free {
        Some(id) => {
            let token =
                st.tokens.get(&id).cloned().ok_or_else(|| err("io_error", format!("token of '{id}' missing")))?;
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

/// Shutdown. With running tasks: without options it refuses, `force` blocks them (worktree and
/// lease untouched), `drain` waits for them to leave running; if the timeout expires or the client
/// disappears (Ctrl+C) the drain is cancelled and the broker stays operational.
pub(super) fn stop(shared: &Shared, req: &Value, pipe: &dyn Out) -> Res {
    let (drain, force) = (req["drain"] == Value::Bool(true), req["force"] == Value::Bool(true));
    if drain && force {
        return Err(err("bad_request", "use --drain or --force, not both"));
    }
    {
        let mut st = State::lock(shared);
        let running = tasks::running(&st);
        if !running.is_empty() {
            if force {
                tasks::block_all_running(&mut st, shared, "forced stop")?;
            } else if drain {
                st.draining = true;
                tasks::announce_drain(&mut st, shared)?;
            } else {
                return Err(err(
                    "tasks_running",
                    format!(
                        "tasks in progress: {}. Use stop --drain (waits for them to finish) or stop --force (blocks them)",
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
        e.body = json!({"text": "broker stopped"});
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

/// Wait until no task is running. Every event wakes the Condvar; the keepalive detects
/// a client that is gone. On timeout or abandonment the drain is cancelled.
fn wait_drained(shared: &Shared, pipe: &dyn Out, deadline: Instant) -> Result<(), ApiError> {
    let mut st = State::lock(shared);
    loop {
        let running = tasks::running(&st);
        if running.is_empty() {
            return Ok(());
        }
        let now = Instant::now();
        let abandoned = if now >= deadline {
            Some(format!("drain timed out, tasks still running: {}", describe(&running)))
        } else {
            let (g, t) = shared.cv.wait_timeout(st, (deadline - now).min(KEEPALIVE)).unwrap_or_else(|p| p.into_inner());
            st = g;
            if t.timed_out() {
                drop(st);
                let gone = pipe.send(b"\n").is_err();
                st = State::lock(shared);
                gone.then(|| "drain cancelled by the user".to_string())
            } else {
                None
            }
        };
        if let Some(why) = abandoned {
            st.draining = false;
            let text = format!("{why}: the broker stays active and accepts claims again");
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
