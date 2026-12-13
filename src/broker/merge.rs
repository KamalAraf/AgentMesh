//! Review e merge: verdetto del reviewer, `merge preview` cumulativo con task `resolve` sui
//! conflitti, `merge apply` fast-forward dopo la conferma dell'utente. Mai push.

use super::tasks::{get, record};
use super::{ApiError, Res, Shared, State, Who, err, workers};
use crate::merge::{self, Preview, Simulation, Step};
use crate::model::{SYSTEM, USER};
use crate::task::{self, APPROVED, MERGED, OPEN, RUNNING, Task, WAITING_REVIEW};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) fn handle(shared: &Arc<Shared>, req: &Value) -> Res {
    let res = match req["action"].as_str().unwrap_or("") {
        "preview" => preview(shared),
        "apply" => apply(shared, req),
        other => Err(err("bad_request", format!("azione sconosciuta: '{other}' (preview o apply)"))),
    };
    // Un preview crea task resolve, un apply sblocca dipendenze: lavoro per i worker auto_start.
    if res.is_ok() {
        workers::auto_claim(shared);
    }
    res
}

fn git_err(m: String) -> ApiError {
    err("git_error", m)
}

/// Verdetto su un task in review: `approve` -> approved, `changes` -> di nuovo running.
pub(super) fn review(shared: &Arc<Shared>, who: &Who, req: &Value) -> Res {
    let verdict = req["verdict"].as_str().unwrap_or("");
    if !matches!(verdict, "approve" | "changes") {
        return Err(err("bad_request", "verdetto: approve oppure changes"));
    }
    let note = req["note"].as_str().unwrap_or("").trim().to_string();
    if note.is_empty() {
        return Err(err("bad_request", "serve una nota: cosa hai controllato e quali test hai eseguito"));
    }
    let mut st = State::lock(shared);
    let mut t = get(&st, req)?;
    if t.state != WAITING_REVIEW {
        return Err(err("bad_state", format!("review non ammessa: {} è {}", t.id, t.state)));
    }
    let assignee = t.assignee.clone().unwrap_or_default();
    if let Who::Agent(a) = who {
        if *a == assignee {
            return Err(err("forbidden", "il reviewer deve essere diverso da chi ha implementato il task"));
        }
        match &t.reviewer {
            // Il primo agente che fa review diventa il reviewer; gli altri sono rifiutati.
            None => t.reviewer = Some(a.clone()),
            Some(r) if r != a => return Err(err("forbidden", format!("il reviewer di {} è {r}", t.id))),
            Some(_) => {}
        }
    } else if t.reviewer.is_none() {
        t.reviewer = Some(USER.into());
    }
    let (state, verb) = if verdict == "approve" { (APPROVED, "approvato") } else { (RUNNING, "da rivedere") };
    t.state = state.into();
    let text = format!("{} {verb} da {}: {note}", t.id, who.name());
    record(&mut st, shared, who.name(), "review", &t, vec![assignee.clone()], text)?;
    drop(st);
    // Modifiche richieste a un agente headless: il suo worker riparte con la nota nel prompt.
    let warnings: Vec<String> =
        if t.state == RUNNING { workers::start(shared, &t, &assignee).into_iter().collect() } else { vec![] };
    Ok(json!({"task": t, "warnings": warnings}))
}

/// Il task da unire al posto di `t`: il suo resolve approvato, se c'è.
// Vive per una sola pianificazione di pochi task: la dimensione non conta.
#[allow(clippy::large_enum_variant)]
enum Slot {
    Ready(Task),
    /// Un resolve esiste ma non è ancora approvato.
    Waiting(String),
}

fn plan(st: &State) -> Result<Vec<(Task, Slot)>, ApiError> {
    let approved: BTreeMap<u64, &Task> =
        st.tasks.iter().filter(|(_, t)| t.state == APPROVED && t.resolves.is_none()).map(|(n, t)| (*n, t)).collect();
    let deps = approved
        .iter()
        .map(|(n, t)| (*n, t.depends_on.iter().filter_map(|d| task::parse_task_id(d)).collect()))
        .collect();
    let order = merge::order(&deps).map_err(|m| err("bad_state", m))?;
    Ok(order
        .into_iter()
        .map(|n| {
            let t = approved[&n].clone();
            let resolve = st.tasks.values().find(|r| r.resolves.as_ref() == Some(&t.id) && !r.is_terminal());
            let slot = match resolve {
                Some(r) if r.state == APPROVED => Slot::Ready(r.clone()),
                Some(r) => Slot::Waiting(r.id.clone()),
                None => Slot::Ready(t.clone()),
            };
            (t, slot)
        })
        .collect())
}

