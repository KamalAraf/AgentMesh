//! Istruzioni per gli agenti e comandi di configurazione MCP per ogni provider.

use crate::mcp;
use serde_json::json;

pub(super) fn instructions(agent: &str) {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "AgentMesh.exe".into());
    let opencode =
        json!({"mcp": {"agentmesh": {"type": "local", "command": [&exe, "mcp", "--agent", agent], "enabled": true}}});
    let hook = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": format!("\"{exe}\" inbox {agent} --hook")}]}]}});
    print!(
        "{rules}

Setup (una volta per agente, dalla cartella del repository, con il broker avviato):
  AgentMesh.exe add {agent} --provider <claude|copilot|opencode>

Il modo consigliato sono i plugin in AgentWorkers/Plugin (Claude Code, Copilot CLI, OpenCode): skill,
server MCP e hook già pronti; l'id dell'agente arriva dalla variabile AGENTMESH_AGENT.
In alternativa, la configurazione manuale:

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
