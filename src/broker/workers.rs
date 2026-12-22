//! Managed workers: start when a task moves to running, supervision (stdin, stdout, timeout)
//! and outcome; termination of the whole process tree. A helper placed on a node runs there.

use super::{ApiError, Res, Shared, State, Who, admin, err, messages, nodes, roles, tasks};
use crate::model::MAX_TEXT;
use crate::sys::Job;
use crate::task::{self, LEASED, OPEN, RUNNING, Task};
use crate::worker::{self, AgentConfig, tail_chars};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard};
use std::time::Duration;

/// Worker logs kept in .agentmesh/logs.
const MAX_LOGS: usize = 100;

pub(super) struct Worker {
    /// None: the worker runs on `node`.
    job: Option<Arc<Job>>,
    /// Log seq at its start: tells the current run from a late outcome of an earlier one.
    pub(super) run: u64,
    pub(super) agent: String,
    pub(super) node: Option<String>,
}

/// Worker config of the agent: its entry in agentmesh.toml or, for a helper created
/// with `task spawn`, the one of its CLI. None for an MCP agent.
fn config_for(shared: &Shared, agent: &str) -> Result<Option<AgentConfig>, String> {
    let helper = State::lock(shared).spawned.contains(agent);
    match worker::agent_config(&shared.repo, agent) {
        Ok(Some(c)) => return Ok(Some(c)),
        Ok(None) => {}
        // Only helpers need the config: an invalid file must not stop interactive agents.
        Err(m) if !helper => {
            warn_config_once(shared, &m);
            return Ok(None);
        }
        Err(m) => return Err(m),
    }
    if !helper {
        return Ok(None);
    }
    let provider = admin::provider_of(&State::lock(shared), agent).unwrap_or_default();
    worker::provider_config(&shared.repo, &provider).map(Some)
}

/// One notice per broker run that agents run without their headless worker until the file is fixed.
fn warn_config_once(shared: &Shared, problem: &str) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if WARNED.swap(true, Ordering::SeqCst) {
        return;
    }
    let text = format!("{problem}. Until it is fixed, agents run without their headless worker (as MCP agents)");
    let _ = State::lock(shared).append(shared, "system", crate::model::SYSTEM, |e| {
        e.room = Some(crate::model::GENERAL.into());
        e.to = vec![crate::model::USER.to_string()];
        e.body = json!({"text": text});
    });
}

/// Start the agent's worker, if it has one. Returns a note for the requester;
/// a failed start blocks the task with the reason.
pub(super) fn start(shared: &Arc<Shared>, t: &Task, agent: &str) -> Option<String> {
    let launched = match config_for(shared, agent) {
        Ok(None) => return None,
        Ok(Some(cfg)) => launch(shared, t, agent, &cfg),
        Err(m) => Err(m),
    };
    match launched {
        Ok(note) => Some(note),
        Err(m) => {
            let reason = format!("worker not started: {m}");
            tasks::block_by_system(shared, &t.id, agent, &reason);
            Some(reason)
        }
    }
}

