//! Review and merge: the reviewer's verdict, a cumulative `merge preview` with `resolve` tasks on
//! conflicts, a fast-forward `merge apply` after the user's confirmation. Never push.

use super::tasks::{branch_moved, get, record};
use super::{ApiError, Res, Shared, State, Who, err, workers};
use crate::merge::{self, Preview, Simulation, Step};
use crate::model::{SYSTEM, USER};
use crate::task::{self, APPROVED, BLOCKED, LEASED, MERGED, OPEN, RUNNING, Task, WAITING_REVIEW};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

pub(super) fn handle(shared: &Arc<Shared>, req: &Value) -> Res {
    let res = match req["action"].as_str().unwrap_or("") {
        "preview" => preview(shared),
        "apply" => apply(shared, req),
        "drop" => drop_resolve(shared, req),
        other => Err(err("bad_request", format!("unknown action: '{other}' (preview, apply or drop)"))),
    };
    // A preview creates resolve tasks, an apply unblocks dependencies: work for the auto_start workers.
    if res.is_ok() {
        workers::auto_claim(shared);
    }
    res
}

fn drop_resolve(shared: &Shared, req: &Value) -> Res {
    let (resolve, original, branch) = {
        let mut st = State::lock(shared);
        let mut resolve = get(&st, req)?;
        let Some(original_id) = resolve.resolves.clone() else {
            return Err(err("bad_request", format!("{} is not a resolve task", resolve.id)));
        };
        if resolve.is_terminal() {
            return Err(err("bad_state", format!("{} is already {}", resolve.id, resolve.state)));
        }
        let original = get(&st, &json!({"task": original_id}))?;
        workers::terminate(shared, &mut st, &resolve.id).map_err(|m| err("worker_alive", m))?;

        resolve.state = task::CANCELLED.into();
        let to: Vec<String> = resolve.assignee.iter().cloned().collect();
        record(&mut st, shared, USER, "cancel", &resolve, to, format!("{} dropped by the user", resolve.id))?;
        let notify: Vec<String> = original.assignee.iter().cloned().collect();
        st.append(shared, "system", SYSTEM, |e| {
            e.room = Some(original.id.clone());
            e.to = notify;
            e.body = json!({"text": format!(
                "{} was dropped by the user; {} can be previewed again with `agentmesh merge preview`",
                resolve.id, original.id
            )});
        })
        .map_err(super::io_err)?;

        st.persisted.preview = None;
        st.save_snapshot(&shared.repo);
        let branch = format!("mesh/resolve-{}", original.id);
        (resolve.clone(), original, branch)
    };

    let root = &shared.repo.root;
    merge::delete_preview(root);
    let mut warnings = Vec::new();
    if let Some(path) = worktree_of(root, &branch) {
        warnings.push(format!("kept {branch}: it is checked out in worktree {path}"));
    } else {
        let exists = crate::repo::git(root, &["branch", "--list", &branch]).map_err(git_err)?;
        if !exists.is_empty() {
            crate::repo::git(root, &["branch", "-D", &branch]).map_err(git_err)?;
        }
    }
    Ok(json!({
        "task": resolve,
        "message": format!("dropped {}; {} is available to preview again", resolve.id, original.id),
        "warnings": warnings,
    }))
}

/// The worktree where `branch` is checked out, if any.
fn worktree_of(root: &std::path::Path, branch: &str) -> Option<String> {
    let list = crate::repo::git(root, &["worktree", "list", "--porcelain"]).ok()?;
    let mut current = None;
    for line in list.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            current = Some(path.to_string());
        } else if line == format!("branch refs/heads/{branch}") {
            return current;
        }
    }
    None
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
    let busy = (verdict == "changes")
        .then(|| {
            st.tasks.values().find(|other| {
                other.id != t.id
                    && other.assignee.as_deref() == Some(&assignee)
                    && LEASED.contains(&other.state.as_str())
            })
        })
        .flatten()
        .cloned();
    let (state, verb) = if verdict == "approve" {
        (APPROVED, "approved")
    } else if busy.is_some() {
        // One running task per agent: it waits blocked, `retry` resumes it.
        t.reason = Some(format!("changes requested: {note}"));
        (BLOCKED, "needs changes")
    } else {
        (RUNNING, "needs changes")
    };
    t.state = state.into();
    if t.state != APPROVED {
        t.head = None;
    }
    let text = format!("{} {verb} by {}: {note}", t.id, who.name());
    record(&mut st, shared, who.name(), "review", &t, vec![assignee.clone()], text)?;
    if let Some(busy) = &busy {
        st.append(shared, "system", SYSTEM, |e| {
            e.room = Some(t.id.clone());
            e.to = vec![assignee.clone()];
            e.body = json!({"text": format!(
                "{id} needs changes: {note}. Finish {} first, then retry {id}.",
                busy.id,
                id = t.id
            )});
        })
        .map_err(super::io_err)?;
    }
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
    /// A resolve exists but cannot replace the original yet.
    Waiting {
        resolve: String,
        reason: String,
    },
}

