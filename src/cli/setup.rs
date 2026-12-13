//! Agent instructions and MCP setup commands for each provider.

use crate::mcp;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(super) fn instructions(agent: &str) {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "AgentMesh.exe".into());
    let opencode =
        json!({"mcp": {"agentmesh": {"type": "local", "command": [&exe, "mcp", "--agent", agent], "enabled": true}}});
    let hook = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": format!("\"{exe}\" inbox {agent} --hook")}]}]}});
    print!(
        "{rules}

Setup (once per agent, from the repository folder, with the broker running):
  agentmesh add {agent} --provider <claude|copilot|opencode>

The recommended way is the plugins in AgentWorkers/Plugin (Claude Code, Copilot CLI, OpenCode): skill,
MCP server and hook already set up; the agent id comes from the AGENTMESH_AGENT variable.
Alternatively, the manual configuration:

Claude Code:
  claude mcp add agentmesh -- \"{exe}\" mcp --agent {agent}
  optional, to avoid ending the turn with unread mentions, in .claude/settings.local.json:
  {hook}

Copilot CLI (the instructions field reaches the model only with this flag):
  copilot mcp add agentmesh -- \"{exe}\" mcp --agent {agent}
  copilot --allow-all-mcp-server-instructions

OpenCode (project configuration, opencode.json in the repository root):
  {opencode}
",
        rules = mcp::agent_rules(agent)
    );
}

// Plugin files, embedded in the executable: `setup` works wherever agentmesh.exe is installed.
use crate::mcp::SKILL;
const CLAUDE_MARKETPLACE: &str = include_str!("../../AgentWorkers/Plugin/Claude/.claude-plugin/marketplace.json");
const CLAUDE_PLUGIN: &str = include_str!("../../AgentWorkers/Plugin/Claude/agentmesh/.claude-plugin/plugin.json");
const CLAUDE_MCP: &str = include_str!("../../AgentWorkers/Plugin/Claude/agentmesh/.mcp.json");
const CLAUDE_HOOKS: &str = include_str!("../../AgentWorkers/Plugin/Claude/agentmesh/hooks/hooks.json");
const COPILOT_PLUGIN: &str = include_str!("../../AgentWorkers/Plugin/GitHub-Copilot/plugin.json");
const COPILOT_MCP: &str = include_str!("../../AgentWorkers/Plugin/GitHub-Copilot/mcp.json");
const COPILOT_HOOKS: &str =
    include_str!("../../AgentWorkers/Plugin/GitHub-Copilot/com.github.copilot/hooks/hooks.json");
const OPENCODE_CONFIG: &str = include_str!("../../AgentWorkers/Plugin/OpenCode/opencode.json");

/// `setup <claude|copilot|opencode|all>`: install the plugin in the user's CLI.
pub(super) fn setup(target: Option<&str>) -> Result<(), String> {
    let targets: &[&str] = match target {
        Some("all") => &["claude", "copilot", "opencode"],
        Some("claude") => &["claude"],
        Some("copilot") => &["copilot"],
        Some("opencode") => &["opencode"],
        _ => return Err("setup: specify claude, copilot, opencode or all".into()),
    };
    let bin = data_dir()?.join("bin");
    let exe = install_exe(&bin)?;
    match crate::win::add_to_user_path(&bin.display().to_string()) {
        Ok(true) => println!("PATH: added {} (applies to terminals opened from now on)", bin.display()),
        Ok(false) => println!("PATH: {} is already there", bin.display()),
        Err(e) => println!("PATH: not updated ({e}); add {} manually", bin.display()),
    }
    // Forward slashes: valid in both bash and PowerShell, no escaping in the JSON.
    let exe = exe.display().to_string().replace('\\', "/");
    let base = data_dir()?.join("plugins");
    let mut failed = Vec::new();
    for t in targets {
        let result = match *t {
            "claude" => setup_claude(&base.join("claude"), &exe),
            "copilot" => setup_copilot(&base.join("copilot"), &exe),
            _ => setup_opencode(&exe),
        };
        match result {
            Ok(msg) => println!("{t}: {msg}"),
            Err(e) => {
                println!("{t}: not installed: {e}");
                failed.push(*t);
            }
        }
    }
    println!(
        "\nThe plugins use the copy {exe}: after updating AgentMesh, run setup again. In each project \
run `agentmesh start` once; from then on agents get an automatic id (or the one in AGENTMESH_AGENT) \
and the broker restarts by itself when needed."
    );
    if failed.is_empty() { Ok(()) } else { Err(format!("setup failed for: {}", failed.join(", "))) }
}