fn launch(shared: &Arc<Shared>, t: &Task, agent: &str, cfg: &AgentConfig) -> Result<String, String> {
    let node = State::lock(shared).placement.get(agent).cloned();
    let wt = match &node {
        Some(n) => nodes::worktree_of(shared, n, &t.id)?,
        None => task::worktree_path(&shared.repo, &t.id),
    };
    // Unread messages go into the prompt; they are acked once the prompt was written (supervise).
    let peek = messages::inbox(shared, &Who::Agent(agent.into()), &json!({"limit": 50, "peek": true}), None)
        .ok()
        .filter(|v| v["messages"].as_array().is_some_and(|m| !m.is_empty()));
    let ack = peek.as_ref().and_then(|v| v["cursor"].as_u64());
    let unread = peek.map(|v| crate::mcp::format_messages(&v, agent)).unwrap_or_default();
    let role = State::lock(shared).agents.get(agent).and_then(|a| a.role.clone());
    let role_file = role.as_ref().map(|r| shared.repo.dir.join("roles").join(format!("{r}.md")));
    let role = role.as_deref().zip(role_file.as_deref());
    let prompt = worker::prompt(t, agent, role, &wt, &unread, &worker::deny_paths(&shared.repo));
    if let Some(n) = node {
        nodes::run_on(shared, &n, t, agent, cfg, prompt, ack)?;
        return Ok(format!("worker of {agent} queued on node {n} (timeout {}s)", cfg.timeout_s()));
    }
    let logs = shared.repo.dir.join("logs");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    prune_logs(&logs, MAX_LOGS);
    let run = State::lock(shared).log.last_seq();
    let log_path = logs.join(format!("{}-{run}.log", t.id));
    let log = std::fs::File::create(&log_path).map_err(|e| format!("{}: {e}", log_path.display()))?;
    let argv = worker::expand(&cfg.worker, &wt, &t.id, agent);
    let (child, job) = worker::spawn(&argv, &wt, log, agent)?;
    let (pid, job) = (child.id(), Arc::new(job));
    let w = Worker { job: Some(Arc::clone(&job)), run, agent: agent.to_string(), node: None };
    State::lock(shared).workers.insert(t.id.clone(), w);
    let sh = Arc::clone(shared);
    let (id, a, timeout) = ((t.id.clone(), run), agent.to_string(), Duration::from_secs(cfg.timeout_s()));
    std::thread::spawn(move || supervise(sh, id, a, child, job, (prompt, ack), timeout, log_path));
    Ok(format!("worker of {agent} started (pid {pid}, timeout {}s)", cfg.timeout_s()))
}

/// The worker of a helper placed on `node`: it runs there, the hub only keeps the record.
pub(super) fn remote(agent: &str, node: &str, run: u64) -> Worker {
    Worker { job: None, run, agent: agent.to_string(), node: Some(node.to_string()) }
}

/// Rotation: only the `keep` most recent logs are kept (the folder holds only worker logs).
fn prune_logs(dir: &std::path::Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut logs: Vec<_> = rd
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .filter(|(_, p)| p.extension().is_some_and(|x| x == "log"))
        .collect();
    if logs.len() < keep {
        return;
    }
    logs.sort();
    // Make room for the log about to be created as well.
    for (_, p) in &logs[..=logs.len() - keep] {
        let _ = std::fs::remove_file(p);
    }
}

#[allow(clippy::too_many_arguments)]
fn supervise(
    shared: Arc<Shared>,
    (id, run): (String, u64),
    agent: String,
    child: Child,
    job: Arc<Job>,
    (prompt, ack): (String, Option<u64>),
    timeout: Duration,
    log: PathBuf,
) {
    // The messages in the prompt are acked once written, so the running worker does not read them again.
    let (sh, who) = (Arc::clone(&shared), Who::Agent(agent.clone()));
    let result = worker::run(child, &job, prompt, timeout, move || {
        if let Some(up_to) = ack {
            let _ = messages::ack(&sh, &who, &json!({"up_to": up_to}));
        }
    });
    let log_text = || worker::read_log_tail(&log).unwrap_or_default();
    conclude(&shared, &id, &agent, run, result, log_text, &format!("log: {}", log.display()), timeout.as_secs());
}