fn plan(st: &State, root: &Path) -> Result<Vec<(Task, Slot)>, ApiError> {
    let approved: BTreeMap<u64, &Task> =
        st.tasks.iter().filter(|(_, t)| t.state == APPROVED && t.resolves.is_none()).map(|(n, t)| (*n, t)).collect();
    let deps = approved
        .iter()
        .map(|(n, t)| (*n, t.depends_on.iter().filter_map(|d| task::parse_task_id(d)).collect()))
        .collect();
    let order = merge::order(&deps).map_err(|m| err("bad_state", m))?;
    let plan = order
        .into_iter()
        .map(|n| -> Result<(Task, Slot), ApiError> {
            let t = approved[&n].clone();
            let resolve = st.tasks.values().find(|r| r.resolves.as_ref() == Some(&t.id) && !r.is_terminal());
            let slot = match resolve {
                Some(r) if r.state == APPROVED => {
                    let original_branch = t.branch.as_deref().unwrap_or_default();
                    let resolve_branch = r.branch.as_deref().unwrap_or_default();
                    match is_ancestor(root, &merge_rev(&t), &merge_rev(r)) {
                        Ok(true) => Slot::Ready(r.clone()),
                        Ok(false) => Slot::Waiting {
                            resolve: r.id.clone(),
                            reason: format!(
                                "{} is not an ancestor of {}; the resolve branch must contain the original task tip",
                                original_branch, resolve_branch
                            ),
                        },
                        Err(m) => return Err(git_err(m)),
                    }
                }
                Some(r) => Slot::Waiting { resolve: r.id.clone(), reason: format!("{} is waiting for approval", r.id) },
                None => Slot::Ready(t.clone()),
            };
            if let Slot::Ready(r) = &slot
                && branch_moved(root, r) == Some(true)
            {
                return Err(err("bad_state", format!("{}: branch moved after task done: run task done again", r.id)));
            }
            Ok((t, slot))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(plan)
}

/// The commit to merge for `t`: the one `task done` checked (the branch for tasks done before it was recorded).
fn merge_rev(t: &Task) -> String {
    t.head.clone().or_else(|| t.branch.clone()).unwrap_or_default()
}

fn is_ancestor(root: &Path, ancestor: &str, descendant: &str) -> Result<bool, String> {
    let out = Command::new("git")
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .current_dir(root)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(format!("git merge-base --is-ancestor: {}", String::from_utf8_lossy(&out.stderr).trim())),
    }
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
        (plan(&st, &root)?, base)
    };
    if plan.is_empty() {
        return Ok(json!({"clean": true, "steps": [], "message": "no approved task to merge"}));
    }
    merge::require_identity(&root).map_err(|m| err("no_identity", m))?;
    let base_commit = merge::rev_parse(&root, &base).map_err(git_err)?;

    let ready: Vec<(&Task, &Task)> = plan
        .iter()
        .filter_map(|(original, slot)| match slot {
            Slot::Ready(t) => Some((original, t)),
            Slot::Waiting { .. } => None,
        })
        .collect();
    let skipped: Vec<Value> = plan
        .iter()
        .filter_map(|(t, slot)| match slot {
            Slot::Waiting { resolve, reason } => Some(json!({
                "task": t.id,
                "resolve": resolve,
                "reason": reason,
            })),
            Slot::Ready(_) => None,
        })
        .collect();
    if ready.is_empty() {
        let first = &skipped[0];
        return Ok(json!({
            "clean": false,
            "steps": [],
            "waiting": {"task": first["task"], "resolve": first["resolve"]},
            "skipped": skipped,
            "message": format!("{} is waiting for its resolve: no approved task is ready to preview", first["task"]),
        }));
    }
    let steps: Vec<Step> = ready
        .iter()
        .map(|(_, t)| Step {
            task: t.id.clone(),
            branch: t.branch.clone().unwrap_or_default(),
            head: merge_rev(t),
            message: merge_message(t),
        })
        .collect();
    let ids: Vec<String> = steps.iter().map(|s| s.task.clone()).collect();

    match merge::simulate(&root, &base_commit, &steps).map_err(git_err)? {
        Simulation::Clean { head, heads } => {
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
            Ok(json!({"clean": true, "steps": ids, "skipped": skipped, "head": head, "ref": merge::PREVIEW_REF}))
        }
        Simulation::Conflict { index, parent, files } => {
            let (original, _) = ready[index];
            let before = ids[..index].to_vec();
            let resolve = create_resolve(shared, original, &parent, &files)?;
            Ok(json!({
                "clean": false,
                "steps": before,
                "skipped": skipped,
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
    if let Err(m) = crate::repo::git(&shared.repo.root, &["branch", "-f", &branch, parent]) {
        if let Some(path) = worktree_of(&shared.repo.root, &branch) {
            return Err(git_err(format!(
                "branch {branch} is checked out in worktree {path}; remove it with `git worktree remove \"{path}\"` (or run `git worktree prune` if it is stale), then retry"
            )));
        }
        return Err(git_err(m));
    }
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
        head: None,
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
    let mut skipped = Vec::new();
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
                if o.state == task::CANCELLED {
                    skipped.push(format!("{} stayed cancelled when resolved by {}", o.id, t.id));
                } else {
                    o.state = MERGED.into();
                    let text = format!("{} merged into {} via {}", o.id, p.base, t.id);
                    record(&mut st, shared, USER, "merged", &o, vec![], text)?;
                    merged.push(o.id.clone());
                }
            }
        }
        st.persisted.preview = None;
        st.save_snapshot(&shared.repo);
    }
    merge::delete_preview(&root);
    // Cleanup: only worktrees without uncommitted changes; branches stay.
    let mut warnings: Vec<String> =
        merged.iter().filter_map(|id| task::remove_worktree(&shared.repo, id).err()).collect();
    warnings.extend(skipped);
    Ok(json!({"merged": merged, "head": p.head, "warnings": warnings}))
}
