//! AgentMesh: broker locale on-demand che fa parlare e lavorare insieme gli agenti AI.

mod broker;
mod chat;
mod client;
mod log;
mod mcp;
mod model;
mod repo;
mod win;

use client::{Client, ClientError, Ident};
use repo::Repo;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const USAGE: &str = "AgentMesh: chat condivisa e coordinamento locale tra agenti AI

Uso: AgentMesh.exe <comando> [opzioni]

  start [--background]                 avvia il broker (se non è già attivo) e apre la chat
  stop [--drain [--timeout 10m]|--force]
                                       arresta il broker
  status [--json]                      stato del broker
  chat                                 apre la chat sul broker già attivo
  say <testo> [--room R] [--reply msg-N] [--agent ID] [--ref R] [--json]
                                       pubblica un messaggio (@agent-id per menzionare)
  inbox [agent-id] [--peek] [--wait S] [--limit N] [--room R --before N] [--json]
                                       senza agente: ultimi messaggi; con agente: il suo stream
  agents [--json]                      agenti registrati
  add <agent-id> --provider <claude|copilot|opencode|...>
                                       registra un agente e ne genera il token
  mcp --agent <id> [--repo <path>]     server MCP stdio (lo avvia il client AI, non l'utente)
  instructions [--agent <id>]          regole per gli agenti e comandi di setup MCP
  inbox <agent-id> --hook              per l'hook Stop di Claude Code: blocca la chiusura
                                       del turno solo se ci sono menzioni nuove
  version                              versione

Il broker è uno per repository git e non si avvia mai da solo.";

/// Opzioni che prendono un valore.
const VALUE_FLAGS: &[&str] = &["room", "reply", "agent", "ref", "limit", "before", "wait", "provider", "timeout", "repo"];

struct Args {
    pos: Vec<String>,
    flags: HashMap<String, String>,
}

impl Args {
    fn parse(raw: &[String]) -> Result<Args, String> {
        let mut pos = Vec::new();
        let mut flags = HashMap::new();
        let mut it = raw.iter();
        while let Some(a) = it.next() {
            if let Some(name) = a.strip_prefix("--") {
                if VALUE_FLAGS.contains(&name) {
                    let v = it.next().ok_or_else(|| format!("--{name} richiede un valore"))?;
                    flags.insert(name.to_string(), v.clone());
                } else {
                    flags.insert(name.to_string(), String::new());
                }
            } else {
                pos.push(a.clone());
            }
        }
        Ok(Args { pos, flags })
    }
    fn has(&self, f: &str) -> bool {
        self.flags.contains_key(f)
    }
    fn get(&self, f: &str) -> Option<&str> {
        self.flags.get(f).map(String::as_str)
    }
    fn num(&self, f: &str) -> Result<Option<u64>, String> {
        self.get(f).map(|v| v.parse::<u64>().map_err(|_| format!("--{f}: numero non valido '{v}'"))).transpose()
    }
}

enum Fail {
    Usage(String),
    Offline,
    Other(String),
}

impl From<ClientError> for Fail {
    fn from(e: ClientError) -> Self {
        match e {
            ClientError::Offline => Fail::Offline,
            other => Fail::Other(other.to_string()),
        }
    }
}

impl From<String> for Fail {
    fn from(e: String) -> Self {
        Fail::Other(e)
    }
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = raw.first().cloned() else {
        println!("{USAGE}");
        return ExitCode::from(2);
    };
    let result = Args::parse(&raw[1..]).map_err(Fail::Usage).and_then(|args| dispatch(&cmd, &args));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Fail::Usage(m)) => {
            eprintln!("{m}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Err(Fail::Offline) => {
            eprintln!("{}", ClientError::Offline);
            ExitCode::from(3)
        }
        Err(Fail::Other(m)) => {
            eprintln!("errore: {m}");
            ExitCode::from(1)
        }
    }
}

fn find_repo() -> Result<Repo, Fail> {
    let cwd = std::env::current_dir().map_err(|e| Fail::Other(e.to_string()))?;
    repo::discover(&cwd).map_err(Fail::Other)
}

