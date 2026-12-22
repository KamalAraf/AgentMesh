//! Tasks: state transitions and the worktree lease.
//!
//! Pattern of every action: validation under lock, git outside the lock (it may take a while), then
//! under lock again check that the task has not changed and record the event. The task map
//! changes only through `task` events, so replay and normal use cannot diverge.

use super::{ApiError, Res, Shared, State, Who, err, io_err, nodes, roles, workers};
use crate::model::{SYSTEM, USER};
use crate::task::{self, APPROVED, BLOCKED, CANCELLED, CLAIMED, LEASED, MERGED, OPEN, RUNNING, Task, WAITING_REVIEW};
use serde_json::{Value, json};
use std::sync::Arc;

const MAX_TITLE: usize = 200;
const MAX_PATHS: usize = 50;

pub(super) fn handle(shared: &Arc<Shared>, who: &Who, req: &Value) -> Res {
    let action = req["action"].as_str().unwrap_or("");
    let res = match action {
        "new" => new(shared, who, req),
        "list" => Ok(list(shared)),
        "show" => show(shared, req),
        "diff" => diff(shared, req),
        "claim" => claim(shared, who, req),
        "done" => done(shared, who, req),
        "block" => block(shared, who, req),
        "retry" => retry(shared, who, req),
        "release" => release(shared, who, req),
        "cancel" => cancel(shared, who, req),
        "paths" => paths(shared, who, req),
        "spawn" => workers::spawn(shared, who, req),
        other => Err(err("bad_request", format!("unknown action: '{other}'"))),
    };
    // A new or freed task, or an agent that is free again: the auto_start workers try it.
    if res.is_ok() && matches!(action, "new" | "release" | "done" | "cancel") {
        workers::auto_claim(shared);
    }
    res
}

/// A worker that did not start or ended badly: the task becomes blocked, if it is still theirs and running.
pub(super) fn block_by_system(shared: &Shared, id: &str, agent: &str, reason: &str) {
    let mut st = State::lock(shared);
    let Ok(mut t) = get(&st, &json!({"task": id})) else { return };
    if t.state != RUNNING || t.assignee.as_deref() != Some(agent) {
        return;
    }
    t.state = BLOCKED.into();
    t.reason = Some(reason.to_string());
    let text = format!("{} blocked: {reason}. Resume with `task retry {}`", t.id, t.id);
    let _ = record(&mut st, shared, SYSTEM, "block", &t, vec![agent.to_string()], text);
}

/// The task passes to `to` from where it stands: worktree and branch stay, any worker of the
/// old assignee is stopped. `text` reaches `to` before the claim (and so lands in its prompt).
pub(super) fn hand_over(shared: &Arc<Shared>, before: &Task, to: &str, text: String) -> Res {
    let dirty = task::dirty_files(&shared.repo.root).map_err(git_err)?;
    {
        let mut st = State::lock(shared);
        unchanged(&st, before)?;
        let mut t = before.clone();
        let leased = t.state != OPEN;
        if leased {
            require_state(&t, LEASED, "spawn")?;
            t.state = OPEN.into();
            t.assignee = None;
            t.reason = None;
        }
        // Checked before anything changes: a refused claim must not leave the task without an owner.
        claimable(shared, &st, &t, to, &dirty)?;
        if leased {
            st = workers::terminate(shared, st, before)?;
        }
        let mut notify = vec![to.to_string()];
        notify.extend(before.assignee.clone().filter(|a| a != to));
        record(&mut st, shared, SYSTEM, "handoff", &t, notify, text)?;
    }
    claim(shared, &Who::Agent(to.to_string()), &json!({"task": before.id}))
}

/// Records a transition: the event carries the full snapshot of the task.
pub(super) fn record(
    st: &mut State,
    shared: &Shared,
    actor: &str,
    action: &str,
    task: &Task,
    to: Vec<String>,
    text: String,
) -> Result<(), ApiError> {
    let body = json!({"action": action, "task": task, "text": text});
    st.append(shared, "task", actor, |e| {
        e.room = Some(task.id.clone());
        e.to = to;
        e.task = Some(task.id.clone());
        e.body = body;
    })
    .map_err(io_err)?;
    Ok(())
}

