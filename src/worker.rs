//! Headless worker: agent config (`.agentmesh/agentmesh.toml`), executable resolution
//! (also behind npm `.cmd` shims), prompt and launch inside a Job Object.
//! The prompt always goes through stdin: never on a command line, never through a shell.

use crate::repo::Repo;
use crate::task::Task;
use crate::win::{self, Job};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const DEFAULT_TIMEOUT_S: u64 = 20 * 60;

/// Flags that remove every permission check: never a default, flagged in `agents`.
const ALLOW_ALL_FLAGS: &[&str] = &[
    "--allow-all-tools",
    "--allow-all",
    "--yolo",
    "--dangerously-skip-permissions",
    "--allow-all-paths",
    "--dangerously-bypass-approvals-and-sandbox",
];

const DEFAULT_DENY_PATHS: &[&str] = &[".env*", "*.pem", "*.key"];

/// Default helper workers: prompt from stdin, permissions limited to MCP, files and git.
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
    // --standalone: its own OpenCode server, which inherits AGENTMESH_AGENT.
    ("opencode", &["opencode", "run", "--standalone"]),
    // Gemini and Qwen: `setup` marks the agentmesh server trusted in settings.json, so no MCP prompts.
    ("gemini", &["gemini", "--approval-mode", "auto_edit", "--allowed-tools", "run_shell_command(git)"]),
    ("qwen", &["qwen", "--approval-mode", "auto-edit", "--allowed-tools", "run_shell_command(git)"]),
    // shortcut: untested; if the sandbox blocks commits (the worktree's git dir is outside it),
    // override it in [providers.codex].
    ("codex", &["codex", "exec", "--sandbox", "workspace-write", "-"]),
];

/// Default failover: the CLIs tested end to end.
const DEFAULT_FAILOVER: &[&str] = &["claude", "copilot", "opencode"];

