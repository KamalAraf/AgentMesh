//! Task: transizioni di stato e lease del worktree.
//!
//! Schema di ogni azione: validazione sotto lock, git fuori dal lock (può durare), poi di nuovo
//! sotto lock si verifica che il task non sia cambiato e si registra l'evento. La mappa dei task
//! cambia solo tramite eventi `task`, quindi replay e uso normale non possono divergere.

use super::{ApiError, Res, Shared, State, Who, err, io_err, roles, workers};
use crate::model::{SYSTEM, USER};
use crate::task::{self, BLOCKED, CANCELLED, CLAIMED, LEASED, MERGED, OPEN, RUNNING, Task, WAITING_REVIEW};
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
        "claim" => claim(shared, who, req),
        "done" => done(shared, who, req),
        "block" => block(shared, who, req),
        "retry" => retry(shared, who, req),
        "release" => release(shared, who, req),
        "cancel" => cancel(shared, who, req),
        "spawn" => workers::spawn(shared, who, req),
        other => Err(err("bad_request", format!("azione sconosciuta: '{other}'"))),
    };
    // Un task nuovo o liberato, o un agente di nuovo libero: i worker auto_start ci provano.
    if res.is_ok() && matches!(action, "new" | "release" | "done" | "cancel") {
        workers::auto_claim(shared);
    }
    res
}

/// Un worker non partito o finito male: il task passa a blocked, se è ancora suo e running.
pub(super) fn block_by_system(shared: &Shared, id: &str, agent: &str, reason: &str) {
    let mut st = State::lock(shared);
    let Ok(mut t) = get(&st, &json!({"task": id})) else { return };
    if t.state != RUNNING || t.assignee.as_deref() != Some(agent) {
        return;
    }
    t.state = BLOCKED.into();
    t.reason = Some(reason.to_string());
    let text = format!("{} bloccato: {reason}. Riprendi con `task retry {}`", t.id, t.id);
    let _ = record(&mut st, shared, SYSTEM, "block", &t, vec![agent.to_string()], text);
}

/// Il task passa a `to` dal punto in cui è: worktree e branch restano, l'eventuale worker del
/// vecchio assegnatario viene fermato. `text` arriva a `to` prima del claim (e quindi nel suo prompt).
pub(super) fn hand_over(shared: &Arc<Shared>, before: &Task, to: &str, text: String) -> Res {
    {
        let mut st = State::lock(shared);
        unchanged(&st, before)?;
        let mut t = before.clone();
        if t.state != OPEN {
            require_state(&t, LEASED, "spawn")?;
            workers::terminate(&st, &t.id).map_err(|m| err("worker_alive", m))?;
            t.state = OPEN.into();
            t.assignee = None;
            t.reason = None;
        }
        let mut notify = vec![to.to_string()];
        notify.extend(before.assignee.clone().filter(|a| a != to));
        record(&mut st, shared, SYSTEM, "handoff", &t, notify, text)?;
    }
    claim(shared, &Who::Agent(to.to_string()), &json!({"task": before.id}))
}

/// Registra una transizione: l'evento porta la fotografia completa del task.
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

pub(super) fn get(st: &State, req: &Value) -> Result<Task, ApiError> {
    let raw = req["task"].as_str().unwrap_or("");
    let n = task::parse_task_id(raw).ok_or_else(|| err("bad_request", format!("id del task non valido: '{raw}'")))?;
    st.tasks.get(&n).cloned().ok_or_else(|| err("unknown_task", format!("{} inesistente", task::task_id(n))))
}

fn agent_of(who: &Who, action: &str) -> Result<String, ApiError> {
    match who {
        Who::Agent(a) => Ok(a.clone()),
        Who::User => Err(err("forbidden", format!("'{action}' lo fa l'agente: usa --agent <id>"))),
    }
}

fn require_state(t: &Task, allowed: &[&str], action: &str) -> Result<(), ApiError> {
    if allowed.contains(&t.state.as_str()) {
        return Ok(());
    }
    Err(err("bad_state", format!("{action} non ammesso: {} è {} (serve {})", t.id, t.state, allowed.join(" o "))))
}