/// Some(true) if the branch no longer points at the commit `task done` checked; None if unknown.
pub(super) fn branch_moved(root: &std::path::Path, t: &Task) -> Option<bool> {
    let (branch, head) = (t.branch.as_ref()?, t.head.as_ref()?);
    crate::merge::rev_parse(root, branch).ok().map(|tip| tip != *head)
}

pub(super) fn get(st: &State, req: &Value) -> Result<Task, ApiError> {
    let raw = req["task"].as_str().unwrap_or("");
    let n = task::parse_task_id(raw).ok_or_else(|| err("bad_request", format!("invalid task id: '{raw}'")))?;
    st.tasks.get(&n).cloned().ok_or_else(|| err("unknown_task", format!("{} does not exist", task::task_id(n))))
}

fn agent_of(who: &Who, action: &str) -> Result<String, ApiError> {
    match who {
        Who::Agent(a) => Ok(a.clone()),
        Who::User => Err(err("forbidden", format!("'{action}' is done by the agent: use --agent <id>"))),
    }
}

fn require_state(t: &Task, allowed: &[&str], action: &str) -> Result<(), ApiError> {
    if allowed.contains(&t.state.as_str()) {
        return Ok(());
    }
    Err(err("bad_state", format!("{action} not allowed: {} is {} (needs {})", t.id, t.state, allowed.join(" or "))))
}

/// After the git work outside the lock: the task must still be as it was.
pub(super) fn unchanged(st: &State, before: &Task) -> Result<(), ApiError> {
    match st.tasks.get(&before.num()) {
        Some(now) if now.state == before.state && now.assignee == before.assignee => Ok(()),
        _ => Err(err("conflict", format!("{} changed in the meantime: run the command again", before.id))),
    }
}

fn git_err(m: String) -> ApiError {
    err("git_error", m)
}

fn string_list(v: &Value, field: &str) -> Result<Vec<String>, ApiError> {
    match v {
        Value::Null => Ok(vec![]),
        Value::Array(a) => a
            .iter()
            .map(|x| {
                x.as_str().map(String::from).ok_or_else(|| err("bad_request", format!("{field}: strings required")))
            })
            .collect(),
        Value::String(s) => Ok(s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()),
        _ => Err(err("bad_request", format!("{field}: invalid list"))),
    }
}

/// Normalized paths of `field`, without duplicates.
fn path_list(req: &Value, field: &str) -> Result<Vec<String>, ApiError> {
    let mut paths = Vec::new();
    for p in string_list(&req[field], field)? {
        let p = task::normalize_path(&p).map_err(|m| err("bad_request", m))?;
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    Ok(paths)
}

fn new(shared: &Shared, who: &Who, req: &Value) -> Res {
    let title = req["title"].as_str().unwrap_or("").trim().to_string();
    if title.is_empty() || title.len() > MAX_TITLE {
        return Err(err("bad_request", format!("title missing or longer than {MAX_TITLE} characters")));
    }
    let paths = path_list(req, "paths")?;
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err(err(
            "bad_request",
            "give the files or folders of the task with paths (`.` for the whole repository)",
        ));
    }
    let mut st = State::lock(shared);
    let mut depends_on = Vec::new();
    for d in string_list(&req["depends_on"], "depends_on")? {
        let n = task::parse_task_id(&d).ok_or_else(|| err("bad_request", format!("invalid dependency: '{d}'")))?;
        match st.tasks.get(&n) {
            None => return Err(err("unknown_task", format!("dependency {} does not exist", task::task_id(n)))),
            Some(d) if d.state == CANCELLED => {
                return Err(err("bad_request", format!("dependency {} is cancelled: it will never be merged", d.id)));
            }
            _ => {}
        }
        depends_on.push(task::task_id(n));
    }
    let reviewer = req["reviewer"].as_str().map(String::from);
    if let Some(r) = &reviewer
        && !st.agents.contains_key(r)
    {
        return Err(err("unknown_agent", format!("reviewer '{r}' is not registered")));
    }
    let role = req["role"].as_str().filter(|r| !r.is_empty()).map(String::from);
    if let Some(r) = &role
        && !roles::exists(shared, r)
    {
        return Err(err(
            "unknown_role",
            format!("the role '{r}' does not exist (create it with `agentmesh role add {r}`)"),
        ));
    }
    let num = st.tasks.keys().next_back().copied().unwrap_or(0) + 1;
    let t = Task {
        id: task::task_id(num),
        title,
        done_when: req["done_when"].as_str().unwrap_or("").trim().to_string(),
        paths,
        depends_on,
        state: OPEN.into(),
        created_by: who.name().into(),
        assignee: None,
        reviewer,
        role,
        branch: None,
        fork_point: None,
        resolves: None,
        reason: None,
        head: None,
    };
    let mut text = format!("{} created: {} (files: {})", t.id, t.title, t.paths.join(", "));
    // Whoever has the required role knows right away.
    let mut to = vec![];
    if let Some(r) = &t.role {
        text += &format!(", for the role [{r}]");
        to = roles::holders(&st, r).into_iter().filter(|a| a != who.name()).collect();
    }
    record(&mut st, shared, who.name(), "new", &t, to, text)?;
    Ok(json!({"task": t}))
}