fn data_dir() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("AgentMesh"))
        .ok_or_else(|| "LOCALAPPDATA variable missing".to_string())
}

/// Stable copy of the executable for the plugins: a build can overwrite target/ even while
/// the CLIs keep bridges open. An exe in use cannot be overwritten but can be renamed.
fn install_exe(bin: &Path) -> Result<PathBuf, String> {
    let src = std::env::current_exe().map_err(|e| e.to_string())?;
    let dst = bin.join("agentmesh.exe");
    if src == dst {
        return Ok(dst);
    }
    std::fs::create_dir_all(bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    // Old copies still used by an open bridge cannot be deleted: retry next time.
    for e in std::fs::read_dir(bin).map_err(|e| e.to_string())?.flatten() {
        if e.file_name().to_string_lossy().starts_with("agentmesh.old-") {
            let _ = std::fs::remove_file(e.path());
        }
    }
    if dst.exists() {
        let stamp =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let old = bin.join(format!("agentmesh.old-{stamp}.exe"));
        std::fs::rename(&dst, &old).map_err(|e| format!("{}: {e}", dst.display()))?;
    }
    std::fs::copy(&src, &dst).map_err(|e| format!("copy to {}: {e}", dst.display()))?;
    Ok(dst)
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).expect("plugin JSON embedded in the build")
}

fn write(path: &Path, content: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(path, content).map_err(|e| format!("{}: {e}", path.display()))
}

fn write_json(path: &Path, v: &Value) -> Result<(), String> {
    write(path, &(serde_json::to_string_pretty(v).unwrap_or_default() + "\n"))
}

/// Run the CLI (even behind an npm shim) without windows and return its output.
fn run_cli(program: &str, args: &[&str]) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let (prog, prefix) = crate::worker::resolve_program(program)?;
    let out = Command::new(&prog)
        .args(&prefix)
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() { Ok(text) } else { Err(format!("`{program} {}` failed: {}", args.join(" "), text.trim())) }
}

/// Repeated `marketplace add`: Claude accepts it, Copilot answers "already registered".
fn add_marketplace(program: &str, dir: &str) -> Result<(), String> {
    match run_cli(program, &["plugin", "marketplace", "add", dir]) {
        Err(e) if e.contains("already registered") => Ok(()),
        other => other.map(|_| ()),
    }
}

fn setup_claude(dir: &Path, exe: &str) -> Result<String, String> {
    let plugin = dir.join("agentmesh");
    write(&dir.join(".claude-plugin/marketplace.json"), CLAUDE_MARKETPLACE)?;
    write(&plugin.join(".claude-plugin/plugin.json"), CLAUDE_PLUGIN)?;
    write(&plugin.join("skills/agentmesh/SKILL.md"), SKILL)?;
    let mut mcp = parse(CLAUDE_MCP);
    mcp["mcpServers"]["agentmesh"]["command"] = json!(exe);
    write_json(&plugin.join(".mcp.json"), &mcp)?;
    let mut hooks = parse(CLAUDE_HOOKS);
    hooks["hooks"]["Stop"][0]["hooks"][0]["command"] = json!(format!("\"{exe}\" inbox --hook"));
    write_json(&plugin.join("hooks/hooks.json"), &hooks)?;
    let dir_s = dir.display().to_string();
    add_marketplace("claude", &dir_s)?;
    run_cli("claude", &["plugin", "install", "agentmesh@agentmesh"])?;
    Ok(format!("plugin installed from {dir_s} (applies from the next session)"))
}

