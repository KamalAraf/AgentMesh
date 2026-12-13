//! Worker headless: config degli agenti (`.agentmesh/agentmesh.toml`), risoluzione
//! dell'eseguibile (anche dietro gli shim `.cmd` di npm), prompt e avvio dentro un Job Object.
//! Il prompt passa sempre da stdin: mai in una riga di comando, mai attraverso una shell.

use crate::repo::Repo;
use crate::task::Task;
use crate::win::{self, Job};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const DEFAULT_TIMEOUT_S: u64 = 20 * 60;

/// Flag che tolgono ogni controllo dei permessi: mai un default, segnalati in `agents`.
const ALLOW_ALL_FLAGS: &[&str] =
    &["--allow-all-tools", "--allow-all", "--yolo", "--dangerously-skip-permissions", "--allow-all-paths"];

const DEFAULT_DENY_PATHS: &[&str] = &[".env*", "*.pem", "*.key"];

/// Worker predefiniti degli aiutanti: prompt da stdin, permessi limitati a MCP, file e git.
const PRESETS: &[(&str, &[&str])] = &[
    (
        "claude",
        &["claude", "-p", "--allowedTools", "mcp__plugin_agentmesh_agentmesh__*,Bash(git:*),Read,Write,Edit,Glob,Grep"],
    ),
    (
        "copilot",
        &[
            "copilot",
            "--no-color",
            "--allow-tool",
            "agentmesh",
            "--allow-tool",
            "write",
            "--allow-tool",
            "shell(git:*)",
        ],
    ),
    // --standalone: un server OpenCode tutto suo, che eredita AGENTMESH_AGENT.
    ("opencode", &["opencode", "run", "--standalone"]),
];

/// Frasi con cui le CLI segnalano limiti di uso o crediti finiti (confronto in minuscolo).
const LIMIT_MARKERS: &[&str] = &[
    "rate limit",
    "rate_limit",
    "ratelimit",
    "usage limit",
    "limit reached",
    "limit exceeded",
    "quota",
    "out of credit",
    "insufficient credit",
    "credits exhausted",
    "no credits",
    "credit balance",
    "too many requests",
    "insufficient balance",
    "billing",
    "out of tokens",
];

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Config {
    /// File segreti: mai nei commit dei task, mai letti dai worker.
    #[serde(default)]
    deny_paths: Option<Vec<String>>,
    #[serde(default)]
    agents: BTreeMap<String, AgentConfig>,
    /// Worker degli aiutanti creati con `task spawn`, per CLI; senza voce valgono i default.
    #[serde(default)]
    providers: BTreeMap<String, AgentConfig>,
    /// CLI da provare, in ordine, quando un worker si ferma per limiti o crediti esauriti.
    #[serde(default)]
    failover: Option<Vec<String>>,
    /// Ogni quanti eventi chiedere a un agente di aggiornare il riassunto (0: mai).
    #[serde(default)]
    summary_every: Option<u32>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// argv del worker; segnaposto per singolo argomento: {worktree}, {task}, {agent}.
    pub worker: Vec<String>,
    #[serde(default)]
    pub timeout: Option<String>,
    /// Riavvia il worker anche quando una review chiede modifiche.
    #[serde(default)]
    pub auto_start: bool,
}

impl AgentConfig {
    pub fn timeout_s(&self) -> u64 {
        self.timeout.as_deref().and_then(crate::model::parse_duration_s).unwrap_or(DEFAULT_TIMEOUT_S)
    }

    pub fn allow_all_flags(&self) -> Vec<String> {
        self.worker.iter().filter(|a| ALLOW_ALL_FLAGS.contains(&a.as_str())).cloned().collect()
    }
}

pub fn config_path(repo: &Repo) -> PathBuf {
    repo.dir.join("agentmesh.toml")
}

