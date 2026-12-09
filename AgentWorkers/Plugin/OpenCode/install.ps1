# Installa la skill AgentMesh per OpenCode e collega il server MCP al repository corrente.
# Uso, dalla radice del repository (PowerShell 7):  pwsh -File <percorso>\install.ps1 -Agent opencode-1
param(
    [Parameter(Mandatory = $true)][string]$Agent
)
$ErrorActionPreference = 'Stop'

# Skill globale: OpenCode la cerca in ~/.config/opencode/skills
$skillDir = Join-Path $HOME '.config\opencode\skills\agentmesh'
New-Item -ItemType Directory -Force $skillDir | Out-Null
Copy-Item (Join-Path $PSScriptRoot 'skills\agentmesh\SKILL.md') $skillDir -Force
Write-Host "skill installata in $skillDir"

# Server MCP nel opencode.json del progetto, con l'id dell'agente (il servizio di OpenCode
# non vede le variabili del terminale, quindi l'id va nella config)
$configPath = Join-Path (Get-Location) 'opencode.json'
$config = if (Test-Path $configPath) { Get-Content $configPath -Raw | ConvertFrom-Json -AsHashtable } else { @{ '$schema' = 'https://opencode.ai/config.json' } }
if (-not $config.ContainsKey('mcp')) { $config['mcp'] = @{} }
$config['mcp']['agentmesh'] = @{
    type        = 'local'
    command     = @('agentmesh', 'mcp')
    environment = @{ AGENTMESH_AGENT = $Agent }
}
$config | ConvertTo-Json -Depth 10 | Set-Content $configPath -Encoding utf8
Write-Host "server MCP agentmesh aggiunto a $configPath come $Agent"
Write-Host "registra l'agente, se non l'hai già fatto:  agentmesh add $Agent --provider opencode"
