//! Line-mode chat: one connection to send, one in long-poll to receive.

use crate::client::{Client, ClientError, Ident};
use crate::repo::Repo;
use crate::sys;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufRead};

/// `color` = console output: ANSI colors and Unicode symbols. Outside the console (pipe,
/// file, output read by an agent) ASCII only, because PowerShell decodes pipes with the
/// OEM codepage and the symbols would become unreadable.
pub struct Style {
    pub color: bool,
}

impl Style {
    fn sym<'a>(&self, unicode: &'a str, ascii: &'a str) -> &'a str {
        if self.color { unicode } else { ascii }
    }
    fn paint(&self, code: &str, s: &str) -> String {
        if self.color { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
    }
    fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
    fn accent(&self, s: &str) -> String {
        self.paint("36", s)
    }
    fn warn(&self, s: &str) -> String {
        self.paint("33", s)
    }
}

/// Message text made safe to print: no terminal escapes or line rewrites (`\r`); keeps `\n` and `\t`.
pub fn clean(s: &str) -> String {
    s.chars().filter(|c| *c != '\r').map(|c| if c.is_control() && c != '\n' && c != '\t' { '?' } else { c }).collect()
}

/// One readable line for an event; None for events that are not shown.
pub fn render(e: &Value, style: &Style) -> Option<String> {
    let time = sys::local_hms(e["ts"].as_str().unwrap_or(""));
    let room = e["room"].as_str().map(|r| format!("#{r} ")).unwrap_or_default();
    let from = e["from"].as_str().unwrap_or("?");
    let text = &clean(e["body"]["text"].as_str().unwrap_or(""));
    let id = e["id"].as_str().unwrap_or("");
    let line = match e["kind"].as_str().unwrap_or("") {
        "chat" => {
            let to: Vec<&str> =
                e["to"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            let arrow =
                if to.is_empty() { String::new() } else { format!(" {} {}", style.sym("→", "->"), to.join(", ")) };
            let reply = e["reply_to"]
                .as_str()
                .map(|r| style.dim(&format!(" {} {r}", style.sym("↪", "re:"))))
                .unwrap_or_default();
            let mark =
                if e["to_me"] == Value::Bool(true) { style.warn(style.sym("● ", "[@me] ")) } else { String::new() };
            let sender = e["from_role"].as_str().map(|r| format!("[{r}] {from}")).unwrap_or_else(|| from.to_string());
            let suppressed = e["body"]["suppressed_to"]
                .as_array()
                .filter(|a| !a.is_empty())
                .map(|_| style.warn(" [not delivered: too many hops]"))
                .unwrap_or_default();
            format!(
                "{} {}{}{}{}: {}{}{} {}",
                style.dim(&time),
                mark,
                style.dim(&room),
                style.bold(&sender),
                arrow,
                text,
                reply,
                suppressed,
                style.dim(&format!("({id})"))
            )
        }
        "system" => format!("{} {} {}", style.dim(&time), style.accent("*"), style.accent(text)),
        "summary" => format!(
            "{} {} {}",
            style.dim(&time),
            style.accent("*"),
            style.accent(&format!("{from} updated the project summary"))
        ),
        "agent" => {
            let agent = e["body"]["agent"].as_str().unwrap_or("?");
            let what = match e["body"]["action"].as_str().unwrap_or("") {
                "added" => format!("registered ({})", e["body"]["provider"].as_str().unwrap_or("")),
                "connected" => "connected".to_string(),
                "disconnected" => "disconnected".to_string(),
                "helper" => match e["body"]["node"].as_str() {
                    Some(n) => format!("is a headless helper on node {n}"),
                    None => "is a headless helper".to_string(),
                },
                "interactive" => "is an interactive session".to_string(),
                "role" => match e["body"]["role"].as_str() {
                    Some(role) => format!("took the role [{role}]"),
                    None => "no longer has a role".to_string(),
                },
                other => other.to_string(),
            };
            format!("{} {} {agent} {what}", style.dim(&time), style.accent("*"))
        }
        "task" => {
            let mark =
                if e["to_me"] == Value::Bool(true) { style.warn(style.sym("● ", "[@me] ")) } else { String::new() };
            format!(
                "{} {}{} {}{}",
                style.dim(&time),
                mark,
                style.accent(style.sym("▸", ">")),
                style.dim(&room),
                style.accent(text)
            )
        }
        "receipt" => {
            let msg = e["body"]["msg"].as_str().unwrap_or("?");
            let state = e["body"]["state"].as_str().unwrap_or("?");
            style.dim(&format!("{time}   {} {msg} {state} to {from}", style.sym("·", "-")))
        }
        _ => return None,
    };
    Some(line)
}

/// One line per task: id, state, assignee, title and files.
pub fn task_line(t: &Value) -> String {
    format!(
        "{:<9} {:<15} {:<12} {}  [{}]{}{}",
        t["id"].as_str().unwrap_or("?"),
        t["state"].as_str().unwrap_or("?"),
        t["assignee"].as_str().unwrap_or("-"),
        t["title"].as_str().unwrap_or(""),
        join(&t["paths"]),
        t["role"].as_str().map(|r| format!(" role [{r}]")).unwrap_or_default(),
        t["base_behind"].as_u64().filter(|n| *n > 0).map(|n| format!(" base +{n}")).unwrap_or_default()
    )
}

/// Full card of a task.
pub fn task_card(t: &Value) -> String {
    let mut out = format!("{} · {}", t["id"].as_str().unwrap_or("?"), t["title"].as_str().unwrap_or(""));
    let fields = [
        ("state", "state"),
        ("assignee", "assignee"),
        ("reviewer", "reviewer"),
        ("role", "role"),
        ("reason", "reason"),
        ("done when", "done_when"),
        ("branch", "branch"),
        ("fork point", "fork_point"),
        ("created by", "created_by"),
    ];
    for (label, key) in fields {
        if let Some(v) = t[key].as_str().filter(|v| !v.is_empty()) {
            out += &format!("\n  {label:<11}{v}");
        }
    }
    if let Some(n) = t["base_behind"].as_u64() {
        out += &format!("\n  {:<11}+{n} commit{} since the fork point", "base", if n == 1 { "" } else { "s" });
    }
    out += &format!("\n  {:<11}{}", "file", join(&t["paths"]));
    if t["depends_on"].as_array().is_some_and(|a| !a.is_empty()) {
        out += &format!("\n  {:<11}{}", "depends on", join(&t["depends_on"]));
    }
    out
}

fn join(v: &Value) -> String {
    v.as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default()
}

fn print_agents(c: &mut Client) -> Result<(), ClientError> {
    let v = c.call(json!({"op": "agents"}))?;
    let list = v["agents"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!("no agents registered (agentmesh add <id> --provider <p>)");
    }
    for a in list {
        let id = a["id"].as_str().unwrap_or("");
        let role = a["role"].as_str().map(|r| format!(" [{r}]")).unwrap_or_default();
        println!(
            "  {:<14} {:<10} {}{}",
            id,
            a["provider"].as_str().unwrap_or(""),
            if a["online"] == Value::Bool(true) { "online" } else { "offline" },
            role
        );
    }
    Ok(())
}

fn agent_roles(c: &mut Client) -> HashMap<String, String> {
    let Ok(agents) = c.call(json!({"op": "agents"})) else {
        return HashMap::new();
    };
    agents["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a["id"].as_str()?.to_string(), a["role"].as_str()?.to_string())))
        .collect()
}

fn annotate_message_role(message: &mut Value, roles: &HashMap<String, String>) {
    if let Some(role) = message["from"].as_str().and_then(|id| roles.get(id)) {
        message["from_role"] = json!(role);
    } else if let Some(object) = message.as_object_mut() {
        object.remove("from_role");
    }
}

fn annotate_history_roles(messages: &mut [Value], roles: &HashMap<String, String>) {
    for message in messages.iter_mut().filter(|m| m["kind"] == "chat") {
        annotate_message_role(message, roles);
    }
}

fn annotate_stream_roles(messages: &mut [Value], roles: &mut HashMap<String, String>) {
    for message in messages {
        if message["kind"] == "agent" && message["body"]["action"] == "role" {
            if let Some(agent) = message["body"]["agent"].as_str() {
                if let Some(role) = message["body"]["role"].as_str() {
                    roles.insert(agent.to_string(), role.to_string());
                } else {
                    roles.remove(agent);
                }
            }
        } else if message["kind"] == "chat" {
            annotate_message_role(message, roles);
        }
    }
}

const HELP: &str = "Type and press Enter to post in #general; @agent-id to mention.\n\
  /room <name>   change the room you write in     /reply <msg-N> <text>    reply to a message\n\
  /agents        list agents                     /status                  broker status\n\
  /task ...      like `agentmesh task ...`, for example /task new \"title\" --paths src/net\n\
  /review ...    /merge preview    /merge apply --yes\n\
  /quit          exit (the broker keeps running)";

pub fn run(repo: &Repo) -> Result<(), String> {
    let style = Style { color: sys::enable_ansi() };
    let mut send = Client::connect(repo, &Ident::User).map_err(|e| e.to_string())?;
    let mut recv = Client::connect(repo, &Ident::User).map_err(|e| e.to_string())?;
    let last = send.hello["last_seq"].as_u64().unwrap_or(0);

    println!("{}", style.bold(&format!("AgentMesh · {}", repo.root.display())));
    println!("{}", style.dim("/help for commands, /quit to exit"));
    let mut hist = send.call(json!({"op": "inbox", "before_seq": last + 1, "limit": 20})).map_err(|e| e.to_string())?;
    let roles = agent_roles(&mut send);
    if let Some(messages) = hist["messages"].as_array_mut() {
        annotate_history_roles(messages, &roles);
    }
    for m in hist["messages"].as_array().into_iter().flatten() {
        if let Some(l) = render(m, &style) {
            println!("{l}");
        }
    }

    let recv_style = Style { color: style.color };
    std::thread::spawn(move || {
        let mut after = last;
        let mut roles = agent_roles(&mut recv);
        loop {
            match recv.call(json!({"op": "inbox", "after_seq": after, "wait_s": 60, "limit": 200})) {
                Ok(mut v) => {
                    if let Some(messages) = v["messages"].as_array_mut() {
                        annotate_stream_roles(messages, &mut roles);
                    }
                    for m in v["messages"].as_array().into_iter().flatten() {
                        if let Some(l) = render(m, &recv_style) {
                            println!("{l}");
                        }
                    }
                    after = v["cursor"].as_u64().unwrap_or(after);
                }
                Err(e) => {
                    eprintln!("\n{e}");
                    eprintln!("chat closed: the broker is no longer reachable");
                    std::process::exit(1);
                }
            }
        }
    });

    let mut room = "general".to_string();
    for line in io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let res = if let Some(cmd) = text.strip_prefix('/') {
            let (name, rest) = cmd.split_once(' ').unwrap_or((cmd, ""));
            match name {
                "quit" | "exit" | "q" => break,
                "help" | "h" => {
                    println!("{HELP}");
                    Ok(())
                }
                "agents" => print_agents(&mut send),
                "task" | "review" | "merge" => {
                    if let Err(m) = crate::cli::chat_command(name, rest, &mut send) {
                        println!("{}", style.warn(&m));
                    }
                    Ok(())
                }
                "status" => send.call(json!({"op": "status"})).map(|v| println!("{}", status_line(&v))),
                "room" if !rest.trim().is_empty() => {
                    room = rest.trim().trim_start_matches('#').to_string();
                    println!("{}", style.dim(&format!("now writing in #{room}")));
                    Ok(())
                }
                "reply" => match rest.trim().split_once(' ') {
                    Some((id, body)) => {
                        send.call(json!({"op": "say", "text": body, "room": room, "reply_to": id})).map(|_| ())
                    }
                    None => {
                        println!("usage: /reply <msg-N> <text>");
                        Ok(())
                    }
                },
                _ => {
                    println!("unknown command: /{name} (see /help)");
                    Ok(())
                }
            }
        } else {
            send.call(json!({"op": "say", "text": text, "room": room})).map(|_| ())
        };
        if let Err(e) = res {
            match e {
                ClientError::Api { .. } => println!("{}", style.warn(&e.to_string())),
                _ => return Err(e.to_string()),
            }
        }
    }
    Ok(())
}

pub fn status_line(v: &Value) -> String {
    let online: Vec<&str> =
        v["online"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    format!(
        "broker pid {} · session {} · base {} · {} events · {} agents ({} online: {}) · {} tasks ({} running) · up for {}s",
        v["pid"],
        v["session_id"].as_str().unwrap_or("?"),
        v["base"].as_str().unwrap_or("?"),
        v["last_seq"],
        v["agents"],
        online.len(),
        if online.is_empty() { "-".to_string() } else { online.join(", ") },
        v["tasks"].as_u64().unwrap_or(0),
        v["tasks_running"].as_array().map_or(0, Vec::len),
        v["uptime_s"]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_role_tags_on_chat_and_agent_events() {
        let style = Style { color: false };
        let message = json!({"kind": "chat", "from": "claude-1", "from_role": "reviewer", "body": {"text": "hello"}});
        assert!(render(&message, &style).unwrap().contains("[reviewer] claude-1: hello"));

        let event = json!({"kind": "agent", "body": {"action": "role", "agent": "claude-1", "role": "reviewer"}});
        assert!(render(&event, &style).unwrap().contains("claude-1 took the role [reviewer]"));
    }

    #[test]
    fn stream_role_events_update_chat_annotations() {
        let mut roles = HashMap::new();
        let mut messages = vec![
            json!({"kind": "agent", "body": {"action": "role", "agent": "claude-1", "role": "reviewer"}}),
            json!({"kind": "chat", "from": "claude-1", "body": {"text": "hello"}}),
            json!({"kind": "agent", "body": {"action": "role", "agent": "claude-1", "role": null}}),
            json!({"kind": "chat", "from": "claude-1", "body": {"text": "hello again"}}),
        ];

        annotate_stream_roles(&mut messages, &mut roles);

        assert_eq!(messages[1]["from_role"], "reviewer");
        assert!(messages[3].get("from_role").is_none());
        assert!(!roles.contains_key("claude-1"));
    }
}
