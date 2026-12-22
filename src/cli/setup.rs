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
  agentmesh add {agent} --provider <cli>

The recommended way is `agentmesh setup all` (or `setup <cli>`): MCP server, skill and, where the CLI
has one, the Stop hook; the agent id is automatic or comes from the AGENTMESH_AGENT variable.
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
const GEMINI_EXTENSION: &str = include_str!("../../AgentWorkers/Plugin/Gemini/gemini-extension.json");
const GEMINI_CONTEXT: &str = include_str!("../../AgentWorkers/Plugin/Gemini/GEMINI.md");
const GEMINI_SETTINGS: &str = include_str!("../../AgentWorkers/Plugin/Gemini/settings.json");
const QWEN_EXTENSION: &str = include_str!("../../AgentWorkers/Plugin/Qwen/qwen-extension.json");
const QWEN_CONTEXT: &str = include_str!("../../AgentWorkers/Plugin/Qwen/QWEN.md");
const QWEN_SETTINGS: &str = include_str!("../../AgentWorkers/Plugin/Qwen/settings.json");
const CODEX_CONFIG: &str = include_str!("../../AgentWorkers/Plugin/Codex/config.toml");
/// CLIs configured through a plain `mcpServers` JSON file: (target, file under the home folder, template).
const MCP_JSON: &[(&str, &str, &str)] = &[
    ("cursor", ".cursor/mcp.json", include_str!("../../AgentWorkers/Plugin/Cursor/mcp.json")),
    ("kiro", ".kiro/settings/mcp.json", include_str!("../../AgentWorkers/Plugin/Kiro/mcp.json")),
    ("droid", ".factory/mcp.json", include_str!("../../AgentWorkers/Plugin/Factory-Droid/mcp.json")),
];
pub(super) const TARGETS: &[&str] =
    &["claude", "copilot", "opencode", "gemini", "qwen", "codex", "cursor", "kiro", "droid"];