/// Dopo il lavoro git fuori dal lock: il task deve essere ancora com'era.
fn unchanged(st: &State, before: &Task) -> Result<(), ApiError> {
    match st.tasks.get(&before.num()) {
        Some(now) if now.state == before.state && now.assignee == before.assignee => Ok(()),
        _ => Err(err("conflict", format!("{} è cambiato nel frattempo: ripeti il comando", before.id))),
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
                x.as_str().map(String::from).ok_or_else(|| err("bad_request", format!("{field}: servono stringhe")))
            })
            .collect(),
        Value::String(s) => Ok(s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()),
        _ => Err(err("bad_request", format!("{field}: lista non valida"))),
    }
}

fn new(shared: &Shared, who: &Who, req: &Value) -> Res {
    let title = req["title"].as_str().unwrap_or("").trim().to_string();
    if title.is_empty() || title.len() > MAX_TITLE {
        return Err(err("bad_request", format!("titolo mancante o più lungo di {MAX_TITLE} caratteri")));
    }
    let mut paths = Vec::new();
    for p in string_list(&req["paths"], "paths")? {
        let p = task::normalize_path(&p).map_err(|m| err("bad_request", m))?;
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err(err("bad_request", "indica i file o le cartelle del task con paths (`.` per tutto il repository)"));
    }
    let mut st = State::lock(shared);
    let mut depends_on = Vec::new();
    for d in string_list(&req["depends_on"], "depends_on")? {
        let n = task::parse_task_id(&d).ok_or_else(|| err("bad_request", format!("dipendenza non valida: '{d}'")))?;
        if !st.tasks.contains_key(&n) {
            return Err(err("unknown_task", format!("dipendenza {} inesistente", task::task_id(n))));
        }
        depends_on.push(task::task_id(n));
    }
    let reviewer = req["reviewer"].as_str().map(String::from);
    if let Some(r) = &reviewer
        && !st.agents.contains_key(r)
    {
        return Err(err("unknown_agent", format!("reviewer '{r}' non registrato")));
    }
    let role = req["role"].as_str().filter(|r| !r.is_empty()).map(String::from);
    if let Some(r) = &role
        && !roles::exists(shared, r)
    {
        return Err(err("unknown_role", format!("il ruolo '{r}' non esiste (crealo con `agentmesh role add {r}`)")));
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
    };
    let mut text = format!("{} creato: {} (file: {})", t.id, t.title, t.paths.join(", "));
    // Chi ha il ruolo richiesto lo sa subito.
    let mut to = vec![];
    if let Some(r) = &t.role {
        text += &format!(", per il ruolo [{r}]");
        to = roles::holders(&st, r).into_iter().filter(|a| a != who.name()).collect();
    }
    record(&mut st, shared, who.name(), "new", &t, to, text)?;
    Ok(json!({"task": t}))
}

fn list(shared: &Shared) -> Value {
    let st = State::lock(shared);
    json!({"tasks": st.tasks.values().collect::<Vec<_>>()})
}

fn show(shared: &Shared, req: &Value) -> Res {
    let st = State::lock(shared);
    let t = get(&st, req)?;
    let worktree = t.branch.as_ref().map(|_| task::worktree_path(&shared.repo, &t.id).display().to_string());
    Ok(json!({"task": t, "worktree": worktree}))
}

/// Testo per l'assegnatario quando il task passa a running: tutto ciò che deve sapere.
fn assignment_text(shared: &Shared, t: &Task, agent: &str) -> String {
    let path = task::worktree_path(&shared.repo, &t.id);
    let mut s = format!(
        "{id} è tuo: {title}. Lavora solo nel worktree {path} (branch {branch}) e solo su: {paths}.",
        id = t.id,
        title = t.title,
        path = path.display(),
        branch = t.branch.as_deref().unwrap_or("?"),
        paths = t.paths.join(", ")
    );
    if !t.done_when.is_empty() {
        s += &format!(" Fatto quando: {}.", t.done_when);
    }
    s += &format!(
        " Committa nel worktree a nome dell'utente (nessun co-autore AI) con il trailer `AgentMesh-Agent: {agent}`. \
Alla fine `task done {id}`; se ti fermi `task block {id} \"motivo\"`.",
        id = t.id
    );
    s
}

