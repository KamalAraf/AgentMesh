//! Interfaccia a riga di comando: argomenti, dispatch e codici di uscita.

mod broker;
pub(crate) use broker::start_detached;
mod merge;
mod messages;
mod roles;
mod setup;
mod tasks;

use crate::client::{Client, ClientError, Ident};
use crate::repo::Repo;
use std::collections::HashMap;
use std::process::ExitCode;

const USAGE: &str = "AgentMesh: chat condivisa e coordinamento locale tra agenti AI

Uso: agentmesh <comando> [opzioni]

  start [--background] [--json]        avvia il broker (se non è già attivo) e apre la chat
  stop [--drain [--timeout 10m]|--force] [--json]
                                       arresta il broker
  status [--json]                      stato del broker
  chat                                 apre la chat sul broker già attivo
  say <testo> [--room R] [--reply msg-N] [--agent ID] [--ref R] [--json]
                                       pubblica un messaggio (@agent-id per menzionare)
  inbox [agent-id] [--peek] [--wait S] [--limit N] [--room R --before N] [--json]
                                       senza agente: ultimi messaggi; con agente: il suo stream
  agents [--json]                      agenti registrati
  role list|add <n> [--desc T]|show [n]|set <agent> <n>|clear <agent>|note <n> <testo>|rm <n> [--json]
                                        gestisce i ruoli degli agenti
  summary [--json]                     riassunto del progetto: situazione scritta dagli agenti e stato
                                       (con il broker spento legge .agentmesh/AgentMesh-summary.md)
  add <agent-id> --provider <claude|copilot|opencode|...> [--json]
                                       registra un agente e ne genera il token
  mcp [--agent <id> | --provider <cli>] [--repo <path>]
                                       server MCP stdio (lo avvia il client AI, non l'utente);
                                       senza --agent usa AGENTMESH_AGENT, altrimenti un id
                                       automatico <cli>-N
  setup <claude|copilot|opencode|all>  installa il plugin AgentMesh nella CLI dell'agente
  instructions [--agent <id>]          regole per gli agenti e comandi di setup MCP
  inbox [agent-id] --hook              per l'hook Stop (Claude Code, Copilot CLI): blocca la chiusura
                                       del turno solo se ci sono menzioni nuove

  task new <titolo> --paths a,b [--depends task-1,task-2] [--done-when T] [--reviewer ID] [--role R]
  task list | show <task>
  task claim|done|retry <task> --agent ID     prende, consegna o riprende un task
  task block <task> <motivo> [--agent ID]     ferma il lavoro (poi retry o release)
  task release <task> [--agent ID | --force [--yes]]
                                       libera la lease (l'utente con --force)
  task spawn <task> [--to <cli>] [--note T] [--yes]
                                       affida il task a un nuovo agente headless della CLI (claude,
                                       copilot, opencode) che riparte dal suo worktree
  task cancel <task>                   annulla il task (solo l'utente)
  review <task> approve|changes <nota> [--agent ID]
                                       verdetto di review (reviewer diverso dall'assegnatario)
  merge preview                        simula l'integrazione cumulativa dei task approvati
  merge apply [--yes]                  applica il preview sul branch base (mai push)
  version                              versione

Il broker è uno per repository git; lo riavvia da solo solo il bridge MCP di un progetto già usato.";

/// Opzioni che prendono un valore.
const VALUE_FLAGS: &[&str] = &[
    "room",
    "reply",
    "agent",
    "ref",
    "limit",
    "before",
    "wait",
    "provider",
    "timeout",
    "repo",
    "paths",
    "depends",
    "done-when",
    "reviewer",
    "role",
    "to",
    "note",
    "desc",
];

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
    /// Errore del broker, con il suo codice stabile (per `--json`).
    Api {
        code: String,
        message: String,
    },
    Other(String),
}

impl From<ClientError> for Fail {
    fn from(e: ClientError) -> Self {
        match e {
            ClientError::Offline => Fail::Offline,
            ClientError::Api { code, message } => Fail::Api { code, message },
            other => Fail::Other(other.to_string()),
        }
    }
}

impl From<String> for Fail {
    fn from(e: String) -> Self {
        Fail::Other(e)
    }
}

impl Fail {
    fn message(&self) -> String {
        match self {
            Fail::Usage(m) | Fail::Other(m) => m.clone(),
            Fail::Api { code, message } => format!("{code}: {message}"),
            Fail::Offline => ClientError::Offline.to_string(),
        }
    }

    /// Codice stabile ed exit code.
    fn code(&self) -> (&str, u8) {
        match self {
            Fail::Usage(_) => ("usage", 2),
            Fail::Offline => ("server_offline", 3),
            Fail::Api { code, .. } => (code, 1),
            Fail::Other(_) => ("error", 1),
        }
    }
}

/// Divide una riga in parole come una shell minima: spazi come separatori, virgolette doppie
/// per tenere insieme le parole (`"due parole"`).
fn split_words(line: &str) -> Result<Vec<String>, String> {
    let (mut words, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    words.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if quoted {
        return Err("virgolette non chiuse".into());
    }
    if any {
        words.push(cur);
    }
    Ok(words)
}

/// Comandi `/task`, `/review` e `/merge` dalla chat: stessa sintassi della CLI, sempre come utente.
pub(crate) fn chat_command(name: &str, line: &str, c: &mut Client) -> Result<(), String> {
    let a = Args::parse(&split_words(line)?)?;
    if a.get("agent").is_some() {
        return Err("in chat agisci come utente: --agent si usa solo da terminale".into());
    }
    match name {
        "task" => tasks::from_chat(&a, c),
        _ => merge::from_chat(name, &a, c),
    }
    .map_err(|f| f.message())
}

/// Punto d'ingresso della CLI: interpreta gli argomenti ed esegue il comando.
pub fn run() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = raw.first().cloned() else {
        println!("{USAGE}");
        return ExitCode::from(2);
    };
    let result = Args::parse(&raw[1..]).map_err(Fail::Usage).and_then(|args| dispatch(&cmd, &args));
    let Err(f) = result else { return ExitCode::SUCCESS };
    let (code, exit) = f.code();
    if raw.iter().any(|a| a == "--json") {
        // Con --json anche gli errori sono una riga JSON su stdout, per gli script.
        println!("{}", serde_json::json!({"ok": false, "error": code, "message": f.message()}));
    } else {
        match &f {
            Fail::Usage(m) => eprintln!("{m}\n\n{USAGE}"),
            Fail::Offline => eprintln!("{}", f.message()),
            _ => eprintln!("errore: {}", f.message()),
        }
    }
    ExitCode::from(exit)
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
        "start" => broker::start(&find_repo()?, a),
        "stop" => broker::stop(&find_repo()?, a),
        "status" => broker::status(&find_repo()?, a.has("json")),
        "chat" => crate::chat::run(&find_repo()?).map_err(Fail::Other),
        "say" => messages::say(&find_repo()?, a),
        // L'hook gira in ogni sessione della CLI: fuori da un repository non fa nulla.
        "inbox" if a.has("hook") => find_repo().map_or(Ok(()), |r| messages::inbox(&r, a)),
        "inbox" => messages::inbox(&find_repo()?, a),
        "agents" => messages::agents(&find_repo()?, a.has("json")),
        "role" => roles::run(&find_repo()?, a),
        "summary" => messages::summary(&find_repo()?, a.has("json")),
        "add" => messages::add(&find_repo()?, a),
        "task" => tasks::run(&find_repo()?, a),
        "review" => merge::review(&find_repo()?, a),
        "merge" => merge::merge(&find_repo()?, a),
        "mcp" => {
            let cwd = match a.get("repo") {
                Some(p) => std::path::PathBuf::from(p),
                None => std::env::current_dir().map_err(|e| Fail::Other(e.to_string()))?,
            };
            // Senza id esplicito il bridge ne chiede uno al broker per il suo provider (`--provider`).
            let agent = crate::identity::explicit(a.get("agent"));
            let provider = a.get("provider").map(String::from);
            if agent.is_none() && provider.is_none() {
                return Err(Fail::Usage(
                    "mcp: serve --agent <id>, la variabile AGENTMESH_AGENT o --provider <cli>".into(),
                ));
            }
            let repo = crate::repo::discover(&cwd);
            crate::mcp::run(repo, agent, provider).map_err(Fail::Other)
        }
        "setup" => setup::setup(a.pos.first().map(String::as_str)).map_err(Fail::Other),
        "instructions" => {
            setup::instructions(a.get("agent").unwrap_or("<agent-id>"));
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
            let token = crate::client::load_token(repo, id)?;
            Ok(Client::connect(repo, &Ident::Agent { id: id.to_string(), token, session: false })?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_with_quotes() {
        assert_eq!(split_words(r#"new "due parole" --paths src"#).unwrap(), ["new", "due parole", "--paths", "src"]);
        assert_eq!(split_words("  a   b ").unwrap(), ["a", "b"]);
        assert_eq!(split_words(r#"x """#).unwrap(), ["x", ""]);
        assert!(split_words(r#"a "b"#).is_err());
    }
}