fn merge_message(t: &Task) -> String {
    let what = match &t.resolves {
        Some(orig) => format!("{} (risolve {orig})", t.id),
        None => t.id.clone(),
    };
    format!(
        "mesh: merge {what}: {}\n\nAgentMesh-Task: {}\nReviewed-by: {}",
        t.title,
        t.id,
        t.reviewer.as_deref().unwrap_or(USER)
    )
}

fn preview(shared: &Shared) -> Res {
    let root = shared.repo.root.clone();
    // Primo passo sempre: nessun preview precedente resta applicabile.
    let (plan, base) = {
        let mut st = State::lock(shared);
        merge::delete_preview(&root);
        st.persisted.preview = None;
        st.save_snapshot(&shared.repo);
        let base = st.persisted.base.clone().ok_or_else(|| err("no_base", "branch base sconosciuto"))?;
        (plan(&st)?, base)
    };
    if plan.is_empty() {
        return Ok(json!({"clean": true, "steps": [], "message": "nessun task approvato da unire"}));
    }
    merge::require_identity(&root).map_err(|m| err("no_identity", m))?;
    let base_commit = merge::rev_parse(&root, &base).map_err(git_err)?;

    // Si simula fino al primo task che aspetta ancora il suo resolve.
    let waiting = plan.iter().position(|(_, s)| matches!(s, Slot::Waiting(_)));
    let ready: Vec<&Task> = plan[..waiting.unwrap_or(plan.len())]
        .iter()
        .map(|(_, s)| match s {
            Slot::Ready(t) => t,
            Slot::Waiting(_) => unreachable!(),
        })
        .collect();
    let steps: Vec<Step> = ready
        .iter()
        .map(|t| Step { task: t.id.clone(), branch: t.branch.clone().unwrap_or_default(), message: merge_message(t) })
        .collect();
    let ids: Vec<String> = steps.iter().map(|s| s.task.clone()).collect();

    match merge::simulate(&root, &base_commit, &steps).map_err(git_err)? {
        Simulation::Clean { head, heads } => {
            if let Some(i) = waiting {
                let (t, Slot::Waiting(r)) = &plan[i] else { unreachable!() };
                return Ok(json!({
                    "clean": false,
                    "steps": ids,
                    "waiting": {"task": t.id, "resolve": r},
                    "message": format!("{} aspetta l'approvazione di {r}: nessun preview applicabile", t.id),
                }));
            }
            merge::set_preview(&root, &head).map_err(git_err)?;
            let preview = Preview {
                base,
                base_commit,
                head: head.clone(),
                steps: steps.iter().zip(heads).map(|(s, h)| (s.task.clone(), s.branch.clone(), h)).collect(),
            };
            let mut st = State::lock(shared);
            st.persisted.preview = Some(preview);
            st.save_snapshot(&shared.repo);
            Ok(json!({"clean": true, "steps": ids, "head": head, "ref": merge::PREVIEW_REF}))
        }
        Simulation::Conflict { index, parent, files } => {
            let (original, _) = &plan[index];
            let before = ids[..index].to_vec();
            let resolve = create_resolve(shared, original, &parent, &files)?;
            Ok(json!({
                "clean": false,
                "steps": before,
                "conflict": {"task": original.id, "files": files, "resolve": resolve},
                "message": format!(
                    "{} va in conflitto con i task già integrati ({}) su: {}. Creato {resolve} per risolverlo",
                    original.id,
                    if before.is_empty() { "nessuno: conflitto con la base".to_string() } else { before.join(", ") },
                    files.join(", ")
                ),
            }))
        }
    }
}

