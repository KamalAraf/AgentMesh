//! Command-line interface: arguments, dispatch and exit codes.

mod broker;
mod doctor;
pub(crate) use broker::start_detached;
mod logs;
mod merge;
mod messages;
mod node;
mod roles;
mod setup;
mod tasks;

use crate::client::{Client, ClientError, Ident};
use crate::repo::Repo;
use std::collections::HashMap;
use std::process::ExitCode;

const USAGE: &str = "AgentMesh: shared chat and local coordination between AI agents

Usage: agentmesh <command> [options]

  start [--background] [--json]        start the broker (if not running) and open the chat
  stop [--drain [--timeout 10m]|--force] [--json]
                                       stop the broker
  status [--json]                      broker status
  chat                                 open the chat on the running broker
  say <text|-> [--room R] [--reply msg-N] [--agent ID] [--ref R] [--json]
                                       post a message (@agent-id to mention; - reads stdin)
  inbox [agent-id | --agent ID] [--peek] [--wait S] [--limit N] [--room R --before N] [--json]
                                       without agent: latest messages; with agent: its stream
  agents [--json]                      registered agents
  role list|add <n> [--desc T]|show [n]|set <agent> <n>|clear <agent>|note <n> <text>|rm <n> [--json]
                                        manage agent roles
  summary [--json]                     project summary: situation written by agents, and status
                                       (with the broker stopped, reads .agentmesh/AgentMesh-summary.md)
  add <agent-id> --provider <cli> [--json]
                                       register an agent and generate its token
  mcp [--agent <id> | --provider <cli>] [--repo <path>]
                                       MCP stdio server (started by the AI client, not the user);
                                       without --agent it uses AGENTMESH_AGENT, otherwise an
                                       automatic id <cli>-N
  setup <cli|all|none>                 install AgentMesh in a CLI: claude, copilot, opencode, gemini,
                                       qwen, codex, cursor, kiro, droid (all: those installed;
                                       none: only the executable and PATH)
  instructions [--agent <id>]          rules for agents and MCP setup commands
  inbox [agent-id] --hook              for the Stop hook (Claude Code, Copilot CLI): blocks ending
                                       the turn only if there are new mentions

  task new <title> --paths a,b [--depends task-1,task-2] [--done-when T] [--reviewer ID] [--role R]
  task list | show|diff <task>         diff: the task's changes, for review
  task claim|done|retry <task> --agent ID     claim, hand in or resume a task
  task block <task> <reason> [--agent ID]     stop the work (then retry or release)
  task release <task> [--agent ID | --force [--yes]]
                                       free the lease (the user with --force)
  task spawn <task> [--to <cli>[@node|@auto]] [--note T] [--yes]
                                       hand the task to a new headless agent of the CLI (claude,
                                       copilot, opencode, gemini, qwen, codex or [providers.<cli>])
                                       that restarts from its worktree; @node runs it on that
                                       device, @auto on the least busy one
  task cancel <task>                   cancel the task (the user only)
  task paths <task> [--add a,b] [--rm a]
                                       change the files of the task (the user only)
  logs <task> [--follow]               headless worker log of the task's newest run
  review <task> approve|changes <note> [--agent ID]
                                       review verdict (reviewer different from the assignee)
  merge preview                        simulate the cumulative merge of the approved tasks
  merge apply [--yes]                  apply the preview to the base branch (never push)
  merge drop <resolve-task>            discard a stale resolve (the user only)
  node add <name>|rm <name>|list [--json]
                                       devices that run helpers for this broker (needs [hub] listen)
  node join <hub-ip:port> --name N --token T | node run
                                       on the device, in a clone: join the hub, then serve it
  doctor [--json]                      read-only diagnostics, with the command that fixes each problem
  version                              version

Options: --name value or --name=value; unknown options are a usage error (exit 2).
task cancel, task paths, task release --force, merge apply --yes and stop --force: only the user, from their terminal.
There is one broker per git repository; only the MCP bridge of an already used project restarts it by itself.";

/// Options that take a value.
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
    "add",
    "rm",
    "name",
    "token",
];

/// Options each command accepts; `None` for an unknown command.
fn flags_of(cmd: &str) -> Option<&'static [&'static str]> {
    let flags: &[&str] = match cmd {
        "start" => &["background", "json"],
        "stop" => &["drain", "timeout", "force", "json"],
        "status" | "agents" | "summary" | "doctor" => &["json"],
        "say" => &["room", "reply", "agent", "ref", "json"],
        "inbox" => &["agent", "peek", "wait", "limit", "room", "before", "hook", "json"],
        "role" => &["desc", "json"],
        "add" => &["provider", "json"],
        "mcp" => &["agent", "provider", "repo"],
        "instructions" => &["agent"],
        "task" => &[
            "paths",
            "depends",
            "done-when",
            "reviewer",
            "role",
            "agent",
            "force",
            "yes",
            "to",
            "note",
            "add",
            "rm",
            "json",
        ],
        "review" => &["agent", "json"],
        "node" => &["name", "token", "json"],
        "merge" => &["yes", "json"],
        "logs" => &["follow"],
        "help" | "-h" | "--help" | "version" | "--version" | "-V" | "__broker" | "chat" | "setup" => &[],
        _ => return None,
    };
    Some(flags)
}

