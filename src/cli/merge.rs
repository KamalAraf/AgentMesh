//! `review <task> approve|changes <nota>` e `merge preview|apply`.

use super::{Args, Fail, as_who, user};
use crate::client::{Client, ClientError};
use crate::repo::Repo;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

pub(super) fn review_request(a: &Args) -> Result<Value, Fail> {
    let [task, verdict, note @ ..] = a.pos.as_slice() else {
        return Err(Fail::Usage("review <task> approve|changes <nota>".into()));
    };
    Ok(json!({"op": "review", "task": task, "verdict": verdict, "note": note.join(" ")}))
}

pub(super) fn review(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let v = as_who(repo, a.get("agent"))?.call(review_request(a)?)?;
    print(&v, a.has("json"));
    Ok(())
}

pub(super) fn merge_request(a: &Args) -> Result<Value, Fail> {
    match a.pos.first().map(String::as_str) {
        Some(action @ ("preview" | "apply")) => Ok(json!({"op": "merge", "action": action, "confirm": a.has("yes")})),
        _ => Err(Fail::Usage("merge preview|apply [--yes]".into())),
    }
}

/// `merge apply` senza `--yes` mostra cosa verrà applicato e chiede conferma.
pub(super) fn merge(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let mut c = user(repo)?;
    let mut req = merge_request(a)?;
    let v = match c.call(req.clone()) {
        Err(ClientError::Api { code, message }) if code == "needs_confirmation" => {
            print!("{message} [s/N] ");
            let _ = std::io::stdout().flush();
            let mut answer = String::new();
            std::io::stdin().lock().read_line(&mut answer).map_err(|e| Fail::Other(e.to_string()))?;
            if !matches!(answer.trim(), "s" | "S" | "si" | "sì" | "y" | "yes") {
                println!("annullato");
                return Ok(());
            }
            req["confirm"] = json!(true);
            c.call(req)?
        }
        other => other?,
    };
    print(&v, a.has("json"));
    Ok(())
}

/// Dalla chat: stessa sintassi; la conferma di apply si dà con --yes.
pub(super) fn from_chat(name: &str, a: &Args, c: &mut Client) -> Result<(), Fail> {
    let req = if name == "review" { review_request(a)? } else { merge_request(a)? };
    print(&c.call(req)?, false);
    Ok(())
}

fn print(v: &Value, as_json: bool) {
    if as_json {
        println!("{v}");
        return;
    }
    if v["task"].is_object() {
        println!("{}", crate::chat::task_line(&v["task"]));
    }
    if let Some(m) = v["message"].as_str() {
        println!("{m}");
    } else if let Some(steps) = v["steps"].as_array() {
        let ids: Vec<&str> = steps.iter().filter_map(Value::as_str).collect();
        println!("preview pulito: {} -> {}", ids.join(", "), v["ref"].as_str().unwrap_or(""));
        println!("applicalo con `AgentMesh.exe merge apply`");
    }
    if let Some(m) = v["merged"].as_array() {
        let ids: Vec<&str> = m.iter().filter_map(Value::as_str).collect();
        println!("integrati: {}", ids.join(", "));
    }
    for w in v["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        eprintln!("avviso: {w}");
    }
}