/// Phrases with which CLIs report usage limits or exhausted credits (lowercase comparison).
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
    /// Secret files: never in task commits, never read by workers.
    #[serde(default)]
    deny_paths: Option<Vec<String>>,
    #[serde(default)]
    agents: BTreeMap<String, AgentConfig>,
    /// Workers of helpers created with `task spawn`, per CLI; without an entry the defaults apply.
    #[serde(default)]
    providers: BTreeMap<String, AgentConfig>,
    /// CLIs to try, in order, when a worker stops after running out of limits or credits.
    #[serde(default)]
    failover: Option<Vec<String>>,
    /// How many events between asking an agent to update the summary (0: never).
    #[serde(default)]
    summary_every: Option<u32>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// Worker argv; per-argument placeholders: {worktree}, {task}, {agent}.
    pub worker: Vec<String>,
    #[serde(default)]
    pub timeout: Option<String>,
    /// Restart the worker also when a review requests changes.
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
        Ok(text) => toml::from_str(&text).map_err(|e| format!("{} is invalid: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// `deny_paths` patterns; with an unreadable config the defaults apply (never less protection).
pub fn deny_paths(repo: &Repo) -> Vec<String> {
    load(repo)
        .ok()
        .and_then(|c| c.deny_paths)
        .unwrap_or_else(|| DEFAULT_DENY_PATHS.iter().map(|s| s.to_string()).collect())
}

/// Worker config of an agent; None if the agent has no worker (MCP agent).
pub fn agent_config(repo: &Repo, agent: &str) -> Result<Option<AgentConfig>, String> {
    let path = config_path(repo);
    let cfg = load(repo)?;
    match cfg.agents.get(agent) {
        Some(a) if a.worker.is_empty() => Err(format!("{}: worker of '{agent}' is empty", path.display())),
        other => Ok(other.cloned()),
    }
}

/// Worker of a helper of CLI `provider`: `[providers.<cli>]` or the default.
pub fn provider_config(repo: &Repo, provider: &str) -> Result<AgentConfig, String> {
    if let Some(c) = load(repo)?.providers.remove(provider) {
        return if c.worker.is_empty() { Err(format!("worker of [providers.{provider}] is empty")) } else { Ok(c) };
    }
    let (_, argv) = PRESETS
        .iter()
        .find(|(p, _)| *p == provider)
        .ok_or_else(|| format!("no worker for '{provider}': add [providers.{provider}] to agentmesh.toml"))?;
    Ok(AgentConfig { worker: argv.iter().map(|a| a.to_string()).collect(), timeout: None, auto_start: false })
}

/// How many events between asking an agent for the summary; read when the broker starts.
pub fn summary_every(repo: &Repo) -> u32 {
    load(repo).ok().and_then(|c| c.summary_every).unwrap_or(40)
}

/// CLIs for failover, in the chosen order.
pub fn failover_order(repo: &Repo) -> Vec<String> {
    load(repo).ok().and_then(|c| c.failover).unwrap_or_else(|| DEFAULT_FAILOVER.iter().map(|p| p.to_string()).collect())
}

/// Can the helper's CLI be started? (valid config and program found)
pub fn available(repo: &Repo, provider: &str) -> Result<AgentConfig, String> {
    let c = provider_config(repo, provider)?;
    resolve_program(&c.worker[0])?;
    Ok(c)
}

/// Does the output of a failed worker indicate usage limits or exhausted credits?
pub fn looks_like_limit(text: &str) -> bool {
    let t = text.to_lowercase();
    LIMIT_MARKERS.iter().any(|m| t.contains(m))
}

/// Replaces placeholders argument by argument (no shell, no concatenation).
pub fn expand(argv: &[String], worktree: &Path, task: &str, agent: &str) -> Vec<String> {
    let wt = worktree.display().to_string();
    argv.iter().map(|a| a.replace("{worktree}", &wt).replace("{task}", task).replace("{agent}", agent)).collect()
}

/// From the npm `.cmd` shim to the real executable: `node <script.js>` or `<program>.exe`.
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

/// Program and initial arguments for `name`: a direct `.exe`, or the one behind the shim.
pub fn resolve_program(name: &str) -> Result<(PathBuf, Vec<String>), String> {
    let p = Path::new(name);
    let candidate = if p.components().count() > 1 || p.extension().is_some() {
        Some(p.to_path_buf()).filter(|p| p.is_file())
    } else {
        find_in_path(&format!("{name}.exe")).or_else(|| find_in_path(&format!("{name}.cmd")))
    };
    let path = candidate.ok_or_else(|| format!("'{name}' not found in PATH"))?;
    let ext = path.extension().map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    if ext == "cmd" || ext == "bat" {
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new("."));
        return parse_npm_shim(&text, dir).ok_or_else(|| {
            format!("{} is a script that AgentMesh cannot resolve: give the real executable in worker", path.display())
        });
    }
    Ok((path, vec![]))
}

/// The worker prompt: task, rules and unread messages of the thread.
/// `role`: name of the agent's role and path of its file (rules and memory), if it has one.
pub fn prompt(
    t: &Task,
    agent: &str,
    role: Option<(&str, &Path)>,
    worktree: &Path,
    unread: &str,
    deny: &[String],
) -> String {
    let mut s = format!(
        "You are {agent}, a headless AgentMesh agent. Do the task below on your own, then exit.\n\n\
Task: {id} - {title}\n",
        id = t.id,
        title = t.title
    );
    if !t.done_when.is_empty() {
        s += &format!("Done when: {}\n", t.done_when);
    }
    if let Some((name, file)) = role {
        // Only the path: the prompt stays small and the file is read if needed.
        s += &format!("Role: {name}. Read its rules and memory first, if the file exists: {}\n", file.display());
    }
    s += &format!(
        "Worktree (your current directory): {wt}\n\
Branch: {branch}\n\
Files you may change: {paths}\n\n\
Rules:\n\
- Change only those files, only here. Do not switch branch; no push, pull, pull requests or GitHub API.\n\
- Never read, copy or commit secret files ({deny}).\n\
- Commit here with the configured git identity (do not change it), no Co-authored-by, trailer \
`AgentMesh-Agent: {agent}`.\n\
- Earlier work may exist: check `git log` and `git status` and continue, do not redo it.\n\
- End with a short summary (posted to the task thread; the work goes to review). If you cannot finish, \
say why and exit.\n",
        wt = worktree.display(),
        branch = t.branch.as_deref().unwrap_or("?"),
        paths = t.paths.join(", "),
        deny = deny.join(", ")
    );
    if !unread.is_empty() {
        s += &format!("\nMessages for you from the AgentMesh chat:\n{unread}\n");
    }
    s
}

/// Starts the worker suspended, puts it in its Job Object and only then resumes it: this way every
/// process it spawns stays in the job and the whole tree can be terminated.
/// `AGENTMESH_AGENT` makes the CLI's AgentMesh plugin join the chat with the worker's id.
pub fn spawn(argv: &[String], cwd: &Path, log: File, agent: &str) -> Result<(Child, Job), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let (program, prefix) = resolve_program(argv.first().ok_or("empty worker")?)?;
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
        .map_err(|e| format!("starting {} failed: {e}", program.display()))?;
    let started = job.assign(&child).and_then(|()| win::resume_process(child.id()));
    if let Err(e) = started {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("starting the worker failed: {e}"));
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
        assert!(with.contains("Role: tester. Read its rules and memory first, if the file exists: roles"), "{with}");
        assert!(!prompt(&t, "claude-1", None, wt, "", &[]).contains("Role:"));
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
        assert!(toml::from_str::<Config>("[agents.x]\nworker = [\"a\"]\nboh = 1\n").is_err(), "unknown keys rejected");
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
        assert!(!looks_like_limit("AI Credits 0.64 (1m 30s)"), "the normal Copilot summary");
    }
}