struct Args {
    pos: Vec<String>,
    flags: HashMap<String, String>,
}

impl Args {
    /// Accepts `--flag value` and `--flag=value`; rejects options `cmd` does not know.
    fn parse(cmd: &str, raw: &[String]) -> Result<Args, String> {
        let allowed = flags_of(cmd).ok_or_else(|| format!("unknown command: '{cmd}'"))?;
        let mut pos = Vec::new();
        let mut flags = HashMap::new();
        let mut it = raw.iter();
        while let Some(a) = it.next() {
            let Some(f) = a.strip_prefix("--") else {
                pos.push(a.clone());
                continue;
            };
            let (name, inline) = f.split_once('=').map_or((f, None), |(n, v)| (n, Some(v)));
            if !allowed.contains(&name) {
                let near = allowed.iter().filter(|a| distance(a, name) <= 2).min_by_key(|a| distance(a, name));
                let hint = near.map(|a| format!(" (did you mean --{a}?)")).unwrap_or_default();
                return Err(format!("{cmd}: unknown option --{name}{hint}"));
            }
            let v = match (VALUE_FLAGS.contains(&name), inline) {
                (true, Some(v)) => v.to_string(),
                (true, None) => it.next().ok_or_else(|| format!("--{name} requires a value"))?.clone(),
                (false, Some(_)) => return Err(format!("--{name} takes no value")),
                (false, None) => String::new(),
            };
            flags.insert(name.to_string(), v);
        }
        Ok(Args { pos, flags })
    }
    fn has(&self, f: &str) -> bool {
        self.flags.contains_key(f)
    }
    fn get(&self, f: &str) -> Option<&str> {
        self.flags.get(f).map(String::as_str)
    }
    fn num(&self, f: &str) -> Result<Option<u64>, Fail> {
        self.get(f)
            .map(|v| v.parse::<u64>().map_err(|_| Fail::Usage(format!("--{f}: invalid number '{v}'"))))
            .transpose()
    }
}

/// Edit distance between two option names, for "did you mean".
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The help lines of `cmd`, only those of `cmd sub` when it has its own, with their continuations.
fn usage_of(cmd: &str, sub: Option<&str>) -> String {
    // Command lines are indented by two spaces, their continuations by more.
    let mut entries: Vec<(Vec<&str>, String)> = Vec::new();
    for line in USAGE.lines() {
        if line.starts_with("   ") {
            if let Some((_, text)) = entries.last_mut() {
                text.push('\n');
                text.push_str(line);
            }
        } else if let Some(rest) = line.strip_prefix("  ") {
            entries.push((rest.split_whitespace().collect(), line.to_string()));
        }
    }
    let names_sub = |w: &[&str]| {
        let mut names = w.iter().skip(1).take_while(|x| !x.starts_with(['<', '[', '-']));
        sub.is_some_and(|s| names.any(|x| x.split('|').any(|p| p == s)))
    };
    let of_cmd: Vec<_> = entries.iter().filter(|(w, _)| w.first() == Some(&cmd)).collect();
    let of_sub: Vec<_> = of_cmd.iter().filter(|(w, _)| names_sub(w)).collect();
    let pick: Vec<&str> = if of_sub.is_empty() {
        of_cmd.iter().map(|(_, t)| t.as_str()).collect()
    } else {
        of_sub.iter().map(|(_, t)| t.as_str()).collect()
    };
    pick.join("\n")
}

/// Guard rail, not security: an agent running the exe must not act as the user for these actions.
fn user_only(what: &str) -> Result<(), Fail> {
    use std::io::IsTerminal;
    // AGENTMESH_AS_USER: for the integration tests, whose stdin is never a console. Debug builds
    // only: in a release any agent with a shell could set it.
    if cfg!(debug_assertions) && std::env::var_os("AGENTMESH_AS_USER").is_some() {
        return Ok(());
    }
    if std::env::var_os("AGENTMESH_AGENT").is_some() || !std::io::stdin().is_terminal() {
        return Err(Fail::Other(format!("{what}: only the user may run this, from their own terminal")));
    }
    Ok(())
}

enum Fail {
    Usage(String),
    Offline,
    /// Broker error, with its stable code (for `--json`).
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

    /// Stable code and exit code.
    fn code(&self) -> (&str, u8) {
        match self {
            Fail::Usage(_) => ("usage", 2),
            Fail::Offline => ("server_offline", 3),
            Fail::Api { code, .. } => (code, 1),
            Fail::Other(_) => ("error", 1),
        }
    }
}

/// Split a line into words like a minimal shell: spaces as separators, double quotes
/// to keep words together (`"two words"`).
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
        return Err("unclosed quotes".into());
    }
    if any {
        words.push(cur);
    }
    Ok(words)
}

