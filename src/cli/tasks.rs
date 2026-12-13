//! `task <azione>`: crea, elenca e porta avanti i task. Con `--agent <id>` si agisce come
//! quell'agente. La stessa sintassi vale in chat con `/task ...` (sempre come utente).

use super::{Args, Fail, as_who};
use crate::chat;
use crate::client::Client;
use crate::repo::Repo;
use serde_json::{Value, json};

pub(super) fn run(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let (action, req) = request(a)?;
    let v = as_who(repo, a.get("agent"))?.call(req)?;
    if a.has("json") {
        println!("{v}");
    } else {
        print_result(&action, &v);
    }
    Ok(())
}

/// `/task ...` dalla chat, sulla connessione dell'utente.
pub(super) fn from_chat(a: &Args, c: &mut Client) -> Result<(), Fail> {
    let (action, req) = request(a)?;
    print_result(&action, &c.call(req)?);
    Ok(())
}

fn request(a: &Args) -> Result<(String, Value), Fail> {
    let Some(action) = a.pos.first().cloned() else {
        return Err(Fail::Usage(
            "task: manca l'azione (new, list, show, claim, done, block, retry, release, spawn, cancel)".into(),
        ));
    };
    let rest = &a.pos[1..];
    let id = || rest.first().cloned().ok_or_else(|| Fail::Usage(format!("task {action}: manca l'id del task")));
    let mut req = json!({"op": "task", "action": action});
    match action.as_str() {
        "new" => {
            if rest.is_empty() {
                return Err(Fail::Usage("task new: manca il titolo".into()));
            }
            req["title"] = json!(rest.join(" "));
            req["paths"] = json!(a.get("paths").ok_or_else(|| Fail::Usage("task new: manca --paths a,b".into()))?);
            for (flag, key) in
                [("depends", "depends_on"), ("done-when", "done_when"), ("reviewer", "reviewer"), ("role", "role")]
            {
                if let Some(v) = a.get(flag) {
                    req[key] = json!(v);
                }
            }
        }
        "list" => {}
        "show" | "claim" | "done" | "retry" | "cancel" => req["task"] = json!(id()?),
        "block" => {
            req["task"] = json!(id()?);
            req["reason"] = json!(rest[1..].join(" "));
        }
        "release" => {
            req["task"] = json!(id()?);
            req["force"] = json!(a.has("force"));
            req["confirm"] = json!(a.has("yes"));
        }
        "spawn" => {
            req["task"] = json!(id()?);
            for (flag, key) in [("to", "provider"), ("note", "note")] {
                if let Some(v) = a.get(flag) {
                    req[key] = json!(v);
                }
            }
            req["confirm"] = json!(a.has("yes"));
        }
        other => return Err(Fail::Usage(format!("task: azione sconosciuta '{other}'"))),
    }
    Ok((action, req))
}

fn print_result(action: &str, v: &Value) {
    match action {
        "list" => {
            let tasks = v["tasks"].as_array().cloned().unwrap_or_default();
            if tasks.is_empty() {
                println!("nessun task");
            }
            for t in &tasks {
                println!("{}", chat::task_line(t));
            }
        }
        "show" => println!("{}", chat::task_card(&v["task"])),
        _ => println!("{}", chat::task_line(&v["task"])),
    }
    if let Some(a) = v["agent"].as_str() {
        println!("  affidato a {a} (headless, in chat con questo id)");
    }
    if let Some(w) = v["worktree"].as_str() {
        println!("  worktree:  {w}");
    }
    for w in v["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        eprintln!("avviso: {w}");
    }
}