fn load(repo: &Repo) -> Result<Config, String> {
    let path = config_path(repo);
    match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{} non valido: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Pattern `deny_paths`; con una config illeggibile valgono i default (mai meno protezione).
pub fn deny_paths(repo: &Repo) -> Vec<String> {
    load(repo)
        .ok()
        .and_then(|c| c.deny_paths)
        .unwrap_or_else(|| DEFAULT_DENY_PATHS.iter().map(|s| s.to_string()).collect())
}

/// Config del worker di un agente; None se l'agente non ha un worker (agente MCP).
pub fn agent_config(repo: &Repo, agent: &str) -> Result<Option<AgentConfig>, String> {
    let path = config_path(repo);
    let cfg = load(repo)?;
    match cfg.agents.get(agent) {
        Some(a) if a.worker.is_empty() => Err(format!("{}: worker di '{agent}' vuoto", path.display())),
        other => Ok(other.cloned()),
    }
}

/// Worker di un aiutante della CLI `provider`: `[providers.<cli>]` oppure il default.
pub fn provider_config(repo: &Repo, provider: &str) -> Result<AgentConfig, String> {
    if let Some(c) = load(repo)?.providers.remove(provider) {
        return if c.worker.is_empty() { Err(format!("worker di [providers.{provider}] vuoto")) } else { Ok(c) };
    }
    let (_, argv) = PRESETS
        .iter()
        .find(|(p, _)| *p == provider)
        .ok_or_else(|| format!("nessun worker per '{provider}': aggiungi [providers.{provider}] in agentmesh.toml"))?;
    Ok(AgentConfig { worker: argv.iter().map(|a| a.to_string()).collect(), timeout: None, auto_start: false })
}

/// Ogni quanti eventi si chiede il riassunto a un agente; letto all'avvio del broker.
pub fn summary_every(repo: &Repo) -> u32 {
    load(repo).ok().and_then(|c| c.summary_every).unwrap_or(40)
}

/// CLI per il failover, nell'ordine scelto (default: le tre con un preset).
pub fn failover_order(repo: &Repo) -> Vec<String> {
    load(repo).ok().and_then(|c| c.failover).unwrap_or_else(|| PRESETS.iter().map(|(p, _)| p.to_string()).collect())
}

/// La CLI dell'aiutante si può avviare? (config valida e programma trovato)
pub fn available(repo: &Repo, provider: &str) -> Result<AgentConfig, String> {
    let c = provider_config(repo, provider)?;
    resolve_program(&c.worker[0])?;
    Ok(c)
}

/// L'output di un worker fallito indica limiti di uso o crediti esauriti?
pub fn looks_like_limit(text: &str) -> bool {
    let t = text.to_lowercase();
    LIMIT_MARKERS.iter().any(|m| t.contains(m))
}

/// Sostituisce i segnaposto argomento per argomento (nessuna shell, nessuna concatenazione).
pub fn expand(argv: &[String], worktree: &Path, task: &str, agent: &str) -> Vec<String> {
    let wt = worktree.display().to_string();
    argv.iter().map(|a| a.replace("{worktree}", &wt).replace("{task}", task).replace("{agent}", agent)).collect()
}

/// Dallo shim `.cmd` di npm al vero eseguibile: `node <script.js>` oppure `<programma>.exe`.
fn parse_npm_shim(text: &str, dir: &Path) -> Option<(PathBuf, Vec<String>)> {
    let line = text.lines().rev().find(|l| l.contains("%*"))?;
    let target = line.split('"').skip(1).step_by(2).filter(|q| q.contains("%dp0%")).last()?;
    let target = PathBuf::from(target.replace("%dp0%", &dir.display().to_string()));
    let ext = target.extension()?.to_ascii_lowercase();
    if ext == "exe" {
        return Some((target, vec![]));
    }
    if ext == "js" || ext == "mjs" || ext == "cjs" {
        let local = dir.join("node.exe");
        let node = if local.exists() { local } else { find_in_path("node.exe")? };
        return Some((node, vec![target.display().to_string()]));
    }
    None
}

fn find_in_path(file: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(file)).find(|p| p.is_file())
}