/// `/task`, `/review` and `/merge` commands from the chat: same syntax as the CLI, always as the user.
pub(crate) fn chat_command(name: &str, line: &str, c: &mut Client) -> Result<(), String> {
    let a = Args::parse(name, &split_words(line)?)?;
    if a.get("agent").is_some() {
        return Err("in chat you act as the user: --agent is only used from the terminal".into());
    }
    match name {
        "task" => tasks::from_chat(&a, c),
        _ => merge::from_chat(name, &a, c),
    }
    .map_err(|f| f.message())
}

/// CLI entry point: parse the arguments and run the command.
pub fn run() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = raw.first().cloned() else {
        println!("{USAGE}");
        return ExitCode::from(2);
    };
    let result = Args::parse(&cmd, &raw[1..]).map_err(Fail::Usage).and_then(|args| dispatch(&cmd, &args));
    let Err(f) = result else { return ExitCode::SUCCESS };
    let (code, exit) = f.code();
    if raw.iter().any(|a| a == "--json") {
        // With --json errors are also a JSON line on stdout, for scripts.
        println!("{}", serde_json::json!({"ok": false, "error": code, "message": f.message()}));
    } else {
        match &f {
            Fail::Usage(m) => {
                let sub = raw.get(1).map(String::as_str).filter(|s| !s.starts_with('-'));
                let usage = usage_of(&cmd, sub);
                let usage = if usage.is_empty() { String::new() } else { format!("usage:\n{usage}\n") };
                eprintln!("{m}\n{usage}all commands: agentmesh help");
            }
            Fail::Offline => eprintln!("{}", f.message()),
            _ => eprintln!("error: {}", f.message()),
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
        "doctor" => doctor::run(a),
        "chat" => crate::chat::run(&find_repo()?).map_err(Fail::Other),
        "say" => messages::say(&find_repo()?, a),
        // The hook runs in every CLI session: outside a repository it does nothing.
        "inbox" if a.has("hook") => find_repo().map_or(Ok(()), |r| messages::inbox(&r, a)),
        "inbox" => messages::inbox(&find_repo()?, a),
        "agents" => messages::agents(&find_repo()?, a.has("json")),
        "role" => roles::run(&find_repo()?, a),
        "summary" => messages::summary(&find_repo()?, a.has("json")),
        "add" => messages::add(&find_repo()?, a),
        "task" => tasks::run(&find_repo()?, a),
        "review" => merge::review(&find_repo()?, a),
        "merge" => merge::merge(&find_repo()?, a),
        "node" => node::run(&find_repo()?, a),
        "logs" => logs::run(&find_repo()?, a),
        "mcp" => {
            // Clients start plugin servers in the plugin folder; Claude Code names the project in CLAUDE_PROJECT_DIR.
            // Only for Claude: other CLIs started from a Claude Code terminal inherit the variable.
            let project = (a.get("provider") == Some("claude"))
                .then(|| std::env::var_os("CLAUDE_PROJECT_DIR"))
                .flatten()
                .filter(|v| !v.is_empty());
            let cwd = match a.get("repo").map(std::path::PathBuf::from).or(project.map(std::path::PathBuf::from)) {
                Some(p) => p,
                None => std::env::current_dir().map_err(|e| Fail::Other(e.to_string()))?,
            };
            // Without an explicit id the bridge asks the broker for one for its provider (`--provider`).
            let agent = crate::identity::explicit(a.get("agent"));
            let provider = a.get("provider").map(String::from);
            if agent.is_none() && provider.is_none() {
                return Err(Fail::Usage(
                    "mcp: --agent <id>, the AGENTMESH_AGENT variable or --provider <cli> is required".into(),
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
        other => Err(Fail::Usage(format!("unknown command: '{other}'"))),
    }
}

fn user(repo: &Repo) -> Result<Client, Fail> {
    Ok(Client::connect(repo, &Ident::User)?)
}

/// Client with the identity of the given agent (token from .agentmesh/tokens.json) or of the user.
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
        assert_eq!(split_words(r#"new "two words" --paths src"#).unwrap(), ["new", "two words", "--paths", "src"]);
        assert_eq!(split_words("  a   b ").unwrap(), ["a", "b"]);
        assert_eq!(split_words(r#"x """#).unwrap(), ["x", ""]);
        assert!(split_words(r#"a "b"#).is_err());
    }

    #[test]
    fn usage_errors_show_only_the_command_and_a_close_option() {
        let e = Args::parse("task", &["new".into(), "x".into(), "--path".into(), "a".into()]).err().unwrap();
        assert_eq!(e, "task: unknown option --path (did you mean --paths?)");
        assert!(Args::parse("say", &["--bogus".into()]).err().unwrap().ends_with("--bogus"));
        assert!(usage_of("task", Some("new")).starts_with("  task new <title> --paths"));
        assert_eq!(
            usage_of("task", Some("diff")),
            "  task list | show|diff <task>         diff: the task's changes, for review"
        );
        let stop = usage_of("stop", None);
        assert!(stop.starts_with("  stop [--drain") && stop.ends_with("stop the broker"), "{stop}");
        assert_eq!(usage_of("task", Some("nope")).lines().filter(|l| l.starts_with("  task")).count(), 8);
        assert_eq!(usage_of("nope", None), "");
    }
}