fn list(shared: &Shared) -> Value {
    let (tasks, base) = {
        let st = State::lock(shared);
        (st.tasks.values().cloned().collect::<Vec<_>>(), st.persisted.base.clone().unwrap_or_default())
    };
    json!({"tasks": tasks.iter().map(|t| with_base_behind(shared, t, &base)).collect::<Vec<_>>()})
}

fn show(shared: &Shared, req: &Value) -> Res {
    let (t, base) = {
        let st = State::lock(shared);
        (get(&st, req)?, st.persisted.base.clone().unwrap_or_default())
    };
    let worktree = t.branch.as_ref().map(|_| task::worktree_path(&shared.repo, &t.id).display().to_string());
    Ok(json!({"task": with_base_behind(shared, &t, &base), "worktree": worktree}))
}

fn diff(shared: &Shared, req: &Value) -> Res {
    let (t, base) = {
        let st = State::lock(shared);
        (get(&st, req)?, st.persisted.base.clone().unwrap_or_default())
    };
    let text = task::diff_stat(&shared.repo, &t, &base).map_err(git_err)?;
    Ok(json!({"task": t, "text": text}))
}

/// The task as JSON plus `base_behind` (git runs after the State lock is released).
fn with_base_behind(shared: &Shared, t: &Task, base: &str) -> Value {
    let mut v = json!(t);
    if let Some(n) = task::base_behind(&shared.repo, t, base) {
        v["base_behind"] = json!(n);
    }
    v
}

/// Text for the assignee when the task becomes running: everything they need to know.
fn assignment_text(shared: &Shared, st: &State, t: &Task, agent: &str) -> String {
    // A helper placed on a node works in that device's clone.
    let node_wt = st.placement.get(agent).and_then(|n| nodes::worktree_of(shared, n, &t.id).ok());
    let path = node_wt.unwrap_or_else(|| task::worktree_path(&shared.repo, &t.id));
    let mut s = format!(
        "{id} is yours: {title}. Work only in the worktree {path} (branch {branch}) and only on: {paths}.",
        id = t.id,
        title = t.title,
        path = path.display(),
        branch = t.branch.as_deref().unwrap_or("?"),
        paths = t.paths.join(", ")
    );
    if !t.done_when.is_empty() {
        s += &format!(" Done when: {}.", t.done_when);
    }
    s += &format!(
        " Commit in the worktree as the user (no AI co-author) with the trailer `AgentMesh-Agent: {agent}`. \
When finished run `task done {id}`; if you stop run `task block {id} \"reason\"`.",
        id = t.id
    );
    s
}

fn claim(shared: &Arc<Shared>, who: &Who, req: &Value) -> Res {
    // Uncommitted changes in the main repository: read before the lock.
    let dirty = task::dirty_files(&shared.repo.root).map_err(git_err)?;
    claim_dirty(shared, who, req, dirty)
}

