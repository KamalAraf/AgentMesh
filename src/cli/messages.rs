//! Messages and agents: say, inbox (also as Stop hook), agents, add.

use super::{Args, Fail, as_who, user};
use crate::chat;
use crate::client::{self, Client, ClientError, Ident};
use crate::mcp;
use crate::repo::Repo;
use crate::sys;
use serde_json::{Value, json};

pub(super) fn say(repo: &Repo, a: &Args) -> Result<(), Fail> {
    if a.pos.is_empty() {
        return Err(Fail::Usage("say: missing text".into()));
    }
    let text = if a.pos == ["-"] { read_stdin_text(std::io::stdin().lock())? } else { a.pos.join(" ") };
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
        let dest = if to.is_empty() { "posted".to_string() } else { format!("→ {}", to.join(", ")) };
        println!("{} {dest}", v["id"].as_str().unwrap_or("?"));
    }
    Ok(())
}

/// `say -`: the text from stdin (UTF-8, at most MAX_TEXT bytes), without the trailing newline.
fn read_stdin_text(input: impl std::io::Read) -> Result<String, Fail> {
    use crate::model::MAX_TEXT;
    use std::io::Read;
    let mut raw = Vec::new();
    input.take(MAX_TEXT as u64 + 1).read_to_end(&mut raw).map_err(|e| Fail::Other(format!("say: stdin: {e}")))?;
    if raw.len() > MAX_TEXT {
        return Err(Fail::Other(format!(
            "say: stdin is over the limit of {MAX_TEXT} bytes: for large content pass a path"
        )));
    }
    let text = String::from_utf8(raw).map_err(|_| Fail::Other("say: stdin is not valid UTF-8".into()))?;
    let text = text.trim_end_matches(['\r', '\n']);
    if text.trim().is_empty() {
        return Err(Fail::Usage("say: the text from stdin is empty".into()));
    }
    Ok(text.to_string())
}

/// Claude Code Stop hook: if there are new mentions it blocks the end of the turn and passes them
/// to the model; otherwise it does nothing. It must never block the end of the turn because of an error.
fn inbox_hook(repo: &Repo, agent: &str) -> Result<(), Fail> {
    use std::io::Read;
    let mut ignored = Vec::new();
    let _ = std::io::stdin().take(1024 * 1024).read_to_end(&mut ignored);
    let run = || -> Result<(), ClientError> {
        let token = client::load_token(repo, agent).map_err(ClientError::Io)?;
        let mut c = Client::connect(repo, &Ident::Agent { id: agent.to_string(), token, session: false })?;
        let peek = c.call(json!({"op": "inbox", "peek": true}))?;
        let for_me = peek["messages"].as_array().is_some_and(|a| a.iter().any(|m| m["to_me"] == Value::Bool(true)));
        if !for_me {
            return Ok(());
        }
        let reason = format!(
            "New AgentMesh messages (already marked read). Reply with mesh_say reply_to=<id> only to those that ask \
you something or need action, then end the turn:\n{}",
            mcp::format_messages(&peek, agent)
        );
        if write_out(&format!("{}\n", json!({"decision": "block", "reason": reason}))).is_ok() {
            ack(&mut c, &peek)?;
        }
        Ok(())
    };
    let _ = run();
    Ok(())
}

/// Writes all of `text` to stdout and flushes it: only then may the messages in it be acked.
fn write_out(text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())?;
    out.flush()
}

/// Acks the cursor of a peek read once its messages were delivered (repeating it is harmless).
fn ack(c: &mut Client, peek: &Value) -> Result<(), ClientError> {
    if let Some(up_to) = peek["cursor"].as_u64() {
        c.call(json!({"op": "inbox", "ack": up_to}))?;
    }
    Ok(())
}