/// Programma e argomenti iniziali per `name`: un `.exe` diretto, oppure quello dietro lo shim.
pub fn resolve_program(name: &str) -> Result<(PathBuf, Vec<String>), String> {
    let p = Path::new(name);
    let candidate = if p.components().count() > 1 || p.extension().is_some() {
        Some(p.to_path_buf()).filter(|p| p.is_file())
    } else {
        find_in_path(&format!("{name}.exe")).or_else(|| find_in_path(&format!("{name}.cmd")))
    };
    let path = candidate.ok_or_else(|| format!("'{name}' non trovato nel PATH"))?;
    let ext = path.extension().map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    if ext == "cmd" || ext == "bat" {
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new("."));
        return parse_npm_shim(&text, dir).ok_or_else(|| {
            format!(
                "{} è uno script che AgentMesh non sa risolvere: in worker indica l'eseguibile reale",
                path.display()
            )
        });
    }
    Ok((path, vec![]))
}

/// Il prompt del worker: task, regole e messaggi non letti del thread.
/// `role`: nome del ruolo dell'agente e path del suo file (regole e memoria), se ne ha uno.
pub fn prompt(
    t: &Task,
    agent: &str,
    role: Option<(&str, &Path)>,
    worktree: &Path,
    unread: &str,
    deny: &[String],
) -> String {
    let mut s = format!(
        "Sei {agent}, un agente headless di AgentMesh. Lavora in autonomia sul task qui sotto, poi termina.\n\n\
Task: {id} - {title}\n",
        id = t.id,
        title = t.title
    );
    if !t.done_when.is_empty() {
        s += &format!("Fatto quando: {}\n", t.done_when);
    }
    if let Some((name, file)) = role {
        // Solo il path: il prompt resta piccolo e il file si legge se serve.
        s += &format!(
            "Ruolo: {name}. Regole e memoria del ruolo: {} (leggilo prima di iniziare, se esiste).\n",
            file.display()
        );
    }
    s += &format!(
        "Cartella di lavoro (worktree git, già la tua directory corrente): {wt}\n\
Branch: {branch}\n\
File che puoi modificare: {paths}\n\n\
Regole:\n\
- Modifica solo quei file e solo in questo worktree. Non cambiare branch, niente push, pull, pull request o API di GitHub.\n\
- Non leggere, copiare né committare file segreti ({deny}).\n\
- Committa il lavoro con git in questo worktree, con l'identità git già configurata (non cambiarla) e senza \
trailer Co-authored-by; aggiungi al messaggio il trailer `AgentMesh-Agent: {agent}`.\n\
- Il worktree può contenere lavoro di chi aveva il task prima di te: guarda `git log` e `git status` e \
continua da lì, senza rifare ciò che è già committato.\n\
- Quando hai finito termina con un breve riepilogo: AgentMesh lo pubblica nel thread del task e manda il \
lavoro in review. Se non riesci a completarlo, spiega perché e termina.\n",
        wt = worktree.display(),
        branch = t.branch.as_deref().unwrap_or("?"),
        paths = t.paths.join(", "),
        deny = deny.join(", ")
    );
    if !unread.is_empty() {
        s += &format!("\nMessaggi per te dalla chat di AgentMesh:\n{unread}\n");
    }
    s
}

/// Avvia il worker sospeso, lo mette nel suo Job Object e solo dopo lo riprende: così ogni
/// processo che genera resta nel job e si può terminare tutto l'albero.
/// `AGENTMESH_AGENT` fa sì che il plugin AgentMesh della CLI entri in chat con l'id del worker.
pub fn spawn(argv: &[String], cwd: &Path, log: File, agent: &str) -> Result<(Child, Job), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let (program, prefix) = resolve_program(argv.first().ok_or("worker vuoto")?)?;
    let job = Job::new().map_err(|e| format!("Job Object: {e}"))?;
    let mut child = Command::new(&program)
        .args(&prefix)
        .args(&argv[1..])
        .current_dir(cwd)
        .env(crate::identity::AGENT_ENV, agent)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log)
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("avvio di {} fallito: {e}", program.display()))?;
    let started = job.assign(&child).and_then(|()| win::resume_process(child.id()));
    if let Err(e) = started {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("avvio del worker fallito: {e}"));
    }
    Ok((child, job))
}

