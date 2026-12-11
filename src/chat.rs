//! Chat line-mode: una connessione per inviare, una in long-poll per ricevere.

use crate::client::{Client, ClientError, Ident};
use crate::repo::Repo;
use crate::win;
use serde_json::{Value, json};
use std::io::{self, BufRead};

/// `color` = output su console: colori ANSI e simboli Unicode. Fuori dalla console (pipe,
/// file, output letto da un agente) solo ASCII, perché PowerShell decodifica le pipe con la
/// codepage OEM e i simboli diventerebbero illeggibili.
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

/// Una riga leggibile per un evento; None per gli eventi da non mostrare.
pub fn render(e: &Value, style: &Style) -> Option<String> {
    let time = win::local_hms(e["ts"].as_str().unwrap_or(""));
    let room = e["room"].as_str().map(|r| format!("#{r} ")).unwrap_or_default();
    let from = e["from"].as_str().unwrap_or("?");
    let text = e["body"]["text"].as_str().unwrap_or("");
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
            let suppressed = e["body"]["suppressed_to"]
                .as_array()
                .filter(|a| !a.is_empty())
                .map(|_| style.warn(" [non consegnato: troppi hop]"))
                .unwrap_or_default();
            format!(
                "{} {}{}{}{}: {}{}{} {}",
                style.dim(&time),
                mark,
                style.dim(&room),
                style.bold(from),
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
            style.accent(&format!("{from} ha aggiornato il riassunto del progetto"))
        ),
        "agent" => {
            let agent = e["body"]["agent"].as_str().unwrap_or("?");
            let what = match e["body"]["action"].as_str().unwrap_or("") {
                "added" => format!("registrato ({})", e["body"]["provider"].as_str().unwrap_or("")),
                "connected" => "connesso".to_string(),
                "disconnected" => "disconnesso".to_string(),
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
            style.dim(&format!("{time}   {} {msg} {state} a {from}", style.sym("·", "-")))
        }
        _ => return None,
    };
    Some(line)
}

/// Una riga per task: id, stato, assegnatario, titolo e file.
pub fn task_line(t: &Value) -> String {
    format!(
        "{:<9} {:<15} {:<12} {}  [{}]",
        t["id"].as_str().unwrap_or("?"),
        t["state"].as_str().unwrap_or("?"),
        t["assignee"].as_str().unwrap_or("-"),
        t["title"].as_str().unwrap_or(""),
        join(&t["paths"])
    )
}

/// Scheda completa di un task.
pub fn task_card(t: &Value) -> String {
    let mut out = format!("{} · {}", t["id"].as_str().unwrap_or("?"), t["title"].as_str().unwrap_or(""));
    let fields = [
        ("stato", "state"),
        ("assegnato", "assignee"),
        ("reviewer", "reviewer"),
        ("motivo", "reason"),
        ("fatto se", "done_when"),
        ("branch", "branch"),
        ("fork point", "fork_point"),
        ("creato da", "created_by"),
    ];
    for (label, key) in fields {
        if let Some(v) = t[key].as_str().filter(|v| !v.is_empty()) {
            out += &format!("\n  {label:<11}{v}");
        }
    }
    out += &format!("\n  {:<11}{}", "file", join(&t["paths"]));
    if t["depends_on"].as_array().is_some_and(|a| !a.is_empty()) {
        out += &format!("\n  {:<11}{}", "dipende da", join(&t["depends_on"]));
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
        println!("nessun agente registrato (agentmesh add <id> --provider <p>)");
    }
    for a in list {
        println!(
            "  {:<14} {:<10} {}",
            a["id"].as_str().unwrap_or(""),
            a["provider"].as_str().unwrap_or(""),
            if a["online"] == Value::Bool(true) { "online" } else { "offline" }
        );
    }
    Ok(())
}

const HELP: &str = "Scrivi e premi Invio per pubblicare in #general; @agent-id per menzionare.\n\
  /room <nome>   cambia stanza di scrittura      /reply <msg-N> <testo>   rispondi a un messaggio\n\
  /agents        elenco agenti                   /status                  stato del broker\n\
  /task ...      come `agentmesh task ...`, per esempio /task new \"titolo\" --paths src/net\n\
  /review ...    /merge preview    /merge apply --yes\n\
  /quit          esci (il broker resta attivo)";

pub fn run(repo: &Repo) -> Result<(), String> {
    let style = Style { color: win::enable_ansi() };
    let mut send = Client::connect(repo, &Ident::User).map_err(|e| e.to_string())?;
    let mut recv = Client::connect(repo, &Ident::User).map_err(|e| e.to_string())?;
    let last = send.hello["last_seq"].as_u64().unwrap_or(0);

    println!("{}", style.bold(&format!("AgentMesh · {}", repo.root.display())));
    println!("{}", style.dim("/help per i comandi, /quit per uscire"));
    let hist = send.call(json!({"op": "inbox", "before_seq": last + 1, "limit": 20})).map_err(|e| e.to_string())?;
    for m in hist["messages"].as_array().into_iter().flatten() {
        if let Some(l) = render(m, &style) {
            println!("{l}");
        }
    }

    let recv_style = Style { color: style.color };
    std::thread::spawn(move || {
        let mut after = last;
        loop {
            match recv.call(json!({"op": "inbox", "after_seq": after, "wait_s": 60, "limit": 200})) {
                Ok(v) => {
                    for m in v["messages"].as_array().into_iter().flatten() {
                        if let Some(l) = render(m, &recv_style) {
                            println!("{l}");
                        }
                    }
                    after = v["cursor"].as_u64().unwrap_or(after);
                }
                Err(e) => {
                    eprintln!("\n{e}");
                    eprintln!("chat chiusa: il broker non è più raggiungibile");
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
                    println!("{}", style.dim(&format!("ora scrivi in #{room}")));
                    Ok(())
                }
                "reply" => match rest.trim().split_once(' ') {
                    Some((id, body)) => {
                        send.call(json!({"op": "say", "text": body, "room": room, "reply_to": id})).map(|_| ())
                    }
                    None => {
                        println!("uso: /reply <msg-N> <testo>");
                        Ok(())
                    }
                },
                _ => {
                    println!("comando sconosciuto: /{name} (vedi /help)");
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
        "broker pid {} · sessione {} · base {} · {} eventi · {} agenti ({} online: {}) · {} task ({} running) · attivo da {}s",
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
