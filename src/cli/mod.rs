//! Interfaccia a riga di comando: argomenti, dispatch e codici di uscita.

mod broker;
mod messages;
mod setup;

use crate::client::{Client, ClientError, Ident};
use crate::repo::Repo;
use std::collections::HashMap;
use std::process::ExitCode;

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

pub(crate) struct Args {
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

pub(crate) enum Fail {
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


/// Punto d'ingresso della CLI: interpreta gli argomenti ed esegue il comando.
pub fn run() -> ExitCode {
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
    crate::repo::discover(&cwd).map_err(Fail::Other)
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
            crate::broker::run(repo).map_err(Fail::Other)
        }
        "start" => broker::start(&find_repo()?, a.has("background")),
        "stop" => broker::stop(&find_repo()?, a),
        "status" => broker::status(&find_repo()?, a.has("json")),
        "chat" => crate::chat::run(&find_repo()?).map_err(Fail::Other),
        "say" => messages::say(&find_repo()?, a),
        "inbox" => messages::inbox(&find_repo()?, a),
        "agents" => messages::agents(&find_repo()?, a.has("json")),
        "add" => messages::add(&find_repo()?, a),
        "mcp" => {
            let agent = a.get("agent").ok_or_else(|| Fail::Usage("mcp: manca --agent <id>".into()))?;
            let cwd = match a.get("repo") {
                Some(p) => std::path::PathBuf::from(p),
                None => std::env::current_dir().map_err(|e| Fail::Other(e.to_string()))?,
            };
            // Il bridge parte anche fuori da un repository: i tool spiegheranno il problema al modello.
            crate::mcp::run(crate::repo::discover(&cwd), agent.to_string()).map_err(Fail::Other)
        }
        "instructions" => {
            setup::instructions(a.get("agent").unwrap_or("<agent-id>"));
            Ok(())
        }
        other => Err(Fail::Usage(format!("comando sconosciuto: '{other}'"))),
    }
}

pub(super) fn user(repo: &Repo) -> Result<Client, Fail> {
    Ok(Client::connect(repo, &Ident::User)?)
}

/// Client con l'identità dell'agente indicato (token da .agentmesh/tokens.json) oppure dell'utente.
pub(super) fn as_who(repo: &Repo, agent: Option<&str>) -> Result<Client, Fail> {
    match agent {
        None => user(repo),
        Some(id) => {
            let token = crate::client::load_token(repo, id)?;
            Ok(Client::connect(repo, &Ident::Agent { id: id.to_string(), token, session: false })?)
        }
    }
}
