//! `role <azione>`: crea e gestisce i ruoli degli agenti.

use super::{Args, Fail, user};
use crate::repo::Repo;
use serde_json::{Value, json};

pub(super) fn run(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let (action, req) = request(a)?;
    let v = user(repo)?.call(req)?;
    if a.has("json") {
        println!("{v}");
        if action == "add" && v["gitignore_updated"] == Value::Bool(true) {
            eprintln!("aggiunta a .gitignore la riga !.agentmesh/roles/ (ricordati di committarlo)");
        }
        return Ok(());
    }
    print_result(&action, &v);
    if action == "add" && v["gitignore_updated"] == Value::Bool(true) {
        println!("aggiunta a .gitignore la riga !.agentmesh/roles/ (ricordati di committarlo)");
    }
    Ok(())
}

fn request(a: &Args) -> Result<(String, Value), Fail> {
    let Some(action) = a.pos.first().cloned() else {
        return Err(Fail::Usage("role: manca l'azione (list, add, show, set, clear, note, rm)".into()));
    };
    let rest = &a.pos[1..];
    let mut req = json!({"op": "role", "action": action});
    match action.as_str() {
        "list" => {}
        "add" => {
            let name = rest.first().ok_or_else(|| Fail::Usage("role add: manca il nome".into()))?;
            req["name"] = json!(name);
            if let Some(desc) = a.get("desc") {
                req["description"] = json!(desc);
            }
        }
        "show" | "rm" => {
            if let Some(name) = rest.first() {
                req["name"] = json!(name);
            } else if action == "rm" {
                return Err(Fail::Usage("role rm: manca il nome".into()));
            }
        }
        "set" => {
            if rest.len() < 2 {
                return Err(Fail::Usage("role set: indica <agent> <ruolo>".into()));
            }
            req["agent"] = json!(rest[0]);
            req["name"] = json!(rest[1]);
        }
        "clear" => {
            let agent = rest.first().ok_or_else(|| Fail::Usage("role clear: manca l'agente".into()))?;
            req["action"] = json!("set");
            req["agent"] = json!(agent);
            req["name"] = Value::Null;
        }
        "note" => {
            if rest.len() < 2 {
                return Err(Fail::Usage("role note: indica <ruolo> <testo>".into()));
            }
            req["name"] = json!(rest[0]);
            req["text"] = json!(rest[1..].join(" "));
        }
        other => return Err(Fail::Usage(format!("role: azione sconosciuta '{other}'"))),
    }
    Ok((action, req))
}

fn print_result(action: &str, v: &Value) {
    match action {
        "list" => {
            let roles = v["roles"].as_array().cloned().unwrap_or_default();
            if roles.is_empty() {
                println!("nessun ruolo");
            }
            for role in roles {
                let name = role["name"].as_str().unwrap_or("?");
                let description = role["description"].as_str().unwrap_or("");
                let agents: Vec<&str> =
                    role["agents"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                println!(
                    "{name}: {description}{}",
                    if agents.is_empty() { String::new() } else { format!(" [{}]", agents.join(", ")) }
                );
            }
        }
        "show" => print!("{}", v["text"].as_str().unwrap_or("")),
        "add" => println!("ruolo {} creato", v["name"].as_str().unwrap_or("?")),
        "set" | "clear" => println!(
            "{}: {}",
            v["agent"].as_str().unwrap_or("?"),
            v["role"].as_str().map(|r| format!("[{r}]")).unwrap_or_else(|| "nessun ruolo".into())
        ),
        "note" => println!("nota aggiunta al ruolo {}", v["name"].as_str().unwrap_or("?")),
        "rm" => println!("ruolo {} rimosso", v["name"].as_str().unwrap_or("?")),
        _ => {}
    }
}