/// `claim` with the dirty files already read (auto_claim reads them once per pass).
pub(super) fn claim_dirty(shared: &Arc<Shared>, who: &Who, req: &Value, dirty: Vec<String>) -> Res {
    let agent = agent_of(who, "claim")?;
    let (claimed, base) = {
        let mut st = State::lock(shared);
        let mut t = get(&st, req)?;
        let base = claimable(shared, &st, &t, &agent, &dirty)?;
        t.state = CLAIMED.into();
        t.assignee = Some(agent.clone());
        t.reason = None;
        let text = format!("{} claimed by {agent}", t.id);
        record(&mut st, shared, &agent, "claim", &t, vec![], text)?;
        (t, base)
    };
    let mut warnings = Vec::new();
    if !dirty.is_empty() {
        warnings.push(format!("uncommitted changes in the repository (not visible to agents): {}", dirty.join(", ")));
    }
    start_running(shared, &agent, claimed, &base, warnings)
}

/// Whether `agent` may claim `t` now; Ok = the base branch. `dirty`: uncommitted files of the main repository.
fn claimable(shared: &Shared, st: &State, t: &Task, agent: &str, dirty: &[String]) -> Result<String, ApiError> {
    if st.draining {
        return Err(err("draining", "shutdown in progress (stop --drain): no new claims"));
    }
    require_state(t, &[OPEN], "claim")?;
    // Refused, not cleared: the designated reviewer stays, so the review is still by another agent.
    if t.reviewer.as_deref() == Some(agent) {
        return Err(err("forbidden", format!("{agent} is the reviewer of {}: another agent must implement it", t.id)));
    }
    let dep_state = |d: &str| task::parse_task_id(d).and_then(|n| st.tasks.get(&n)).map(|x| x.state.clone());
    let deps = || t.depends_on.iter().map(String::as_str);
    let cancelled: Vec<&str> = deps().filter(|&d| dep_state(d).as_deref() == Some(CANCELLED)).collect();
    if !cancelled.is_empty() {
        return Err(err(
            "deps_cancelled",
            format!(
                "{} depends on cancelled tasks that will never be merged: {}. Ask the user to cancel {} or recreate it",
                t.id,
                cancelled.join(", "),
                t.id
            ),
        ));
    }
    let open_deps: Vec<&str> = deps().filter(|&d| dep_state(d).as_deref() != Some(MERGED)).collect();
    if !open_deps.is_empty() {
        return Err(err("deps_open", format!("{} depends on tasks not merged yet: {}", t.id, open_deps.join(", "))));
    }
    // The constraint lapses if the role was deleted, so work is not blocked.
    let mine = st.agents.get(agent).and_then(|a| a.role.as_deref());
    if let Some(r) = &t.role
        && mine != Some(r.as_str())
        && roles::exists(shared, r)
    {
        return Err(err(
            "role_required",
            format!(
                "{} requires the role [{r}] (you: {}): take it with mesh_role set {r} (rules in .agentmesh/roles/{r}.md) or leave it to whoever has it",
                t.id,
                mine.unwrap_or("none")
            ),
        ));
    }
    if let Some(busy) =
        st.tasks.values().find(|x| x.assignee.as_deref() == Some(agent) && LEASED.contains(&x.state.as_str()))
    {
        return Err(err(
            "agent_busy",
            format!("{agent} already has {} ({}): one active task per agent", busy.id, busy.state),
        ));
    }
    let overlapping: Vec<String> = st
        .tasks
        .values()
        // A resolve has by construction the same files as the task it resolves.
        .filter(|x| x.id != t.id && t.resolves.as_ref() != Some(&x.id))
        .filter(|x| !x.is_terminal() && x.state != OPEN && task::paths_overlap(&x.paths, &t.paths))
        .map(|x| format!("{} ({})", x.id, x.state))
        .collect();
    if !overlapping.is_empty() {
        return Err(err("paths_overlap", format!("the files of {} overlap with: {}", t.id, overlapping.join(", "))));
    }
    let in_scope: Vec<&str> =
        dirty.iter().filter(|f| t.paths.iter().any(|p| task::covers(p, f))).map(String::as_str).collect();
    if !in_scope.is_empty() {
        return Err(err(
            "dirty_paths",
            format!(
                "uncommitted changes in the repository on the task files: {}. Commit or stash them, then retry",
                in_scope.join(", ")
            ),
        ));
    }
    st.persisted.base.clone().ok_or_else(|| err("no_base", "unknown base branch: restart with an active branch"))
}