fn dispatch(cmd: &str, a: &Args) -> Result<(), Fail> {
    match cmd {
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "version" | "--version" | "-V" => {
            println!("AgentMesh {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "__broker" => {
            let repo = find_repo()?;
            broker::run(repo).map_err(Fail::Other)
        }
        "start" => start(&find_repo()?, a.has("background")),
        "stop" => stop(&find_repo()?, a),
        "status" => status(&find_repo()?, a.has("json")),
        "chat" => chat::run(&find_repo()?).map_err(Fail::Other),
        "say" => say(&find_repo()?, a),
        "inbox" => inbox(&find_repo()?, a),
        "agents" => agents(&find_repo()?, a.has("json")),
        "add" => add(&find_repo()?, a),
        "mcp" => {
            let agent = a.get("agent").ok_or_else(|| Fail::Usage("mcp: manca --agent <id>".into()))?;
            let cwd = match a.get("repo") {
                Some(p) => std::path::PathBuf::from(p),
                None => std::env::current_dir().map_err(|e| Fail::Other(e.to_string()))?,
            };
            // Il bridge parte anche fuori da un repository: i tool spiegheranno il problema al modello.
            mcp::run(repo::discover(&cwd), agent.to_string()).map_err(Fail::Other)
        }
        "instructions" => {
            instructions(a.get("agent").unwrap_or("<agent-id>"));
            Ok(())
        }
        other => Err(Fail::Usage(format!("comando sconosciuto: '{other}'"))),
    }
}

fn user(repo: &Repo) -> Result<Client, Fail> {
    Ok(Client::connect(repo, &Ident::User)?)
}

/// Client con l'identità dell'agente indicato (token da .agentmesh/tokens.json) oppure dell'utente.
fn as_who(repo: &Repo, agent: Option<&str>) -> Result<Client, Fail> {
    match agent {
        None => user(repo),
        Some(id) => {
            let token = client::load_token(repo, id)?;
            Ok(Client::connect(repo, &Ident::Agent { id: id.to_string(), token, session: false })?)
        }
    }
}

fn start(repo: &Repo, background: bool) -> Result<(), Fail> {
    repo::check_git_version(&repo.root)?;
    repo::check_tokens_ignored(repo)?;
    match Client::connect(repo, &Ident::User) {
        Ok(mut c) => {
            let s = c.call(json!({"op": "status"}))?;
            println!("AgentMesh è già attivo (pid {}, sessione {})", s["pid"], s["session_id"].as_str().unwrap_or("?"));
        }
        Err(ClientError::Offline) => {
            let pid = spawn_broker(repo)?;
            println!("AgentMesh avviato in background (pid {pid}) per {}", repo.root.display());
        }
        Err(e) => return Err(e.into()),
    }
    if background {
        println!("apri la chat con `AgentMesh.exe chat`, arresta con `AgentMesh.exe stop`");
        return Ok(());
    }
    chat::run(repo).map_err(Fail::Other)
}

fn spawn_broker(repo: &Repo) -> Result<u32, Fail> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    std::fs::create_dir_all(&repo.dir).map_err(|e| Fail::Other(e.to_string()))?;
    let log_path = repo.dir.join("broker.log");
    let log = std::fs::File::create(&log_path).map_err(|e| Fail::Other(e.to_string()))?;
    let exe = std::env::current_exe().map_err(|e| Fail::Other(e.to_string()))?;
    win::stop_inheriting_std_handles();
    let mut child = std::process::Command::new(exe)
        .arg("__broker")
        .current_dir(&repo.root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| Fail::Other(format!("avvio del broker fallito: {e}")))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match Client::connect(repo, &Ident::User) {
            Ok(mut c) => {
                let s = c.call(json!({"op": "status"}))?;
                return Ok(s["pid"].as_u64().unwrap_or(0) as u32);
            }
            Err(ClientError::Offline) => {}
            Err(e) => return Err(e.into()),
        }
        if let Ok(Some(status)) = child.try_wait() {
            // Un altro `start` concorrente può aver vinto il lock: in quel caso ci si collega a lui.
            if let Ok(mut c) = Client::connect(repo, &Ident::User) {
                let s = c.call(json!({"op": "status"}))?;
                return Ok(s["pid"].as_u64().unwrap_or(0) as u32);
            }
            let detail = std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(Fail::Other(format!("il broker è terminato subito ({status}): {}", detail.trim())));
        }
        if Instant::now() >= deadline {
            return Err(Fail::Other(format!("il broker non risponde dopo 10 s; vedi {}", log_path.display())));
        }
        // Solo durante l'avvio: attesa breve finché la pipe esiste.
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn stop(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let mut c = match Client::connect(repo, &Ident::User) {
        Ok(c) => c,
        Err(ClientError::Offline) => {
            println!("AgentMesh non è in esecuzione");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    let req = json!({"op": "stop", "drain": a.has("drain"), "force": a.has("force"), "timeout": a.get("timeout")});
    c.call(req)?;
    println!("AgentMesh arrestato");
    Ok(())
}

fn status(repo: &Repo, as_json: bool) -> Result<(), Fail> {
    let v = user(repo)?.call(json!({"op": "status"}))?;
    if as_json {
        println!("{v}");
    } else {
        println!("{}", chat::status_line(&v));
    }
    Ok(())
}

fn say(repo: &Repo, a: &Args) -> Result<(), Fail> {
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
        let to: Vec<&str> = v["to"].as_array().map(|x| x.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let dest = if to.is_empty() { "pubblicato".to_string() } else { format!("→ {}", to.join(", ")) };
        println!("{} {dest}", v["id"].as_str().unwrap_or("?"));
    }
    Ok(())
}

fn instructions(agent: &str) {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "AgentMesh.exe".into());
    let opencode = json!({"mcp": {"agentmesh": {"type": "local", "command": [&exe, "mcp", "--agent", agent], "enabled": true}}});
    let hook = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": format!("\"{exe}\" inbox {agent} --hook")}]}]}});
    print!(
        "{rules}

Setup (una volta per agente, dalla cartella del repository, con il broker avviato):
  AgentMesh.exe add {agent} --provider <claude|copilot|opencode>

Claude Code:
  claude mcp add agentmesh -- \"{exe}\" mcp --agent {agent}
  opzionale, per non chiudere il turno con menzioni non lette, in .claude/settings.local.json:
  {hook}

Copilot CLI (il campo instructions arriva al modello solo con questo flag):
  copilot mcp add agentmesh -- \"{exe}\" mcp --agent {agent}
  copilot --allow-all-mcp-server-instructions

OpenCode (configurazione di progetto, opencode.json nella radice del repository):
  {opencode}
",
        rules = mcp::agent_rules(agent)
    );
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