/// `setup <cli|all|none>`: install the executable, then the plugin or MCP config in the user's CLIs.
pub(super) fn setup(target: Option<&str>) -> Result<(), String> {
    let all = target == Some("all");
    let targets: Vec<&str> = match target {
        Some("all") => TARGETS.to_vec(),
        // Only the executable and PATH (the installers, when no CLI is chosen).
        Some("none") => vec![],
        Some(t) if TARGETS.contains(&t) => vec![t],
        _ => return Err(format!("setup: specify {}, all or none", TARGETS.join(", "))),
    };
    let home = home()?;
    let bin = data_dir()?.join("bin");
    let exe = install_exe(&bin)?;
    match crate::sys::add_to_user_path(&bin.display().to_string()) {
        Ok(true) => println!("PATH: added {} (applies to terminals opened from now on)", bin.display()),
        Ok(false) => println!("PATH: {} is already there", bin.display()),
        Err(e) => println!("PATH: {} not added: {e}", bin.display()),
    }
    // Forward slashes: valid in both bash and PowerShell, no escaping in the JSON.
    let exe = exe.display().to_string().replace('\\', "/");
    let base = data_dir()?.join("plugins");
    let mut failed = Vec::new();
    for t in targets {
        if all && !installed(t, &home) {
            continue;
        }
        let result = match t {
            "claude" => setup_claude(&base.join("claude"), &exe),
            "copilot" => setup_copilot(&base.join("copilot"), &exe),
            "opencode" => setup_opencode(&home, &exe),
            "gemini" => setup_extension(
                &home.join(".gemini"),
                ("gemini-extension.json", GEMINI_EXTENSION),
                GEMINI_CONTEXT,
                GEMINI_SETTINGS,
                &exe,
            ),
            "qwen" => setup_extension(
                &home.join(".qwen"),
                ("qwen-extension.json", QWEN_EXTENSION),
                QWEN_CONTEXT,
                QWEN_SETTINGS,
                &exe,
            ),
            "codex" => setup_codex(&home, &exe),
            _ => setup_mcp_json(&home, t, &exe),
        };
        match result {
            Ok(msg) => println!("{t}: {msg}"),
            Err(e) => {
                println!("{t}: not installed: {e}");
                failed.push(t);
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

/// Is the CLI installed? By its config folder, or by its program for the others.
pub(super) fn installed(target: &str, home: &Path) -> bool {
    match config_root(target) {
        Some(r) => home.join(r).exists(),
        None => crate::worker::resolve_program(target).is_ok(),
    }
}

/// Files of which one names agentmesh once `setup <target>` ran.
pub(super) fn config_files(target: &str, home: &Path, data: &Path) -> Vec<PathBuf> {
    let plugins = data.join("plugins");
    match target {
        "claude" => vec![plugins.join("claude/agentmesh/.mcp.json")],
        "copilot" => vec![plugins.join("copilot/agentmesh/mcp.json")],
        "opencode" => ["opencode.json", "opencode.jsonc"].map(|f| home.join(".config/opencode").join(f)).to_vec(),
        "gemini" => vec![home.join(".gemini/settings.json")],
        "qwen" => vec![home.join(".qwen/settings.json")],
        "codex" => vec![home.join(".codex/config.toml")],
        _ => MCP_JSON.iter().filter(|(t, ..)| *t == target).map(|(_, f, _)| home.join(f)).collect(),
    }
}

/// Home subfolder that exists only if the CLI is installed; None: look for its program.
fn config_root(target: &str) -> Option<&'static str> {
    match target {
        "gemini" => Some(".gemini"),
        "qwen" => Some(".qwen"),
        "codex" => Some(".codex"),
        "cursor" => Some(".cursor"),
        "kiro" => Some(".kiro"),
        "droid" => Some(".factory"),
        _ => None,
    }
}

fn home() -> Result<PathBuf, String> {
    crate::sys::home().ok_or_else(|| "home folder variable missing".into())
}

fn data_dir() -> Result<PathBuf, String> {
    crate::sys::data_dir().ok_or_else(|| "data folder variable missing".into())
}

/// Stable copy of the executable for the plugins: a build can overwrite target/ even while
/// the CLIs keep bridges open. An exe in use cannot be overwritten but can be renamed.
fn install_exe(bin: &Path) -> Result<PathBuf, String> {
    let src = std::env::current_exe().map_err(|e| e.to_string())?;
    install_exe_from(&src, bin)
}

fn install_exe_from(src: &Path, bin: &Path) -> Result<PathBuf, String> {
    let name = crate::sys::exe_name("agentmesh");
    let dst = bin.join(&name);
    if src == dst {
        return Ok(dst);
    }
    std::fs::create_dir_all(bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    if dst.exists()
        && std::fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?.len()
            == std::fs::metadata(&dst).map_err(|e| format!("{}: {e}", dst.display()))?.len()
        && read(src)? == read(&dst)?
    {
        return Ok(dst);
    }

    // Old copies still used by an open bridge cannot be deleted: retry next time.
    for e in std::fs::read_dir(bin).map_err(|e| e.to_string())?.flatten() {
        if e.file_name().to_string_lossy().starts_with("agentmesh.old-") {
            let _ = std::fs::remove_file(e.path());
        }
    }

    let new = bin.join(format!("{name}.new"));
    if let Err(e) = std::fs::copy(src, &new) {
        let _ = std::fs::remove_file(&new);
        return Err(format!("copy to {}: {e}", new.display()));
    }

    let old = if dst.exists() {
        let stamp =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let old = bin.join(crate::sys::exe_name(&format!("agentmesh.old-{stamp}")));
        if let Err(e) = std::fs::rename(&dst, &old) {
            let _ = std::fs::remove_file(&new);
            return Err(format!("{}: {e}", dst.display()));
        }
        Some(old)
    } else {
        None
    };

    if let Err(e) = std::fs::rename(&new, &dst) {
        let _ = std::fs::remove_file(&new);
        if let Some(old) = &old
            && let Err(restore) = std::fs::rename(old, &dst)
        {
            return Err(format!(
                "install {}: {e}; restore {} to {}: {restore}",
                dst.display(),
                old.display(),
                dst.display()
            ));
        }
        return Err(format!("install {}: {e}", dst.display()));
    }

    Ok(dst)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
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
    let (prog, prefix) = crate::worker::resolve_program(program)?;
    let mut cmd = Command::new(&prog);
    cmd.args(&prefix).args(args).stdin(Stdio::null());
    crate::sys::hide_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("{program}: {e}"))?;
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
fn setup_opencode(home: &Path, exe: &str) -> Result<String, String> {
    let conf_dir = home.join(".config").join("opencode");
    let skill_dir = conf_dir.join("skills").join("agentmesh");
    write(&skill_dir.join("SKILL.md"), SKILL)?;
    let mut server = parse(OPENCODE_CONFIG)["mcp"]["agentmesh"].clone();
    server["command"][0] = json!(exe);
    let path = ["opencode.jsonc", "opencode.json"].iter().map(|f| conf_dir.join(f)).find(|p| p.exists());
    let path = path.unwrap_or_else(|| conf_dir.join("opencode.json"));
    merge_server(&path, "mcp", server, json!({"$schema": "https://opencode.ai/config.json"}))?;
    Ok(format!("skill in {} and MCP server in {}", skill_dir.display(), path.display()))
}

/// Gemini CLI and Qwen Code: the MCP server in settings.json (extensions ignore `trust`, which
/// headless workers need to call tools without approval) and an extension with context and skill.
fn setup_extension(
    root: &Path,
    (manifest, template): (&str, &str),
    context: &str,
    settings: &str,
    exe: &str,
) -> Result<String, String> {
    let mut server = parse(settings)["mcpServers"]["agentmesh"].clone();
    server["command"] = json!(exe);
    let settings_path = root.join("settings.json");
    merge_server(&settings_path, "mcpServers", server, json!({}))?;
    let dir = root.join("extensions/agentmesh");
    let mut m = parse(template);
    m["version"] = json!(env!("CARGO_PKG_VERSION"));
    write_json(&dir.join(manifest), &m)?;
    write(&dir.join(m["contextFileName"].as_str().unwrap_or("CONTEXT.md")), context)?;
    write(&dir.join("skills/agentmesh/SKILL.md"), SKILL)?;
    Ok(format!("MCP server in {} and extension in {}", settings_path.display(), dir.display()))
}

/// Codex: `[mcp_servers.agentmesh]` in ~/.codex/config.toml (other sections kept) and the user skill.
fn setup_codex(home: &Path, exe: &str) -> Result<String, String> {
    let path = home.join(".codex/config.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let block: String = CODEX_CONFIG
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| if l.starts_with("command") { format!("command = {}", json!(exe)) } else { l.to_string() })
        .collect::<Vec<_>>()
        .join("\n");
    let kept = without_section(&text, "mcp_servers.agentmesh");
    let sep = if kept.trim().is_empty() { "" } else { "\n\n" };
    write(&path, &format!("{}{sep}{}\n", kept.trim_end(), block.trim()))?;
    let skill = home.join(".agents/skills/agentmesh/SKILL.md");
    write(&skill, SKILL)?;
    Ok(format!("MCP server in {} and skill in {}", path.display(), skill.display()))
}

/// TOML text without the `[name]` table and its subtables.
fn without_section(text: &str, name: &str) -> String {
    let mut skip = false;
    let mut out = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            let header = t.trim_start_matches('[').trim_end_matches(']').trim();
            skip = header == name || header.starts_with(&format!("{name}."));
        }
        if !skip {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Cursor, Kiro, Factory Droid: `mcpServers.agentmesh` in the CLI's global mcp.json.
fn setup_mcp_json(home: &Path, target: &str, exe: &str) -> Result<String, String> {
    let (_, file, template) = MCP_JSON.iter().find(|(t, ..)| *t == target).ok_or("unknown target")?;
    let mut server = parse(template)["mcpServers"]["agentmesh"].clone();
    server["command"] = json!(exe);
    let path = home.join(file);
    merge_server(&path, "mcpServers", server, json!({}))?;
    Ok(format!("MCP server in {}", path.display()))
}

/// Set `<key>.agentmesh` in a JSON config, keeping everything else; never rewrite a file
/// with comments (we would lose them).
fn merge_server(path: &Path, key: &str, server: Value, empty: Value) -> Result<(), String> {
    let mut config = match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(v) if v.is_object() => v,
            _ => {
                return Err(format!(
                    "{} contains comments or is not plain JSON: add manually under \"{key}\": \"agentmesh\": {server}",
                    path.display()
                ));
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => empty,
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if !config[key].is_object() {
        config[key] = json!({});
    }
    config[key]["agentmesh"] = server;
    write_json(path, &config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_exe_skips_identical_copy_and_replaces_changed_copy() {
        let temp = std::env::temp_dir().join(format!("agentmesh-install-exe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let bin = temp.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let dst = bin.join(crate::sys::exe_name("agentmesh"));
        let src = temp.join("source.exe");
        let src_contents = b"current executable";
        std::fs::write(&src, src_contents).unwrap();

        std::fs::write(&dst, src_contents).unwrap();
        let result = install_exe_from(&src, &bin).unwrap();
        assert_eq!(result, dst);
        assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 1, "identical exe is a no-op");

        std::fs::write(&dst, b"old executable").unwrap();
        install_exe_from(&src, &bin).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), src_contents);
        assert!(
            std::fs::read_dir(&bin)
                .unwrap()
                .any(|entry| { entry.unwrap().file_name().to_string_lossy().starts_with("agentmesh.old-") }),
            "changed exe is retained under the old name"
        );
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn plugin_skills_are_byte_identical() {
        let claude = include_str!("../../AgentWorkers/Plugin/Claude/agentmesh/skills/agentmesh/SKILL.md");
        let copilot = include_str!("../../AgentWorkers/Plugin/GitHub-Copilot/skills/agentmesh/SKILL.md");
        let opencode = include_str!("../../AgentWorkers/Plugin/OpenCode/skills/agentmesh/SKILL.md");
        assert_eq!(claude, copilot);
        assert_eq!(claude, opencode);
    }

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
        for (ext, settings, ctx, provider) in [
            (GEMINI_EXTENSION, GEMINI_SETTINGS, "GEMINI.md", "gemini"),
            (QWEN_EXTENSION, QWEN_SETTINGS, "QWEN.md", "qwen"),
        ] {
            assert_eq!(parse(ext)["contextFileName"], ctx);
            let server = &parse(settings)["mcpServers"]["agentmesh"];
            assert_eq!(server["args"][2], provider);
            assert_eq!(server["trust"], true);
        }
        for (provider, _, template) in MCP_JSON {
            assert_eq!(parse(template)["mcpServers"]["agentmesh"]["args"][2], *provider);
        }
        assert!(CODEX_CONFIG.contains("[mcp_servers.agentmesh]") && CODEX_CONFIG.contains("\"codex\""));
    }

    #[test]
    fn codex_section_is_replaced_and_the_rest_kept() {
        let text = "model = \"x\"\n[mcp_servers.agentmesh]\ncommand = \"old\"\n[mcp_servers.agentmesh.env]\nA = \"1\"\n[mcp_servers.other]\ncommand = \"o\"\n";
        assert_eq!(
            without_section(text, "mcp_servers.agentmesh"),
            "model = \"x\"\n[mcp_servers.other]\ncommand = \"o\"\n"
        );
    }

    #[test]
    fn file_based_setups_write_and_merge_configs() {
        let home = std::env::temp_dir().join(format!("agentmesh-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".cursor")).unwrap();
        std::fs::write(home.join(".cursor/mcp.json"), r#"{"mcpServers":{"other":{"command":"o"}}}"#).unwrap();
        setup_mcp_json(&home, "cursor", "C:/x/agentmesh.exe").unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(home.join(".cursor/mcp.json")).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["other"]["command"], "o");
        assert_eq!(v["mcpServers"]["agentmesh"]["command"], "C:/x/agentmesh.exe");

        std::fs::create_dir_all(home.join(".kiro/settings")).unwrap();
        std::fs::write(home.join(".kiro/settings/mcp.json"), "{ // comment\n}").unwrap();
        assert!(setup_mcp_json(&home, "kiro", "C:/x/agentmesh.exe").is_err(), "files with comments are left alone");

        std::fs::create_dir_all(home.join(".qwen")).unwrap();
        std::fs::write(home.join(".qwen/settings.json"), r#"{"model":"q","mcpServers":{"other":{"command":"o"}}}"#)
            .unwrap();
        let q = ("qwen-extension.json", QWEN_EXTENSION);
        setup_extension(&home.join(".qwen"), q, QWEN_CONTEXT, QWEN_SETTINGS, "C:/x/agentmesh.exe").unwrap();
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(home.join(".qwen/settings.json")).unwrap()).unwrap();
        assert_eq!(v["model"], "q");
        assert_eq!(v["mcpServers"]["other"]["command"], "o");
        assert_eq!(v["mcpServers"]["agentmesh"]["trust"], true);
        assert_eq!(v["mcpServers"]["agentmesh"]["command"], "C:/x/agentmesh.exe");
        let ext = home.join(".qwen/extensions/agentmesh");
        assert!(ext.join("QWEN.md").exists() && ext.join("skills/agentmesh/SKILL.md").exists());
        let manifest = parse(&std::fs::read_to_string(ext.join("qwen-extension.json")).unwrap());
        assert!(manifest["mcpServers"].is_null());
        assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));

        // A config that exists but cannot be read is an error, never replaced by an empty one.
        std::fs::create_dir_all(home.join("dir.json")).unwrap();
        assert!(merge_server(&home.join("dir.json"), "mcpServers", json!({}), json!({})).is_err());

        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::write(home.join(".codex/config.toml"), "model = \"m\"\n").unwrap();
        setup_codex(&home, "C:/x/agentmesh.exe").unwrap();
        setup_codex(&home, "C:/x/agentmesh.exe").unwrap();
        let toml_text = std::fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        let t: toml::Table = toml::from_str(&toml_text).unwrap();
        assert_eq!(t["model"].as_str(), Some("m"));
        assert_eq!(t["mcp_servers"]["agentmesh"]["command"].as_str(), Some("C:/x/agentmesh.exe"));
        assert_eq!(toml_text.matches("[mcp_servers.agentmesh]").count(), 1, "rerun replaces, not appends");
        let _ = std::fs::remove_dir_all(&home);
    }
}