/// Outcome of a finished worker run (local or on a node): review, blocked with the reason, or
/// failover when it ran out of limits or credits (the output or the log tail says so).
#[allow(clippy::too_many_arguments)]
pub(super) fn conclude(
    shared: &Arc<Shared>,
    id: &str,
    agent: &str,
    run_id: u64,
    run: worker::RunResult,
    log_text: impl FnOnce() -> String,
    log: &str,
    timeout_s: u64,
) {
    let worker::RunResult { finished, code, output, prompt_error } = run;
    let limited = prompt_error.is_none()
        && (!finished || code != Some(0))
        && (worker::looks_like_limit(&tail_chars(&output, 8192)) || worker::looks_like_limit(&log_text()));
    let outcome = if let Some(reason) = prompt_error {
        Err(format!("failed to write worker prompt: {reason}; {log}"))
    } else if limited {
        Err(format!("usage limit or credits exhausted; {log}"))
    } else if !finished {
        Err(format!("worker stopped after the {timeout_s}s timeout; {log}"))
    } else if code != Some(0) {
        let code = code.map_or("unknown".to_string(), |c| c.to_string());
        Err(format!("worker exited with code {code}; {log}"))
    } else {
        Ok(())
    };
    if finish(shared, id, agent, run_id, output.trim(), outcome) && limited {
        failover(shared, id, agent);
    }
}

/// Publish the output in the task thread and move the task to review (with the same checks as
/// `task done`) or to blocked with the reason. Only the task's current worker run (`run`) acts:
/// false for a late outcome of a run that was stopped or replaced.
pub(super) fn finish(
    shared: &Arc<Shared>,
    id: &str,
    agent: &str,
    run: u64,
    output: &str,
    outcome: Result<(), String>,
) -> bool {
    let still_running = {
        let mut st = State::lock(shared);
        let current = st.workers.get(id).is_some_and(|w| w.run == run);
        if current {
            st.workers.remove(id);
        }
        if !output.is_empty() {
            let text = tail_chars(output, MAX_TEXT - 64);
            let _ = st.append(shared, "chat", agent, |e| {
                e.room = Some(id.to_string());
                e.body = json!({"text": text});
            });
        }
        let n = task::parse_task_id(id).unwrap_or(0);
        current && st.tasks.get(&n).is_some_and(|t| t.state == RUNNING && t.assignee.as_deref() == Some(agent))
    };
    // If the task was blocked, released, cancelled or retried in the meantime, the outcome leaves it alone.
    if !still_running {
        return false;
    }
    let result = outcome.and_then(|()| {
        tasks::handle(shared, &Who::Agent(agent.into()), &json!({"action": "done", "task": id}))
            .map(|_| ())
            .map_err(|e| e.message)
    });
    if let Err(reason) = result {
        tasks::block_by_system(shared, id, agent, &reason);
    }
    true
}

/// `task spawn`: hand the task to a new headless agent (helper or replacement) of the chosen
/// CLI, with a new id; it joins the chat with that id and restarts from the task worktree.
/// An agent can do it for an open task or its own; the user for any active task.
pub(super) fn spawn(shared: &Arc<Shared>, who: &Who, req: &Value) -> Res {
    let t = {
        let st = State::lock(shared);
        tasks::get(&st, req)?
    };
    if t.state != OPEN {
        tasks_require_leased(&t)?;
        let holder = t.assignee.clone().unwrap_or_default();
        match who {
            Who::Agent(a) if *a != holder => {
                return Err(err(
                    "forbidden",
                    format!("{} belongs to {holder}: you can only hand over open tasks or your own", t.id),
                ));
            }
            Who::User if req["confirm"] != Value::Bool(true) && State::lock(shared).sessions.contains_key(&holder) => {
                return Err(err(
                    "needs_confirmation",
                    format!("{holder} is still connected: confirm it has stopped? Repeat with --yes"),
                ));
            }
            _ => {}
        }
    }
    let provider = match req["provider"].as_str().filter(|p| !p.is_empty()) {
        Some(p) => p.to_string(),
        // By default an agent calls another instance of its own CLI.
        None => match who {
            Who::Agent(a) => admin::provider_of(&State::lock(shared), a).unwrap_or_default(),
            Who::User => worker::failover_order(&shared.repo).into_iter().next().unwrap_or_default(),
        },
    };
    let note = req["note"].as_str().unwrap_or("").trim().to_string();
    let from = match who {
        Who::Agent(a) => a.clone(),
        Who::User => "the user".into(),
    };
    hand_to_helper(shared, &t, &provider, &format!("requested by {from}"), &note)
}