/// claimed/blocked -> running: prepares the worktree outside the lock and records the transition.
/// If git fails, a claim goes back to `open` (no lease without a worktree); a retry stays as it is.
/// If the agent has a worker in agentmesh.toml, starts it after the transition.
fn start_running(shared: &Arc<Shared>, agent: &str, before: Task, base: &str, mut warnings: Vec<String>) -> Res {
    let prepared = task::ensure_worktree(&shared.repo, &before, base);
    let mut st = State::lock(shared);
    unchanged(&st, &before)?;
    let mut t = before.clone();
    let wt = match prepared {
        Ok(wt) => wt,
        Err(m) => {
            if before.state == CLAIMED {
                t.state = OPEN.into();
                t.assignee = None;
                record(
                    &mut st,
                    shared,
                    SYSTEM,
                    "claim_failed",
                    &t,
                    vec![],
                    format!("{}: claim cancelled ({m})", t.id),
                )?;
            }
            return Err(git_err(m));
        }
    };
    t.state = RUNNING.into();
    t.branch = Some(wt.branch);
    t.fork_point = Some(wt.fork_point);
    t.reason = None;
    t.head = None;
    let text = assignment_text(shared, &st, &t, agent);
    // Signed by the broker (it prepares the worktree): the agent does not receive its own events.
    record(&mut st, shared, SYSTEM, "running", &t, vec![agent.to_string()], text)?;
    drop(st);
    warnings.extend(workers::start(shared, &t, agent));
    Ok(json!({"task": t, "worktree": wt.path.display().to_string(), "warnings": warnings}))
}

fn done(shared: &Shared, who: &Who, req: &Value) -> Res {
    let agent = agent_of(who, "done")?;
    let (before, base) = {
        let st = State::lock(shared);
        let t = get(&st, req)?;
        // Again after done only for commits made since: they need a new review.
        require_state(&t, &[RUNNING, WAITING_REVIEW, APPROVED], "done")?;
        if t.assignee.as_deref() != Some(&agent) {
            return Err(err(
                "forbidden",
                format!("{} belongs to {}, not to {agent}", t.id, t.assignee.as_deref().unwrap_or("nobody")),
            ));
        }
        (t, st.persisted.base.clone().unwrap_or_default())
    };
    if before.state != RUNNING && branch_moved(&shared.repo.root, &before) == Some(false) {
        return Err(err("bad_state", format!("{} is already {}: no commit since task done", before.id, before.state)));
    }
    let (head, warnings) = task::check_done(&shared.repo, &before, &base, &crate::worker::deny_paths(&shared.repo))
        .map_err(|m| err("not_ready", m))?;
    let mut st = State::lock(shared);
    unchanged(&st, &before)?;
    let mut t = before;
    t.state = WAITING_REVIEW.into();
    t.head = Some(head);
    let (to, who_reviews) = match &t.reviewer {
        Some(r) => (vec![r.clone()], format!("review requested from {r}")),
        None => (vec![], "a reviewer different from the implementer is needed".to_string()),
    };
    let text =
        format!("{} ready for review ({}): {who_reviews}", t.id, warnings.first().map(String::as_str).unwrap_or(""));
    record(&mut st, shared, &agent, "done", &t, to, text)?;
    Ok(json!({"task": t, "warnings": warnings}))
}

fn block(shared: &Shared, who: &Who, req: &Value) -> Res {
    let reason = req["reason"].as_str().unwrap_or("").trim().to_string();
    if reason.is_empty() {
        return Err(err("bad_request", "give the reason for the block"));
    }
    let mut st = State::lock(shared);
    let mut t = get(&st, req)?;
    require_state(&t, &[RUNNING], "block")?;
    let assignee = t.assignee.clone().unwrap_or_default();
    if let Who::Agent(a) = who
        && *a != assignee
    {
        return Err(err("forbidden", format!("{} belongs to {assignee}, not to {a}", t.id)));
    }
    // A worker still alive stops writing in the worktree.
    st = workers::terminate(shared, st, &t)?;
    t.state = BLOCKED.into();
    t.reason = Some(reason.clone());
    // If the user blocks, the assignee must know.
    let to = if matches!(who, Who::User) { vec![assignee.clone()] } else { vec![] };
    record(&mut st, shared, who.name(), "block", &t, to, format!("{} blocked: {reason}", t.id))?;
    Ok(json!({"task": t}))
}

