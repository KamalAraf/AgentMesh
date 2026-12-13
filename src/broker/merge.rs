//! Review and merge: the reviewer's verdict, a cumulative `merge preview` with `resolve` tasks on
//! conflicts, a fast-forward `merge apply` after the user's confirmation. Never push.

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
        other => Err(err("bad_request", format!("unknown action: '{other}' (preview or apply)"))),
    };
    // A preview creates resolve tasks, an apply unblocks dependencies: work for the auto_start workers.
    if res.is_ok() {
        workers::auto_claim(shared);
    }
    res
}

fn git_err(m: String) -> ApiError {
    err("git_error", m)
}

/// Verdict on a task in review: `approve` -> approved, `changes` -> running again.
pub(super) fn review(shared: &Arc<Shared>, who: &Who, req: &Value) -> Res {
    let verdict = req["verdict"].as_str().unwrap_or("");
    if !matches!(verdict, "approve" | "changes") {
        return Err(err("bad_request", "verdict: approve or changes"));
    }
    let note = req["note"].as_str().unwrap_or("").trim().to_string();
    if note.is_empty() {
        return Err(err("bad_request", "a note is required: what you checked and which tests you ran"));
    }
    let mut st = State::lock(shared);
    let mut t = get(&st, req)?;
    if t.state != WAITING_REVIEW {
        return Err(err("bad_state", format!("review not allowed: {} is {}", t.id, t.state)));
    }
    let assignee = t.assignee.clone().unwrap_or_default();
    if let Who::Agent(a) = who {
        if *a == assignee {
            return Err(err("forbidden", "the reviewer must be different from whoever implemented the task"));
        }
        match &t.reviewer {
            // The first agent that reviews becomes the reviewer; the others are rejected.
            None => t.reviewer = Some(a.clone()),
            Some(r) if r != a => return Err(err("forbidden", format!("the reviewer of {} is {r}", t.id))),
            Some(_) => {}
        }
    } else if t.reviewer.is_none() {
        t.reviewer = Some(USER.into());
    }
    let (state, verb) = if verdict == "approve" { (APPROVED, "approved") } else { (RUNNING, "needs changes") };
    t.state = state.into();
    let text = format!("{} {verb} by {}: {note}", t.id, who.name());
    record(&mut st, shared, who.name(), "review", &t, vec![assignee.clone()], text)?;
    drop(st);
    // Changes requested from a headless agent: its worker restarts with the note in the prompt.
    let warnings: Vec<String> =
        if t.state == RUNNING { workers::start(shared, &t, &assignee).into_iter().collect() } else { vec![] };
    Ok(json!({"task": t, "warnings": warnings}))
}

/// The task to merge in place of `t`: its approved resolve, if there is one.
// Lives for a single plan of a few tasks: size does not matter.
#[allow(clippy::large_enum_variant)]
enum Slot {
    Ready(Task),
    /// A resolve exists but is not approved yet.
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
        Some(orig) => format!("{} (resolves {orig})", t.id),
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
    // Always the first step: no previous preview stays applicable.
    let (plan, base) = {
        let mut st = State::lock(shared);
        merge::delete_preview(&root);
        st.persisted.preview = None;
        st.save_snapshot(&shared.repo);
        let base = st.persisted.base.clone().ok_or_else(|| err("no_base", "unknown base branch"))?;
        (plan(&st)?, base)
    };
    if plan.is_empty() {
        return Ok(json!({"clean": true, "steps": [], "message": "no approved task to merge"}));
    }
    merge::require_identity(&root).map_err(|m| err("no_identity", m))?;
    let base_commit = merge::rev_parse(&root, &base).map_err(git_err)?;

    // Simulate up to the first task that is still waiting for its resolve.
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
                    "message": format!("{} is waiting for the approval of {r}: no applicable preview", t.id),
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
                    "{} conflicts with the already merged tasks ({}) on: {}. Created {resolve} to resolve it",
                    original.id,
                    if before.is_empty() { "none: conflict with the base".to_string() } else { before.join(", ") },
                    files.join(", ")
                ),
            }))
        }
    }
}