fn claim(shared: &Arc<Shared>, who: &Who, req: &Value) -> Res {
    let agent = agent_of(who, "claim")?;
    // Modifiche non committate nel repository principale: lette prima del lock.
    let dirty = task::dirty_files(&shared.repo.root).map_err(git_err)?;
    let (claimed, base) = {
        let mut st = State::lock(shared);
        if st.draining {
            return Err(err("draining", "arresto in corso (stop --drain): niente nuovi claim"));
        }
        let mut t = get(&st, req)?;
        require_state(&t, &[OPEN], "claim")?;
        let open_deps: Vec<&str> = t
            .depends_on
            .iter()
            .filter(|d| task::parse_task_id(d).and_then(|n| st.tasks.get(&n)).is_none_or(|x| x.state != MERGED))
            .map(String::as_str)
            .collect();
        if !open_deps.is_empty() {
            return Err(err(
                "deps_open",
                format!("{} dipende da task non ancora integrati: {}", t.id, open_deps.join(", ")),
            ));
        }
        // Il vincolo cade se il ruolo è stato cancellato, per non bloccare il lavoro.
        let mine = st.agents.get(&agent).and_then(|a| a.role.as_deref());
        if let Some(r) = &t.role
            && mine != Some(r.as_str())
            && roles::exists(shared, r)
        {
            return Err(err(
                "role_required",
                format!(
                    "{} richiede il ruolo [{r}] (tu: {}): prendilo con mesh_role set {r} (regole in .agentmesh/roles/{r}.md) oppure lascialo a chi lo ha",
                    t.id,
                    mine.unwrap_or("nessuno")
                ),
            ));
        }
        if let Some(busy) =
            st.tasks.values().find(|x| x.assignee.as_deref() == Some(&agent) && LEASED.contains(&x.state.as_str()))
        {
            return Err(err(
                "agent_busy",
                format!("{agent} ha già {} ({}): un task attivo per agente", busy.id, busy.state),
            ));
        }
        let overlapping: Vec<String> = st
            .tasks
            .values()
            // Un resolve ha per costruzione gli stessi file del task che risolve.
            .filter(|x| x.id != t.id && t.resolves.as_ref() != Some(&x.id))
            .filter(|x| !x.is_terminal() && x.state != OPEN && task::paths_overlap(&x.paths, &t.paths))
            .map(|x| format!("{} ({})", x.id, x.state))
            .collect();
        if !overlapping.is_empty() {
            return Err(err(
                "paths_overlap",
                format!("i file di {} si sovrappongono a: {}", t.id, overlapping.join(", ")),
            ));
        }
        let in_scope: Vec<&str> =
            dirty.iter().filter(|f| t.paths.iter().any(|p| task::covers(p, f))).map(String::as_str).collect();
        if !in_scope.is_empty() {
            return Err(err(
                "dirty_paths",
                format!(
                    "modifiche non committate nel repository sui file del task: {}. Committale o mettile da parte, poi ripeti",
                    in_scope.join(", ")
                ),
            ));
        }
        let base = st
            .persisted
            .base
            .clone()
            .ok_or_else(|| err("no_base", "branch base sconosciuto: riavvia con un branch attivo"))?;
        t.state = CLAIMED.into();
        t.assignee = Some(agent.clone());
        t.reason = None;
        let text = format!("{} preso da {agent}", t.id);
        record(&mut st, shared, &agent, "claim", &t, vec![], text)?;
        (t, base)
    };
    let mut warnings = Vec::new();
    if !dirty.is_empty() {
        warnings
            .push(format!("modifiche non committate nel repository (non visibili agli agenti): {}", dirty.join(", ")));
    }
    start_running(shared, &agent, claimed, &base, warnings)
}