fn retry(shared: &Arc<Shared>, who: &Who, req: &Value) -> Res {
    let (before, base, assignee) = {
        let mut st = State::lock(shared);
        if st.draining {
            return Err(err("draining", "shutdown in progress (stop --drain): no retries"));
        }
        let t = get(&st, req)?;
        // From claimed only to resume an interrupted claim (for example after a crash).
        require_state(&t, &[BLOCKED, CLAIMED], "retry")?;
        let assignee = t.assignee.clone().unwrap_or_default();
        if let Who::Agent(a) = who
            && *a != assignee
        {
            return Err(err(
                "forbidden",
                format!("retry keeps the same assignee ({assignee}): {a} must wait for a release"),
            ));
        }
        // The previous worker must not survive next to the new one.
        st = workers::terminate(shared, st, &t)?;
        let base = st.persisted.base.clone().unwrap_or_default();
        (t, base, assignee)
    };
    start_running(shared, &assignee, before, &base, vec![])
}

fn release(shared: &Shared, who: &Who, req: &Value) -> Res {
    let force = req["force"] == Value::Bool(true);
    let confirmed = req["confirm"] == Value::Bool(true);
    let peek = {
        let st = State::lock(shared);
        get(&st, req)?
    };
    // Changes still in the worktree: shown to whoever frees the lease.
    let dirty = if peek.branch.is_some() {
        let path = task::worktree_path(&shared.repo, &peek.id);
        if path.exists() { task::dirty_files(&path).unwrap_or_default() } else { vec![] }
    } else {
        vec![]
    };
    let mut st = State::lock(shared);
    unchanged(&st, &peek)?;
    let mut t = peek;
    let assignee = t.assignee.clone().unwrap_or_default();
    let to = match (who, force) {
        (Who::Agent(a), false) => {
            if *a != assignee {
                return Err(err("forbidden", format!("{} belongs to {assignee}, not to {a}", t.id)));
            }
            if t.state == RUNNING {
                return Err(err(
                    "bad_state",
                    format!("{} is running: first `task block {} \"reason\"`, then release", t.id, t.id),
                ));
            }
            require_state(&t, &[BLOCKED], "release")?;
            vec![]
        }
        (Who::Agent(_), true) => return Err(err("forbidden", "release --force is reserved to the user")),
        (Who::User, false) => {
            return Err(err("forbidden", "the user frees a task with release --force (the agent with release)"));
        }
        (Who::User, true) => {
            require_state(&t, LEASED, "release --force")?;
            if st.sessions.contains_key(&assignee) && !confirmed {
                let mut m = format!("{assignee} is still connected: do you confirm it has stopped? Repeat with --yes");
                if !dirty.is_empty() {
                    m += &format!(". Uncommitted changes in the worktree: {}", dirty.join(", "));
                }
                return Err(err("needs_confirmation", m));
            }
            st = workers::terminate(shared, st, &t)?;
            vec![assignee.clone()]
        }
    };
    t.state = OPEN.into();
    t.assignee = None;
    let text = if force {
        format!("{} is no longer {assignee}'s: do not write in its worktree anymore (freed by the user)", t.id)
    } else {
        format!("{} freed by {assignee}: anyone can claim it, it restarts from its branch", t.id)
    };
    let action = if force { "release_force" } else { "release" };
    record(&mut st, shared, who.name(), action, &t, to, text)?;
    let warnings: Vec<String> = if dirty.is_empty() {
        vec![]
    } else {
        vec![format!("uncommitted changes left in the worktree: {}", dirty.join(", "))]
    };
    Ok(json!({"task": t, "warnings": warnings}))
}

