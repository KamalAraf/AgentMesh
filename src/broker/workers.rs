//! Managed workers: start when a task moves to running, supervision (stdin, stdout, timeout)
//! and outcome; termination of the whole process tree through the Job Object.

use super::{ApiError, Res, Shared, State, Who, admin, err, messages, roles, tasks};
use crate::model::MAX_TEXT;
use crate::sys::{self, Job};
use crate::task::{self, LEASED, OPEN, RUNNING, Task};
use crate::worker::{self, AgentConfig};
use serde_json::{Value, json};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;
use std::time::Duration;

/// Tail of the worker output that is kept (the rest is in the provider log, if any).
const OUTPUT_TAIL: usize = 64 * 1024;
const LOG_TAIL_BYTES: u64 = 8192;
/// Worker logs kept in .agentmesh/logs.
const MAX_LOGS: usize = 100;

pub(super) struct Worker {
    job: Arc<Job>,
    pid: u32,
    pub(super) agent: String,
}

/// Worker config of the agent: its entry in agentmesh.toml or, for a helper created
/// with `task spawn`, the one of its CLI. None for an MCP agent.
fn config_for(shared: &Shared, agent: &str) -> Result<Option<AgentConfig>, String> {
    if let Some(c) = worker::agent_config(&shared.repo, agent)? {
        return Ok(Some(c));
    }
    let provider = {
        let st = State::lock(shared);
        if !st.spawned.contains(agent) {
            return Ok(None);
        }
        admin::provider_of(&st, agent).unwrap_or_default()
    };
    worker::provider_config(&shared.repo, &provider).map(Some)
}

/// Start the agent's worker, if it has one. Returns a note for the requester;
/// a failed start blocks the task with the reason.
pub(super) fn start(shared: &Arc<Shared>, t: &Task, agent: &str) -> Option<String> {
    let launched = match config_for(shared, agent) {
        Ok(None) => return None,
        Ok(Some(cfg)) => launch(shared, t, agent, &cfg).map(|pid| (pid, cfg.timeout_s())),
        Err(m) => Err(m),
    };
    match launched {
        Ok((pid, timeout)) => Some(format!("worker of {agent} started (pid {pid}, timeout {timeout}s)")),
        Err(m) => {
            let reason = format!("worker not started: {m}");
            tasks::block_by_system(shared, &t.id, agent, &reason);
            Some(reason)
        }
    }
}