/// claimed/blocked -> running: prepara il worktree fuori dal lock e registra la transizione.
/// Se git fallisce, un claim torna `open` (nessuna lease senza worktree); un retry resta com'è.
/// Se l'agente ha un worker in agentmesh.toml, lo avvia dopo la transizione.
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
                    format!("{}: claim annullato ({m})", t.id),
                )?;
            }
            return Err(git_err(m));
        }
    };
    t.state = RUNNING.into();
    t.branch = Some(wt.branch);
    t.fork_point = Some(wt.fork_point);
    t.reason = None;
    let text = assignment_text(shared, &t, agent);
    // Firmato dal broker (è lui che prepara il worktree): l'agente non riceve i propri eventi.
    record(&mut st, shared, SYSTEM, "running", &t, vec![agent.to_string()], text)?;
    drop(st);
    warnings.extend(workers::start(shared, &t, agent));
    Ok(json!({"task": t, "worktree": wt.path.display().to_string(), "warnings": warnings}))
}

fn done(shared: &Shared, who: &Who, req: &Value) -> Res {
    let agent = agent_of(who, "done")?;
    let before = {
        let st = State::lock(shared);
        let t = get(&st, req)?;
        require_state(&t, &[RUNNING], "done")?;
        if t.assignee.as_deref() != Some(&agent) {
            return Err(err(
                "forbidden",
                format!("{} è di {}, non di {agent}", t.id, t.assignee.as_deref().unwrap_or("nessuno")),
            ));
        }
        t
    };
    let warnings = task::check_done(&shared.repo, &before, &crate::worker::deny_paths(&shared.repo))
        .map_err(|m| err("not_ready", m))?;
    let mut st = State::lock(shared);
    unchanged(&st, &before)?;
    let mut t = before;
    t.state = WAITING_REVIEW.into();
    let (to, who_reviews) = match &t.reviewer {
        Some(r) => (vec![r.clone()], format!("review richiesta a {r}")),
        None => (vec![], "serve un reviewer diverso da chi l'ha implementato".to_string()),
    };
    let text = format!(
        "{} pronto per la review ({}): {who_reviews}",
        t.id,
        warnings.first().map(String::as_str).unwrap_or("")
    );
    record(&mut st, shared, &agent, "done", &t, to, text)?;
    Ok(json!({"task": t, "warnings": warnings}))
}

fn block(shared: &Shared, who: &Who, req: &Value) -> Res {
    let reason = req["reason"].as_str().unwrap_or("").trim().to_string();
    if reason.is_empty() {
        return Err(err("bad_request", "indica il motivo del blocco"));
    }
    let mut st = State::lock(shared);
    let mut t = get(&st, req)?;
    require_state(&t, &[RUNNING], "block")?;
    let assignee = t.assignee.clone().unwrap_or_default();
    if let Who::Agent(a) = who
        && *a != assignee
    {
        return Err(err("forbidden", format!("{} è di {assignee}, non di {a}", t.id)));
    }
    // Un worker ancora vivo smette di scrivere nel worktree.
    workers::terminate(&st, &t.id).map_err(|m| err("worker_alive", m))?;
    t.state = BLOCKED.into();
    t.reason = Some(reason.clone());
    // Se blocca l'utente, l'assegnatario deve saperlo.
    let to = if matches!(who, Who::User) { vec![assignee.clone()] } else { vec![] };
    record(&mut st, shared, who.name(), "block", &t, to, format!("{} bloccato: {reason}", t.id))?;
    Ok(json!({"task": t}))
}