fn tasks_require_leased(t: &Task) -> Result<(), ApiError> {
    if LEASED.contains(&t.state.as_str()) {
        Ok(())
    } else {
        Err(err(
            "bad_state",
            format!("{} is {}: only open, claimed, running or blocked tasks can be handed over", t.id, t.state),
        ))
    }
}

/// Create a helper of the `provider` CLI and hand it the task. `cli@node` runs it on that node,
/// `cli@auto` on the least busy machine that has the CLI (this one included).
fn hand_to_helper(shared: &Arc<Shared>, t: &Task, to: &str, why: &str, note: &str) -> Res {
    let (provider, node) = match to.split_once('@') {
        Some((p, "auto")) => (p, nodes::choose(shared, p)?),
        Some((p, n)) => (p, Some(n.to_string())),
        None => (to, None),
    };
    match &node {
        Some(n) => {
            nodes::online(shared, n).map_err(|m| err("node_offline", m))?;
            worker::provider_config(&shared.repo, provider).map_err(|m| err("no_worker", m))?;
            if !nodes::has_cli(shared, n, provider) {
                return Err(err("no_worker", format!("node '{n}' does not have '{provider}' installed")));
            }
        }
        None => drop(worker::available(&shared.repo, provider).map_err(|m| err("no_worker", m))?),
    }
    let helper = {
        let mut st = State::lock(shared);
        if st.draining {
            return Err(err("draining", "shutdown in progress (stop --drain): no new agents"));
        }
        let (id, _, _) = admin::auto_id(&mut st, shared, provider, true)?;
        // A reused helper id spawned locally loses its old node placement (see note_event).
        let body = json!({"action": "helper", "agent": id, "node": node});
        st.append(shared, "agent", crate::model::SYSTEM, |e| {
            e.room = Some(crate::model::GENERAL.into());
            e.body = body;
        })
        .map_err(super::io_err)?;
        // The helper is created with the task's role: the claim requires it and the prompt cites its rules.
        if let Some(r) = t.role.as_deref().filter(|r| roles::exists(shared, r)) {
            roles::record(&mut st, shared, crate::model::SYSTEM, &id, Some(r))?;
        }
        id
    };
    let mut text = match &t.assignee {
        Some(prev) => format!("{} moves from {prev} to {helper} ({why}).", t.id),
        None => format!("{} handed to the new agent {helper} ({why}).", t.id),
    };
    if !note.is_empty() {
        text += &format!(" Note: {note}");
    }
    if t.assignee.is_some() {
        text += " The work already done is in the task worktree and branch: restart from there.";
    }
    let mut v = tasks::hand_over(shared, t, &helper, text)?;
    v["agent"] = json!(helper);
    Ok(v)
}

/// After a worker stopped by limits or credits: the task moves to the next `failover` CLI
/// that has not already run out of them on this task and is installed.
fn failover(shared: &Arc<Shared>, id: &str, agent: &str) {
    let (t, tried) = {
        let mut st = State::lock(shared);
        let Ok(t) = tasks::get(&st, &json!({"task": id})) else { return };
        let provider = admin::provider_of(&st, agent).unwrap_or_default();
        let tried = st.exhausted.entry(id.to_string()).or_default();
        if !tried.contains(&provider) {
            tried.push(provider);
        }
        (t, tried.clone())
    };
    // Only if the task is still stopped for this reason and belongs to this agent.
    if t.state != task::BLOCKED || t.assignee.as_deref() != Some(agent) {
        return;
    }
    let next = worker::failover_order(&shared.repo)
        .into_iter()
        .filter(|p| !tried.contains(p))
        .find(|p| worker::available(&shared.repo, p).is_ok());
    let outcome = match &next {
        Some(p) => hand_to_helper(shared, &t, p, &format!("{agent} ran out of limits or credits"), "")
            .map(|v| {
                format!("{id}: {agent} ran out of limits or credits, {} continues", v["agent"].as_str().unwrap_or("?"))
            })
            .unwrap_or_else(|e| format!("{id}: handover to {p} failed: {}", e.message)),
        None => format!(
            "{id}: {agent} ran out of limits or credits and no other failover CLI is available; \
the task stays blocked (task spawn {id} --to <cli> when one is available again)"
        ),
    };
    let mut st = State::lock(shared);
    let _ = st.append(shared, "chat", crate::model::SYSTEM, |e| {
        e.room = Some(id.to_string());
        e.to = vec![crate::model::USER.to_string()];
        e.body = json!({"text": outcome});
    });
}