/// Fissa l'ultimo commit pulito in `mesh/resolve-<task>` e crea il task che risolve il conflitto.
fn create_resolve(shared: &Shared, original: &Task, parent: &str, files: &[String]) -> Result<String, ApiError> {
    let branch = format!("mesh/resolve-{}", original.id);
    crate::repo::git(&shared.repo.root, &["branch", "-f", &branch, parent]).map_err(git_err)?;
    let mut st = State::lock(shared);
    let num = st.tasks.keys().next_back().copied().unwrap_or(0) + 1;
    let t = Task {
        id: task::task_id(num),
        title: format!("Risolvi i conflitti di {} con i task già integrati", original.id),
        done_when: format!(
            "{} unito in questo branch senza conflitti, con i test verdi",
            task::branch_name(&original.id)
        ),
        paths: original.paths.clone(),
        depends_on: vec![],
        state: OPEN.into(),
        created_by: SYSTEM.into(),
        assignee: None,
        reviewer: None,
        role: original.role.clone(),
        branch: Some(branch.clone()),
        fork_point: Some(parent.to_string()),
        resolves: Some(original.id.clone()),
        reason: None,
    };
    let text = format!(
        "{id} creato: nel suo worktree esegui `git merge {orig_branch}`, risolvi i conflitti ({files}) e committa; poi task done {id}",
        id = t.id,
        orig_branch = task::branch_name(&original.id),
        files = files.join(", ")
    );
    // L'autore del task originale è il candidato naturale per risolvere.
    let to: Vec<String> = original.assignee.iter().cloned().collect();
    record(&mut st, shared, SYSTEM, "new", &t, to, text)?;
    Ok(t.id)
}

fn apply(shared: &Shared, req: &Value) -> Res {
    let root = shared.repo.root.clone();
    let p = State::lock(shared)
        .persisted
        .preview
        .clone()
        .ok_or_else(|| err("no_preview", "nessun preview applicabile: esegui prima merge preview"))?;
    if req["confirm"] != Value::Bool(true) {
        let ids: Vec<&str> = p.steps.iter().map(|(id, _, _)| id.as_str()).collect();
        return Err(err(
            "needs_confirmation",
            format!("applico su {} il preview {} con {}?", p.base, &p.head[..p.head.len().min(10)], ids.join(", ")),
        ));
    }
    let stale = |why: String| err("stale_preview", format!("{why}: ripeti merge preview"));
    if crate::repo::current_branch(&root).as_deref() != Some(p.base.as_str()) {
        return Err(err("wrong_branch", format!("il repository deve essere sul branch base {}", p.base)));
    }
    let dirty = task::dirty_files(&root).map_err(git_err)?;
    if !dirty.is_empty() {
        return Err(err(
            "dirty_tree",
            format!("modifiche non committate: {}. Committale o mettile da parte", dirty.join(", ")),
        ));
    }
    if merge::rev_parse(&root, &p.base).map_err(git_err)? != p.base_commit {
        return Err(stale(format!("{} è avanzato dopo il preview", p.base)));
    }
    if merge::rev_parse(&root, merge::PREVIEW_REF).ok().as_deref() != Some(p.head.as_str()) {
        return Err(stale(format!("{} non corrisponde al preview registrato", merge::PREVIEW_REF)));
    }
    for (id, branch, head) in &p.steps {
        if merge::rev_parse(&root, branch).map_err(git_err)? != *head {
            return Err(stale(format!("il branch di {id} è cambiato dopo il preview")));
        }
    }
    {
        let st = State::lock(shared);
        for (id, _, _) in &p.steps {
            if get(&st, &json!({"task": id}))?.state != APPROVED {
                return Err(stale(format!("{id} non è più approvato")));
            }
        }
    }
    crate::repo::git(&root, &["merge", "--ff-only", merge::PREVIEW_REF]).map_err(git_err)?;

    let mut merged = Vec::new();
    {
        let mut st = State::lock(shared);
        for (id, _, _) in &p.steps {
            let mut t = get(&st, &json!({"task": id}))?;
            let resolved = t.resolves.clone();
            t.state = MERGED.into();
            record(&mut st, shared, USER, "merged", &t, vec![], format!("{} integrato in {}", t.id, p.base))?;
            merged.push(t.id.clone());
            if let Some(orig) = resolved {
                let mut o = get(&st, &json!({"task": orig}))?;
                o.state = MERGED.into();
                let text = format!("{} integrato in {} tramite {}", o.id, p.base, t.id);
                record(&mut st, shared, USER, "merged", &o, vec![], text)?;
                merged.push(o.id.clone());
            }
        }
        st.persisted.preview = None;
        st.save_snapshot(&shared.repo);
    }
    merge::delete_preview(&root);
    // Pulizia: solo worktree senza modifiche non committate; i branch restano.
    let warnings: Vec<String> = merged.iter().filter_map(|id| task::remove_worktree(&shared.repo, id).err()).collect();
    Ok(json!({"merged": merged, "head": p.head, "warnings": warnings}))
}