fn retry(shared: &Arc<Shared>, who: &Who, req: &Value) -> Res {
    let (before, base, assignee) = {
        let st = State::lock(shared);
        if st.draining {
            return Err(err("draining", "arresto in corso (stop --drain): niente retry"));
        }
        let t = get(&st, req)?;
        // Da claimed solo per riprendere un claim interrotto (per esempio da un crash).
        require_state(&t, &[BLOCKED, CLAIMED], "retry")?;
        let assignee = t.assignee.clone().unwrap_or_default();
        if let Who::Agent(a) = who
            && *a != assignee
        {
            return Err(err(
                "forbidden",
                format!("retry tiene lo stesso assegnatario ({assignee}): {a} deve aspettare un release"),
            ));
        }
        // Il worker precedente non deve sopravvivere a fianco del nuovo.
        workers::terminate(&st, &t.id).map_err(|m| err("worker_alive", m))?;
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
    // Modifiche ancora nel worktree: si mostrano a chi libera la lease.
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
                return Err(err("forbidden", format!("{} è di {assignee}, non di {a}", t.id)));
            }
            if t.state == RUNNING {
                return Err(err(
                    "bad_state",
                    format!("{} è running: prima `task block {} \"motivo\"`, poi release", t.id, t.id),
                ));
            }
            require_state(&t, &[BLOCKED], "release")?;
            vec![]
        }
        (Who::Agent(_), true) => return Err(err("forbidden", "release --force è riservato all'utente")),
        (Who::User, false) => {
            return Err(err("forbidden", "l'utente libera un task con release --force (l'agente con release)"));
        }
        (Who::User, true) => {
            require_state(&t, LEASED, "release --force")?;
            if st.sessions.contains_key(&assignee) && !confirmed {
                let mut m = format!("{assignee} è ancora connesso: confermi che si è fermato? Ripeti con --yes");
                if !dirty.is_empty() {
                    m += &format!(". Modifiche non committate nel worktree: {}", dirty.join(", "));
                }
                return Err(err("needs_confirmation", m));
            }
            workers::terminate(&st, &t.id).map_err(|m| err("worker_alive", m))?;
            vec![assignee.clone()]
        }
    };
    t.state = OPEN.into();
    t.assignee = None;
    let text = if force {
        format!("{} non è più di {assignee}: non scrivere più nel suo worktree (liberato dall'utente)", t.id)
    } else {
        format!("{} liberato da {assignee}: chiunque può prenderlo, riparte dal suo branch", t.id)
    };
    let action = if force { "release_force" } else { "release" };
    record(&mut st, shared, who.name(), action, &t, to, text)?;
    let warnings: Vec<String> = if dirty.is_empty() {
        vec![]
    } else {
        vec![format!("modifiche non committate rimaste nel worktree: {}", dirty.join(", "))]
    };
    Ok(json!({"task": t, "warnings": warnings}))
}

fn cancel(shared: &Shared, who: &Who, req: &Value) -> Res {
    if !matches!(who, Who::User) {
        return Err(err("forbidden", "cancel è riservato all'utente"));
    }
    let t = {
        let mut st = State::lock(shared);
        let mut t = get(&st, req)?;
        if t.is_terminal() {
            return Err(err("bad_state", format!("{} è già {}", t.id, t.state)));
        }
        workers::terminate(&st, &t.id).map_err(|m| err("worker_alive", m))?;
        let to: Vec<String> = t.assignee.iter().cloned().collect();
        t.state = CANCELLED.into();
        record(
            &mut st,
            shared,
            USER,
            "cancel",
            &t,
            to,
            format!("{} annullato dall'utente: fermati se ci stavi lavorando", t.id),
        )?;
        t
    };
    // La pulizia non tocca mai modifiche non committate; il branch resta.
    let warnings: Vec<String> = task::remove_worktree(&shared.repo, &t.id).err().into_iter().collect();
    Ok(json!({"task": t, "warnings": warnings}))
}

/// Task running, per stop e status.
pub(super) fn running(st: &State) -> Vec<Task> {
    st.tasks.values().filter(|t| t.state == RUNNING).cloned().collect()
}

/// `stop --force`: i task running passano a blocked, worktree e lease intatti.
pub(super) fn block_all_running(st: &mut State, shared: &Shared, reason: &str) -> Result<(), ApiError> {
    for mut t in running(st) {
        t.state = BLOCKED.into();
        t.reason = Some(reason.to_string());
        let to: Vec<String> = t.assignee.iter().cloned().collect();
        let text = format!("{} bloccato: {reason}. Riprendi con `task retry {}` quando il broker riparte", t.id, t.id);
        record(st, shared, USER, "block", &t, to, text)?;
    }
    Ok(())
}

/// Avviso di drain agli assegnatari dei task running.
pub(super) fn announce_drain(st: &mut State, shared: &Shared) -> Result<(), ApiError> {
    for t in running(st) {
        let to: Vec<String> = t.assignee.iter().cloned().collect();
        let text = format!(
            "stop richiesto: committa e chiudi {} con `task done {}` oppure `task block {} \"motivo\"`",
            t.id, t.id, t.id
        );
        record(st, shared, USER, "drain", &t, to, text)?;
    }
    Ok(())
}