/// Pins the last clean commit in `mesh/resolve-<task>` and creates the task that resolves the conflict.
fn create_resolve(shared: &Shared, original: &Task, parent: &str, files: &[String]) -> Result<String, ApiError> {
    let branch = format!("mesh/resolve-{}", original.id);
    crate::repo::git(&shared.repo.root, &["branch", "-f", &branch, parent]).map_err(git_err)?;
    let mut st = State::lock(shared);
    let num = st.tasks.keys().next_back().copied().unwrap_or(0) + 1;
    let t = Task {
        id: task::task_id(num),
        title: format!("Resolve the conflicts of {} with the already merged tasks", original.id),
        done_when: format!(
            "{} merged into this branch without conflicts, with passing tests",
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
        "{id} created: in its worktree run `git merge {orig_branch}`, resolve the conflicts ({files}) and commit; then task done {id}",
        id = t.id,
        orig_branch = task::branch_name(&original.id),
        files = files.join(", ")
    );
    // The author of the original task is the natural candidate to resolve it.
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
        .ok_or_else(|| err("no_preview", "no applicable preview: run merge preview first"))?;
    if req["confirm"] != Value::Bool(true) {
        let ids: Vec<&str> = p.steps.iter().map(|(id, _, _)| id.as_str()).collect();
        return Err(err(
            "needs_confirmation",
            format!("apply to {} the preview {} with {}?", p.base, &p.head[..p.head.len().min(10)], ids.join(", ")),
        ));
    }
    let stale = |why: String| err("stale_preview", format!("{why}: run merge preview again"));
    if crate::repo::current_branch(&root).as_deref() != Some(p.base.as_str()) {
        return Err(err("wrong_branch", format!("the repository must be on the base branch {}", p.base)));
    }
    let dirty = task::dirty_files(&root).map_err(git_err)?;
    if !dirty.is_empty() {
        return Err(err("dirty_tree", format!("uncommitted changes: {}. Commit or stash them", dirty.join(", "))));
    }
    if merge::rev_parse(&root, &p.base).map_err(git_err)? != p.base_commit {
        return Err(stale(format!("{} moved ahead after the preview", p.base)));
    }
    if merge::rev_parse(&root, merge::PREVIEW_REF).ok().as_deref() != Some(p.head.as_str()) {
        return Err(stale(format!("{} does not match the recorded preview", merge::PREVIEW_REF)));
    }
    for (id, branch, head) in &p.steps {
        if merge::rev_parse(&root, branch).map_err(git_err)? != *head {
            return Err(stale(format!("the branch of {id} changed after the preview")));
        }
    }
    {
        let st = State::lock(shared);
        for (id, _, _) in &p.steps {
            if get(&st, &json!({"task": id}))?.state != APPROVED {
                return Err(stale(format!("{id} is no longer approved")));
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
            record(&mut st, shared, USER, "merged", &t, vec![], format!("{} merged into {}", t.id, p.base))?;
            merged.push(t.id.clone());
            if let Some(orig) = resolved {
                let mut o = get(&st, &json!({"task": orig}))?;
                o.state = MERGED.into();
                let text = format!("{} merged into {} via {}", o.id, p.base, t.id);
                record(&mut st, shared, USER, "merged", &o, vec![], text)?;
                merged.push(o.id.clone());
            }
        }
        st.persisted.preview = None;
        st.save_snapshot(&shared.repo);
    }
    merge::delete_preview(&root);
    // Cleanup: only worktrees without uncommitted changes; branches stay.
    let warnings: Vec<String> = merged.iter().filter_map(|id| task::remove_worktree(&shared.repo, id).err()).collect();
    Ok(json!({"merged": merged, "head": p.head, "warnings": warnings}))
}