pub(super) fn inbox(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let agent = a.get("agent").or(a.pos.first().map(String::as_str));
    if a.has("hook") {
        // Without an id (CLI started outside AgentMesh) the hook does nothing: it must never disturb.
        return match crate::identity::explicit(agent).or_else(|| crate::identity::of_session(repo)) {
            Some(id) => inbox_hook(repo, &id),
            None => Ok(()),
        };
    }
    let (limit, wait, before) = (a.num("limit")?, a.num("wait")?, a.num("before")?);
    let mut c = as_who(repo, agent)?;
    // An agent's new messages are read with peek and acked only once printed.
    let consume = agent.is_some() && before.is_none() && !a.has("peek");
    let mut req = json!({"op": "inbox", "peek": agent.is_some()});
    if let Some(l) = limit {
        req["limit"] = json!(l);
    }
    if let Some(w) = wait {
        req["wait_s"] = json!(w);
    }
    if let Some(r) = a.get("room") {
        req["room"] = json!(r.trim_start_matches('#'));
    }
    let last = c.hello["last_seq"].as_u64().unwrap_or(0);
    match (before, agent) {
        (Some(b), _) => req["before_seq"] = json!(b),
        // Without an agent: the latest messages, as when opening the chat.
        (None, None) => {
            req["before_seq"] = json!(last + 1);
            if limit.is_none() {
                req["limit"] = json!(20);
            }
        }
        (None, Some(_)) => {}
    }
    let v = c.call(req)?;
    let mut out = String::new();
    if a.has("json") {
        out = format!("{v}\n");
    } else {
        let style = chat::Style { color: sys::enable_ansi() };
        let msgs = v["messages"].as_array().cloned().unwrap_or_default();
        if msgs.is_empty() && agent.is_some() {
            out.push_str("no new messages\n");
        }
        for l in msgs.iter().filter_map(|m| chat::render(m, &style)) {
            out.push_str(&l);
            out.push('\n');
        }
        if v["more"] == Value::Bool(true) {
            out.push_str(&match v["oldest"].as_u64() {
                Some(o) => format!("(older messages: add --before {o})\n"),
                None => "(more messages available: repeat the command)\n".to_string(),
            });
        }
    }
    write_out(&out).map_err(|e| Fail::Other(format!("stdout: {e}")))?;
    if consume {
        ack(&mut c, &v)?;
    }
    Ok(())
}

/// The summary from the broker; with the broker stopped, the last file written.
pub(super) fn summary(repo: &Repo, as_json: bool) -> Result<(), Fail> {
    let text = match user(repo).and_then(|mut c| Ok(c.call(json!({"op": "summary"}))?)) {
        Ok(v) => v["text"].as_str().unwrap_or("").to_string(),
        Err(Fail::Offline) => std::fs::read_to_string(repo.dir.join("AgentMesh-summary.md"))
            .map_err(|_| Fail::Other("no summary: start AgentMesh with `agentmesh start`".into()))?,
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
        println!("no agents registered (agentmesh add <id> --provider <p>)");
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
            "{:<14} {:<10} {:<8} {:<12} cursor {}{}",
            id,
            x["provider"].as_str().unwrap_or(""),
            if x["online"] == Value::Bool(true) { "online" } else { "offline" },
            mode,
            x["cursor"],
            role
        );
        let allow_all: Vec<&str> = w["allow_all"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if !allow_all.is_empty() {
            println!("  WARNING: the worker runs without permission checks ({})", allow_all.join(" "));
        }
        if let Some(e) = w["error"].as_str() {
            println!("  invalid worker config: {e}");
        }
    }
    Ok(())
}

pub(super) fn add(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let id = a.pos.first().ok_or_else(|| Fail::Usage("add: missing agent-id".into()))?;
    let provider = a.get("provider").ok_or_else(|| Fail::Usage("add: missing --provider".into()))?;
    let v = user(repo)?.call(json!({"op": "add", "agent": id, "provider": provider}))?;
    if a.has("json") {
        println!("{v}");
        return Ok(());
    }
    println!(
        "agent {} registered (provider {}). The token is in .agentmesh/tokens.json, ignored by git.",
        v["agent"].as_str().unwrap_or(id),
        provider
    );
    Ok(())
}