fn setup_copilot(dir: &Path, exe: &str) -> Result<String, String> {
    let plugin = dir.join("agentmesh");
    let marketplace = json!({
        "name": "agentmesh",
        "owner": {"name": "KamalAraf"},
        "plugins": [{"name": "agentmesh", "source": "./agentmesh", "description": "Connects Copilot CLI to AgentMesh"}]
    });
    write_json(&dir.join(".github/plugin/marketplace.json"), &marketplace)?;
    write(&plugin.join("plugin.json"), COPILOT_PLUGIN)?;
    write(&plugin.join("skills/agentmesh/SKILL.md"), SKILL)?;
    let mut mcp = parse(COPILOT_MCP);
    mcp["mcpServers"]["agentmesh"]["command"] = json!(exe);
    write_json(&plugin.join("mcp.json"), &mcp)?;
    // On Windows Copilot runs hooks with PowerShell, where a quoted path must be invoked with &.
    let mut hooks = parse(COPILOT_HOOKS);
    hooks["hooks"]["Stop"][0] = json!({
        "type": "command",
        "bash": format!("\"{exe}\" inbox --hook"),
        "powershell": format!("& \"{exe}\" inbox --hook"),
        "timeoutSec": 15
    });
    write_json(&plugin.join("com.github.copilot/hooks/hooks.json"), &hooks)?;
    let dir_s = dir.display().to_string();
    add_marketplace("copilot", &dir_s)?;
    run_cli("copilot", &["plugin", "install", "agentmesh@agentmesh"])?;
    Ok(format!("plugin installed from {dir_s} (applies from the next session)"))
}

/// OpenCode: global skill and MCP server in the global config, valid for every project.
fn setup_opencode(exe: &str) -> Result<String, String> {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).ok_or("USERPROFILE variable missing")?;
    let conf_dir = home.join(".config").join("opencode");
    let skill_dir = conf_dir.join("skills").join("agentmesh");
    write(&skill_dir.join("SKILL.md"), SKILL)?;
    let mut server = parse(OPENCODE_CONFIG)["mcp"]["agentmesh"].clone();
    server["command"][0] = json!(exe);
    let path = ["opencode.jsonc", "opencode.json"].iter().map(|f| conf_dir.join(f)).find(|p| p.exists());
    let path = path.unwrap_or_else(|| conf_dir.join("opencode.json"));
    let mut config = match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) if v.is_object() => v,
            // Comments or trailing commas: do not rewrite the user's file and lose them.
            _ => {
                return Err(format!(
                    "{} contains comments or is not plain JSON: add manually under \"mcp\": \"agentmesh\": {server}",
                    path.display()
                ));
            }
        },
        Err(_) => json!({"$schema": "https://opencode.ai/config.json"}),
    };
    if !config["mcp"].is_object() {
        config["mcp"] = json!({});
    }
    config["mcp"]["agentmesh"] = server;
    write_json(&path, &config)?;
    Ok(format!("skill in {} and MCP server in {}", skill_dir.display(), path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// setup modifies these fields: if a plugin file changes shape, the test flags it.
    #[test]
    fn embedded_plugin_files_have_the_expected_shape() {
        assert!(SKILL.starts_with("---\nname: agentmesh\n"));
        for (mcp, args) in [(CLAUDE_MCP, "claude"), (COPILOT_MCP, "copilot")] {
            let v = parse(mcp);
            assert_eq!(v["mcpServers"]["agentmesh"]["command"], "agentmesh");
            assert_eq!(v["mcpServers"]["agentmesh"]["args"][2], args);
        }
        assert!(parse(CLAUDE_HOOKS)["hooks"]["Stop"][0]["hooks"][0]["command"].is_string());
        assert!(parse(COPILOT_HOOKS)["hooks"]["Stop"][0]["command"].is_string());
        assert_eq!(parse(OPENCODE_CONFIG)["mcp"]["agentmesh"]["command"][0], "agentmesh");
        assert_eq!(parse(CLAUDE_MARKETPLACE)["name"], "agentmesh");
        assert_eq!(parse(CLAUDE_PLUGIN)["name"], "agentmesh");
        assert_eq!(parse(COPILOT_PLUGIN)["name"], "agentmesh");
    }
}