fn cancel(shared: &Shared, who: &Who, req: &Value) -> Res {
    if !matches!(who, Who::User) {
        return Err(err("forbidden", "cancel is reserved to the user"));
    }
    let t = {
        let mut st = State::lock(shared);
        let mut t = get(&st, req)?;
        if t.is_terminal() {
            return Err(err("bad_state", format!("{} is already {}", t.id, t.state)));
        }
        st = workers::terminate(shared, st, &t)?;
        let to: Vec<String> = t.assignee.iter().cloned().collect();
        t.state = CANCELLED.into();
        record(
            &mut st,
            shared,
            USER,
            "cancel",
            &t,
            to,
            format!("{} cancelled by the user: stop if you were working on it", t.id),
        )?;
        // Dependents can never be claimed now: say so in their threads.
        let dependents: Vec<Task> =
            st.tasks.values().filter(|d| !d.is_terminal() && d.depends_on.contains(&t.id)).cloned().collect();
        for d in dependents {
            let to = [&d.created_by].into_iter().chain(&d.assignee).filter(|a| *a != USER && *a != SYSTEM);
            let to = to.cloned().collect();
            let text = format!("{} depends on {}, cancelled: cancel {} or recreate it without it", d.id, t.id, d.id);
            record(&mut st, shared, SYSTEM, "dep_cancelled", &d, to, text)?;
        }
        t
    };
    // Cleanup never touches uncommitted changes; the branch stays.
    let warnings: Vec<String> = task::remove_worktree(&shared.repo, &t.id).err().into_iter().collect();
    Ok(json!({"task": t, "warnings": warnings}))
}

/// The user changes the scope of a task not yet merged or cancelled.
fn paths(shared: &Shared, who: &Who, req: &Value) -> Res {
    if !matches!(who, Who::User) {
        return Err(err("forbidden", "paths is reserved to the user"));
    }
    let (add, rm) = (path_list(req, "add")?, path_list(req, "rm")?);
    if add.is_empty() && rm.is_empty() {
        return Err(err("bad_request", "give the paths to change with add and/or rm"));
    }
    let mut st = State::lock(shared);
    let mut t = get(&st, req)?;
    if t.is_terminal() {
        return Err(err("bad_state", format!("{} is already {}", t.id, t.state)));
    }
    t.paths.retain(|p| !rm.contains(p));
    for p in add {
        if !t.paths.contains(&p) {
            t.paths.push(p);
        }
    }
    if t.paths.is_empty() || t.paths.len() > MAX_PATHS {
        return Err(err("bad_request", format!("a task needs 1 to {MAX_PATHS} paths")));
    }
    let to: Vec<String> = t.assignee.iter().cloned().collect();
    let text = format!("{} files changed by the user: {}", t.id, t.paths.join(", "));
    record(&mut st, shared, USER, "paths", &t, to, text)?;
    Ok(json!({"task": t}))
}

/// Running tasks, for stop and status.
pub(super) fn running(st: &State) -> Vec<Task> {
    st.tasks.values().filter(|t| t.state == RUNNING).cloned().collect()
}

/// `stop --force`: running tasks become blocked, worktree and lease untouched.
pub(super) fn block_all_running(st: &mut State, shared: &Shared, reason: &str) -> Result<(), ApiError> {
    workers::stop_all(shared, st);
    for mut t in running(st) {
        t.state = BLOCKED.into();
        t.reason = Some(reason.to_string());
        let to: Vec<String> = t.assignee.iter().cloned().collect();
        let text = format!("{} blocked: {reason}. Resume with `task retry {}` when the broker restarts", t.id, t.id);
        record(st, shared, USER, "block", &t, to, text)?;
    }
    Ok(())
}

/// Drain notice to the assignees of running tasks.
pub(super) fn announce_drain(st: &mut State, shared: &Shared) -> Result<(), ApiError> {
    for t in running(st) {
        let to: Vec<String> = t.assignee.iter().cloned().collect();
        let text = format!(
            "stop requested: commit and close {} with `task done {}` or `task block {} \"reason\"`",
            t.id, t.id, t.id
        );
        record(st, shared, USER, "drain", &t, to, text)?;
    }
    Ok(())
}