/// Assign open tasks to free `auto_start` agents, in a thread so as not to slow down whoever
/// caused the change. One pass at a time: requests during a pass cause one more pass after it.
pub(super) fn auto_claim(shared: &Arc<Shared>) {
    shared.auto_claim_again.store(true, Ordering::SeqCst);
    if shared.auto_claim_busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let shared = Arc::clone(shared);
    std::thread::spawn(move || {
        loop {
            while shared.auto_claim_again.swap(false, Ordering::SeqCst) {
                claim_pass(&shared);
            }
            shared.auto_claim_busy.store(false, Ordering::SeqCst);
            // A request between the last check and the store above would otherwise wait for the next event.
            if !shared.auto_claim_again.load(Ordering::SeqCst) || shared.auto_claim_busy.swap(true, Ordering::SeqCst) {
                break;
            }
        }
    });
}

/// The claim does the same checks as a manual claim; config and dirty files are read once per pass.
fn claim_pass(shared: &Arc<Shared>) {
    let (agents, open): (Vec<String>, Vec<String>) = {
        let st = State::lock(shared);
        let open = st.tasks.values().filter(|t| t.state == task::OPEN).map(|t| t.id.clone()).collect();
        (st.agents.keys().cloned().collect(), open)
    };
    if open.is_empty() {
        return;
    }
    let Ok(cfg) = worker::agent_configs(&shared.repo) else { return };
    let auto: Vec<String> = agents.into_iter().filter(|a| cfg.get(a).is_some_and(|c| c.auto_start)).collect();
    if auto.is_empty() {
        return;
    }
    let Ok(dirty) = task::dirty_files(&shared.repo.root) else { return };
    let mut taken = Vec::new();
    for agent in auto {
        for id in open.iter().filter(|id| !taken.contains(*id)) {
            let req = json!({"action": "claim", "task": id});
            match tasks::claim_dirty(shared, &Who::Agent(agent.clone()), &req, dirty.clone()) {
                Ok(_) => {
                    taken.push(id.clone());
                    break;
                }
                // Agent busy or broker shutting down: no point trying other tasks.
                Err(e) if matches!(e.code, "agent_busy" | "draining") => break,
                Err(_) => {}
            }
        }
    }
}

/// At startup: a task left running by a worker of the previous broker has no supervisor anymore.
/// It is blocked; a worker still alive on a node gets a kill order when the node polls.
// shortcut: on Unix a local worker of a crashed broker survives (no Job Object); its pid is not persisted.
pub(super) fn reconcile(shared: &Arc<Shared>) {
    let stranded: Vec<(String, String, Option<String>)> = {
        let st = State::lock(shared);
        st.tasks
            .values()
            .filter(|t| t.state == RUNNING)
            .filter_map(|t| Some((t.id.clone(), t.assignee.clone()?)))
            .filter(|(_, a)| st.spawned.contains(a) || matches!(worker::agent_config(&shared.repo, a), Ok(Some(_))))
            .map(|(id, a)| {
                let node = st.placement.get(&a).cloned();
                (id, a, node)
            })
            .collect()
    };
    for (id, agent, node) in stranded {
        if let Some(n) = node {
            nodes::queue(shared, &n, json!({"kind": "kill", "task": id}));
        }
        tasks::block_by_system(shared, &id, &agent, "broker restarted while the worker ran: retry");
    }
}