fn inbox(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let agent = a.pos.first().map(String::as_str);
    if a.has("hook") {
        let agent = agent.ok_or_else(|| Fail::Usage("inbox --hook: manca l'agent-id".into()))?;
        return inbox_hook(repo, agent);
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

fn agents(repo: &Repo, as_json: bool) -> Result<(), Fail> {
    let v = user(repo)?.call(json!({"op": "agents"}))?;
    if as_json {
        println!("{v}");
        return Ok(());
    }
    let list = v["agents"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        println!("nessun agente registrato (AgentMesh.exe add <id> --provider <p>)");
    }
    for x in list {
        println!(
            "{:<14} {:<10} {:<8} cursore {}",
            x["id"].as_str().unwrap_or(""),
            x["provider"].as_str().unwrap_or(""),
            if x["online"] == Value::Bool(true) { "online" } else { "offline" },
            x["cursor"]
        );
    }
    Ok(())
}

fn add(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let id = a.pos.first().ok_or_else(|| Fail::Usage("add: manca l'agent-id".into()))?;
    let provider = a.get("provider").ok_or_else(|| Fail::Usage("add: manca --provider".into()))?;
    let v = user(repo)?.call(json!({"op": "add", "agent": id, "provider": provider}))?;
    println!(
        "agente {} registrato (provider {}). Il token è in .agentmesh/tokens.json, ignorato da git.",
        v["agent"].as_str().unwrap_or(id),
        provider
    );
    Ok(())
}