#[cfg(test)]
mod tests {
    use super::*;

    const COPILOT_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\n\
IF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n)\r\n\r\n\
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@github\\copilot\\npm-loader.js\" %*\r\n";
    const OPENCODE_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\@opencode\\cli\\bin\\opencode.exe\"   %*\r\n";

    #[test]
    fn prompt_points_to_the_role_file_only_when_there_is_a_role() {
        let t: Task = serde_json::from_value(serde_json::json!({
            "id": "task-1", "title": "T", "paths": ["src"], "state": "running", "created_by": "user"
        }))
        .unwrap();
        let wt = Path::new("wt");
        let file = Path::new("roles/tester.md");
        let with = prompt(&t, "claude-1", Some(("tester", file)), wt, "", &[]);
        assert!(with.contains("Ruolo: tester. Regole e memoria del ruolo: roles"), "{with}");
        assert!(!prompt(&t, "claude-1", None, wt, "", &[]).contains("Ruolo:"));
    }

    #[test]
    fn npm_shims_resolve_to_the_real_program() {
        let dir = std::env::temp_dir().join(format!("agentmesh-shim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("node.exe"), b"").unwrap();
        let (prog, args) = parse_npm_shim(COPILOT_SHIM, &dir).unwrap();
        assert_eq!(prog, dir.join("node.exe"));
        assert!(args[0].ends_with("npm-loader.js") && args[0].starts_with(&dir.display().to_string()));
        let (prog, args) = parse_npm_shim(OPENCODE_SHIM, &dir).unwrap();
        assert!(prog.ends_with("opencode.exe") && args.is_empty());
        assert!(parse_npm_shim("@echo off\r\nfoo.bat %*\r\n", &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn placeholders_are_replaced_per_argument() {
        let argv: Vec<String> = ["tool", "--dir={worktree}", "{task}", "a & b {agent}"].map(String::from).to_vec();
        let out = expand(&argv, Path::new("C:\\wt"), "task-3", "copilot-1");
        assert_eq!(out, ["tool", "--dir=C:\\wt", "task-3", "a & b copilot-1"]);
    }

    #[test]
    fn config_parsing_and_allow_all_detection() {
        let cfg: Config = toml::from_str(
            "[agents.copilot-1]\nworker = [\"copilot\", \"-s\", \"--allow-tool\", \"write\"]\ntimeout = \"5m\"\n\n\
[agents.yolo-1]\nworker = [\"claude\", \"-p\", \"--dangerously-skip-permissions\"]\nauto_start = true\n",
        )
        .unwrap();
        let c = &cfg.agents["copilot-1"];
        assert_eq!((c.timeout_s(), c.auto_start, c.allow_all_flags().len()), (300, false, 0));
        let y = &cfg.agents["yolo-1"];
        assert_eq!((y.timeout_s(), y.auto_start), (DEFAULT_TIMEOUT_S, true));
        assert_eq!(y.allow_all_flags(), ["--dangerously-skip-permissions"]);
        assert!(
            toml::from_str::<Config>("[agents.x]\nworker = [\"a\"]\nboh = 1\n").is_err(),
            "chiavi sconosciute rifiutate"
        );
        let cfg: Config = toml::from_str(
            "failover = [\"opencode\", \"claude\"]\n[providers.opencode]\nworker = [\"opencode\", \"run\"]\n",
        )
        .unwrap();
        assert_eq!(cfg.failover.unwrap(), ["opencode", "claude"]);
        assert_eq!(cfg.providers["opencode"].worker, ["opencode", "run"]);
    }

    #[test]
    fn limit_messages_are_recognised() {
        assert!(looks_like_limit("Error: 429 Too Many Requests"));
        assert!(looks_like_limit("You've hit your usage limit. Resets at 5pm"));
        assert!(looks_like_limit("Insufficient credits"));
        assert!(!looks_like_limit("error: file not found"));
        assert!(!looks_like_limit("AI Credits 0.64 (1m 30s)"), "il riepilogo normale di Copilot");
    }
}