fn launch(shared: &Arc<Shared>, t: &Task, agent: &str, cfg: &AgentConfig) -> Result<u32, String> {
    let wt = task::worktree_path(&shared.repo, &t.id);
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
    let logs = shared.repo.dir.join("logs");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    prune_logs(&logs, MAX_LOGS);
    let log_path = logs.join(format!("{}-{}.log", t.id, State::lock(shared).log.last_seq()));
    let log = std::fs::File::create(&log_path).map_err(|e| format!("{}: {e}", log_path.display()))?;
    let argv = worker::expand(&cfg.worker, &wt, &t.id, agent);
    let (child, job) = worker::spawn(&argv, &wt, log, agent)?;
    let (pid, job) = (child.id(), Arc::new(job));
    State::lock(shared).workers.insert(t.id.clone(), Worker { job: Arc::clone(&job), pid, agent: agent.to_string() });
    let sh = Arc::clone(shared);
    let (id, a, timeout) = (t.id.clone(), agent.to_string(), Duration::from_secs(cfg.timeout_s()));
    std::thread::spawn(move || supervise(sh, id, a, child, job, (prompt, ack), timeout, log_path));
    Ok(pid)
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

/// Read all of stdout (so the worker never blocks on a full pipe) and keep its tail.
fn read_tail(mut r: impl Read) -> String {
    let (mut buf, mut chunk) = (Vec::new(), [0u8; 8192]);
    while let Ok(n) = r.read(&mut chunk) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 2 * OUTPUT_TAIL {
            buf.drain(..buf.len() - OUTPUT_TAIL);
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn read_log_tail(path: &Path) -> io::Result<String> {
    let mut log = std::fs::File::open(path)?;
    let len = log.metadata()?.len();
    let start = len.saturating_sub(LOG_TAIL_BYTES);
    log.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    log.take(LOG_TAIL_BYTES).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[allow(clippy::too_many_arguments)]
fn supervise(
    shared: Arc<Shared>,
    id: String,
    agent: String,
    mut child: Child,
    job: Arc<Job>,
    (prompt, ack): (String, Option<u64>),
    timeout: Duration,
    log: PathBuf,
) {
    // In a thread: a large prompt must not block reading stdout. The messages in the prompt are
    // acked as soon as it was written, so the running worker does not read them again.
    let (sh, who) = (Arc::clone(&shared), Who::Agent(agent.clone()));
    let prompt_writer = child.stdin.take().map(|mut stdin| {
        std::thread::spawn(move || {
            stdin.write_all(prompt.as_bytes()).map_err(|e| e.to_string())?;
            if let Some(up_to) = ack {
                let _ = messages::ack(&sh, &who, &json!({"up_to": up_to}));
            }
            Ok(())
        })
    });
    let pid = child.id();
    let reader = child.stdout.take().map(|out| std::thread::spawn(move || read_tail(out)));
    let finished = sys::wait_process(&mut child, timeout);
    // Finished or timed out: no worker process stays alive writing to the worktree.
    job.terminate();
    let code = child.wait().ok().and_then(|s| s.code());
    let output = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    let prompt_write = prompt_writer
        .map(|writer| writer.join().unwrap_or_else(|_| Err("prompt writer panicked".to_string())))
        .unwrap_or_else(|| Err("worker stdin was unavailable".to_string()));
    {
        let mut st = State::lock(&shared);
        // A retry may have already registered a new worker for the same task.
        if st.workers.get(&id).is_some_and(|w| w.pid == pid) {
            st.workers.remove(&id);
        }
    }
    // Ran out of limits or credits: the output or stderr (in the log) says so.
    // A worker that exits cleanly may close stdin early (broken pipe): then its work stands.
    let prompt_failed = prompt_write.err().filter(|_| !(finished && code == Some(0)));
    let limited = prompt_failed.is_none() && (!finished || code != Some(0)) && {
        let log_text = read_log_tail(&log).unwrap_or_default();
        worker::looks_like_limit(&tail_chars(&output, 8192)) || worker::looks_like_limit(&log_text)
    };
    let outcome = if let Some(reason) = prompt_failed {
        Err(format!("failed to write worker prompt: {reason}; log: {}", log.display()))
    } else if limited {
        Err(format!("usage limit or credits exhausted; log: {}", log.display()))
    } else if !finished {
        Err(format!("worker stopped after the {}s timeout; log: {}", timeout.as_secs(), log.display()))
    } else if code != Some(0) {
        let code = code.map_or("unknown".to_string(), |c| c.to_string());
        Err(format!("worker exited with code {code}; log: {}", log.display()))
    } else {
        Ok(())
    };
    finish(&shared, &id, &agent, output.trim(), outcome);
    if limited {
        failover(&shared, &id, &agent);
    }
}

/// Publish the output in the task thread and move the task to review (with the same checks as
/// `task done`) or to blocked with the reason.
fn finish(shared: &Arc<Shared>, id: &str, agent: &str, output: &str, outcome: Result<(), String>) {
    let still_running = {
        let mut st = State::lock(shared);
        if !output.is_empty() {
            let text = tail_chars(output, MAX_TEXT - 64);
            let _ = st.append(shared, "chat", agent, |e| {
                e.room = Some(id.to_string());
                e.body = json!({"text": text});
            });
        }
        let n = task::parse_task_id(id).unwrap_or(0);
        st.tasks.get(&n).is_some_and(|t| t.state == RUNNING && t.assignee.as_deref() == Some(agent))
    };
    // If the task was blocked, released or cancelled in the meantime, the outcome leaves it alone.
    if !still_running {
        return;
    }
    let result = outcome.and_then(|()| {
        tasks::handle(shared, &Who::Agent(agent.into()), &json!({"action": "done", "task": id}))
            .map(|_| ())
            .map_err(|e| e.message)
    });
    if let Err(reason) = result {
        tasks::block_by_system(shared, id, agent, &reason);
    }
}

/// The last `max` bytes of the text, cut on a character boundary.
fn tail_chars(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("[...] {}", &s[start..])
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

/// Create a helper of the `provider` CLI and hand it the task.
fn hand_to_helper(shared: &Arc<Shared>, t: &Task, provider: &str, why: &str, note: &str) -> Res {
    worker::available(&shared.repo, provider).map_err(|m| err("no_worker", m))?;
    let helper = {
        let mut st = State::lock(shared);
        if st.draining {
            return Err(err("draining", "shutdown in progress (stop --drain): no new agents"));
        }
        let (id, _, _) = admin::auto_id(&mut st, shared, provider)?;
        st.spawned.insert(id.clone());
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
/// caused the change. The claim does the same checks as a manual claim.
pub(super) fn auto_claim(shared: &Arc<Shared>) {
    let shared = Arc::clone(shared);
    std::thread::spawn(move || {
        let (agents, open): (Vec<String>, Vec<String>) = {
            let st = State::lock(&shared);
            let open = st.tasks.values().filter(|t| t.state == task::OPEN).map(|t| t.id.clone()).collect();
            (st.agents.keys().cloned().collect(), open)
        };
        if open.is_empty() {
            return;
        }
        let auto =
            agents.into_iter().filter(|a| matches!(worker::agent_config(&shared.repo, a), Ok(Some(c)) if c.auto_start));
        let mut taken = Vec::new();
        for agent in auto {
            for id in open.iter().filter(|id| !taken.contains(*id)) {
                let req = json!({"action": "claim", "task": id});
                match tasks::handle(&shared, &Who::Agent(agent.clone()), &req) {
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
    });
}

/// Terminate the task's worker tree (if any) and check that the job is empty.
pub(super) fn terminate(st: &State, id: &str) -> Result<(), String> {
    let Some(w) = st.workers.get(id) else { return Ok(()) };
    w.job.terminate();
    for _ in 0..20 {
        match w.job.active_processes() {
            Ok(0) => return Ok(()),
            Ok(_) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("could not check whether the worker of {id} terminated: {e}")),
        }
    }
    match w.job.active_processes() {
        Ok(n) => Err(format!("the worker of {id} still has {n} live processes")),
        Err(e) => Err(format!("could not check whether the worker of {id} terminated: {e}")),
    }
}

/// For `agents`: the agent's mode and the dangerous flags of its worker.
/// Called with the state locked: `helper` says whether it is a helper.
pub(super) fn describe(shared: &Shared, agent: &str, helper: bool) -> Value {
    match worker::agent_config(&shared.repo, agent) {
        Ok(None) if helper => json!({"mode": "helper"}),
        Ok(Some(cfg)) => json!({"mode": "worker", "allow_all": cfg.allow_all_flags(), "auto_start": cfg.auto_start}),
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

    #[test]
    fn tail_keeps_the_end_on_a_char_boundary() {
        assert_eq!(tail_chars("abc", 10), "abc");
        assert_eq!(tail_chars("aàb", 2), "[...] b");
        let kept = read_tail("x".repeat(3 * OUTPUT_TAIL).as_bytes()).len();
        assert!((OUTPUT_TAIL..=2 * OUTPUT_TAIL).contains(&kept), "{kept}");
    }

    #[test]
    fn log_tail_reads_only_the_last_8192_bytes() {
        let path = std::env::temp_dir().join(format!(
            "agentmesh-log-tail-{}-{}.log",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let contents = format!("{}tail", "x".repeat(20 * 1024));
        std::fs::write(&path, &contents).unwrap();
        let tail = read_log_tail(&path).unwrap();
        assert_eq!(tail.len(), 8192);
        assert_eq!(tail, contents[contents.len() - 8192..]);
        std::fs::remove_file(path).unwrap();
    }
}
