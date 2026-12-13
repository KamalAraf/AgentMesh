//! Messaggi e agenti: say, inbox (anche come hook Stop), agents, add.

use super::{Args, Fail, as_who, user};
use crate::chat;
use crate::client::{self, Client, ClientError, Ident};
use crate::mcp;
use crate::repo::Repo;
use crate::win;
use serde_json::{Value, json};

pub(super) fn say(repo: &Repo, a: &Args) -> Result<(), Fail> {
    if a.pos.is_empty() {
        return Err(Fail::Usage("say: manca il testo".into()));
    }
    let text = a.pos.join(" ");
    let mut req = json!({"op": "say", "text": text});
    for (flag, key) in [("room", "room"), ("reply", "reply_to"), ("ref", "client_ref")] {
        if let Some(v) = a.get(flag) {
            req[key] = Value::String(v.trim_start_matches('#').to_string());
        }
    }
    let v = as_who(repo, a.get("agent"))?.call(req)?;
    if a.has("json") {
        println!("{v}");
    } else {
        let to: Vec<&str> =
            v["to"].as_array().map(|x| x.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let dest = if to.is_empty() { "pubblicato".to_string() } else { format!("→ {}", to.join(", ")) };
        println!("{} {dest}", v["id"].as_str().unwrap_or("?"));
    }
    Ok(())
}

/// Hook Stop di Claude Code: se ci sono menzioni nuove blocca la chiusura del turno e le passa
/// al modello; altrimenti non fa nulla. Non deve mai impedire la chiusura per un errore.
fn inbox_hook(repo: &Repo, agent: &str) -> Result<(), Fail> {
    use std::io::Read;
    let mut ignored = Vec::new();
    let _ = std::io::stdin().take(1024 * 1024).read_to_end(&mut ignored);
    let run = || -> Result<Option<String>, ClientError> {
        let token = client::load_token(repo, agent).map_err(ClientError::Io)?;
        let mut c = Client::connect(repo, &Ident::Agent { id: agent.to_string(), token, session: false })?;
        let peek = c.call(json!({"op": "inbox", "peek": true}))?;
        let for_me = peek["messages"].as_array().is_some_and(|a| a.iter().any(|m| m["to_me"] == Value::Bool(true)));
        if !for_me {
            return Ok(None);
        }
        Ok(Some(mcp::format_messages(&c.call(json!({"op": "inbox"}))?, agent)))
    };
    if let Ok(Some(text)) = run() {
        let reason = format!(
            "Hai nuovi messaggi in AgentMesh. Leggili e rispondi con mesh_say (reply_to = id del messaggio) prima di chiudere:
{text}"
        );
        println!("{}", json!({"decision": "block", "reason": reason}));
    }
    Ok(())
}

pub(super) fn inbox(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let agent = a.pos.first().map(String::as_str);
    if a.has("hook") {
        // Senza id (CLI avviata fuori da AgentMesh) l'hook non fa nulla: non deve mai disturbare.
        return match crate::identity::explicit(agent).or_else(|| crate::identity::of_session(repo)) {
            Some(id) => inbox_hook(repo, &id),
            None => Ok(()),
        };
    }
    let mut c = as_who(repo, agent)?;
    let limit = a.num("limit")?;
    let mut req = json!({"op": "inbox", "peek": a.has("peek")});
    if let Some(l) = limit {
        req["limit"] = json!(l);
    }
    if let Some(w) = a.num("wait")? {
        req["wait_s"] = json!(w);
    }
    if let Some(r) = a.get("room") {
        req["room"] = json!(r.trim_start_matches('#'));
    }
    let last = c.hello["last_seq"].as_u64().unwrap_or(0);
    match (a.num("before")?, agent) {
        (Some(b), _) => req["before_seq"] = json!(b),
        // Senza agente: gli ultimi messaggi, come all'apertura della chat.
        (None, None) => {
            req["before_seq"] = json!(last + 1);
            if limit.is_none() {
                req["limit"] = json!(20);
            }
        }
        (None, Some(_)) => {}
    }
    let v = c.call(req)?;
    if a.has("json") {
        println!("{v}");
        return Ok(());
    }
    let style = chat::Style { color: win::enable_ansi() };
    let msgs = v["messages"].as_array().cloned().unwrap_or_default();
    if msgs.is_empty() && agent.is_some() {
        println!("nessun messaggio nuovo");
    }
    for m in &msgs {
        if let Some(l) = chat::render(m, &style) {
            println!("{l}");
        }
    }
    if v["more"] == Value::Bool(true) {
        println!("(altri messaggi disponibili: ripeti il comando)");
    }
    Ok(())
}

/// Il riassunto dal broker; a broker spento, l'ultimo file scritto.
pub(super) fn summary(repo: &Repo, as_json: bool) -> Result<(), Fail> {
    let text = match user(repo).and_then(|mut c| Ok(c.call(json!({"op": "summary"}))?)) {
        Ok(v) => v["text"].as_str().unwrap_or("").to_string(),
        Err(Fail::Offline) => std::fs::read_to_string(repo.dir.join("AgentMesh-summary.md"))
            .map_err(|_| Fail::Other("nessun riassunto: avvia AgentMesh con `agentmesh start`".into()))?,
        Err(e) => return Err(e),
    };
    if as_json {
        println!("{}", json!({"ok": true, "text": text}));
    } else {
        print!("{text}");
    }
    Ok(())
}

pub(super) fn agents(repo: &Repo, as_json: bool) -> Result<(), Fail> {
    let v = user(repo)?.call(json!({"op": "agents"}))?;
    if as_json {
        println!("{v}");
        return Ok(());
    }
    let list = v["agents"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!("nessun agente registrato (agentmesh add <id> --provider <p>)");
    }
    for x in list {
        let w = &x["worker"];
        let mode = match w["mode"].as_str().unwrap_or("mcp") {
            "worker" if w["auto_start"] == Value::Bool(true) => "worker auto",
            m => m,
        };
        let id = x["id"].as_str().unwrap_or("");
        let role = x["role"].as_str().map(|r| format!(" [{r}]")).unwrap_or_default();
        println!(
            "{:<14} {:<10} {:<8} {:<12} cursore {}{}",
            id,
            x["provider"].as_str().unwrap_or(""),
            if x["online"] == Value::Bool(true) { "online" } else { "offline" },
            mode,
            x["cursor"],
            role
        );
        let allow_all: Vec<&str> = w["allow_all"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if !allow_all.is_empty() {
            println!("  ATTENZIONE: il worker gira senza controllo dei permessi ({})", allow_all.join(" "));
        }
        if let Some(e) = w["error"].as_str() {
            println!("  config del worker non valida: {e}");
        }
    }
    Ok(())
}

pub(super) fn add(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let id = a.pos.first().ok_or_else(|| Fail::Usage("add: manca l'agent-id".into()))?;
    let provider = a.get("provider").ok_or_else(|| Fail::Usage("add: manca --provider".into()))?;
    let v = user(repo)?.call(json!({"op": "add", "agent": id, "provider": provider}))?;
    if a.has("json") {
        println!("{v}");
        return Ok(());
    }
    println!(
        "agente {} registrato (provider {}). Il token è in .agentmesh/tokens.json, ignorato da git.",
        v["agent"].as_str().unwrap_or(id),
        provider
    );
    Ok(())
}