/// Terminate the task's worker tree (if any). Its record goes, so its late outcome is ignored;
/// a worker on a node gets a kill order. The wait for the tree to end releases the State lock:
/// afterwards `t` must be unchanged, or the caller gets a conflict.
pub(super) fn terminate<'a>(
    shared: &'a Shared,
    mut st: MutexGuard<'a, State>,
    t: &Task,
) -> Result<MutexGuard<'a, State>, ApiError> {
    let Some(w) = st.workers.remove(&t.id) else { return Ok(st) };
    let Some(job) = w.job.clone() else {
        // shortcut: termination on the node is not confirmed; the node kills the tree when it polls.
        if let Some(n) = &w.node {
            nodes::queue(shared, n, json!({"kind": "kill", "task": t.id}));
        }
        return Ok(st);
    };
    job.terminate();
    if matches!(job.active_processes(), Ok(0)) {
        return Ok(st);
    }
    drop(st);
    let gone = wait_gone(&job, &t.id);
    let mut st = State::lock(shared);
    if let Err(m) = gone {
        // Still alive: it stays the task's worker, unless a new run replaced it meanwhile.
        st.workers.entry(t.id.clone()).or_insert(w);
        return Err(err("worker_alive", m));
    }
    tasks::unchanged(&st, t)?;
    Ok(st)
}

/// `stop --force`, just before the broker exits: kill every worker tree and send kill orders to
/// nodes, then wait (bounded) for both. On Unix and on nodes nothing else would stop them.
pub(super) fn stop_all(shared: &Shared, st: &mut State) {
    let all: Vec<(String, Worker)> = st.workers.drain().collect();
    let mut remote = false;
    for (id, w) in &all {
        match (&w.job, &w.node) {
            (Some(job), _) => job.terminate(),
            (None, Some(n)) => {
                nodes::queue(shared, n, json!({"kind": "kill", "task": id}));
                remote = true;
            }
            _ => {}
        }
    }
    for (id, w) in &all {
        if let Some(job) = &w.job
            && let Err(m) = wait_gone(job, id)
        {
            eprintln!("{m}");
        }
    }
    if remote {
        nodes::wait_acked(shared, Duration::from_secs(3));
    }
}

/// Waits up to 2 s for a terminated tree to have no live process.
fn wait_gone(job: &Job, id: &str) -> Result<(), String> {
    for _ in 0..20 {
        match job.active_processes() {
            Ok(0) => return Ok(()),
            Ok(_) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("could not check whether the worker of {id} terminated: {e}")),
        }
    }
    match job.active_processes() {
        Ok(0) => Ok(()),
        Ok(n) => Err(format!("the worker of {id} still has {n} live processes")),
        Err(e) => Err(format!("could not check whether the worker of {id} terminated: {e}")),
    }
}

/// For `agents`: the agent's mode and the dangerous flags of its worker, from `cfg`
/// (`worker::agent_configs`, parsed once per call). `helper` says whether it is a helper.
pub(super) fn describe(cfg: &Result<BTreeMap<String, AgentConfig>, String>, agent: &str, helper: bool) -> Value {
    match cfg.as_ref().map(|c| c.get(agent)) {
        Ok(Some(c)) if c.worker.is_empty() => {
            json!({"mode": "config_error", "error": format!("worker of '{agent}' is empty")})
        }
        Ok(None) if helper => json!({"mode": "helper"}),
        Ok(Some(c)) => json!({"mode": "worker", "allow_all": c.allow_all_flags(), "auto_start": c.auto_start}),
        Ok(None) => json!({"mode": "mcp"}),
        Err(m) => json!({"mode": "config_error", "error": m}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_keeps_the_newest_logs() {
        let dir = std::env::temp_dir().join(format!("agentmesh-logs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5 {
            std::fs::write(dir.join(format!("task-{i}.log")), "x").unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        prune_logs(&dir, 3);
        let mut left: Vec<String> =
            std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["task-3.log", "task-4.log"], "2 old + the new one coming = 3");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
