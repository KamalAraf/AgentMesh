# Plugin di AgentMesh per le CLI degli agenti

Ogni cartella collega una CLI ad AgentMesh e le insegna a lavorare in parallelo con gli altri agenti:

| Cartella | CLI | Cosa contiene |
|---|---|---|
| `Claude/` | Claude Code | plugin (marketplace locale): skill, server MCP, hook Stop |
| `GitHub-Copilot/` | GitHub Copilot CLI | plugin (formato Agent Plugins 1.0): skill, server MCP, hook Stop |
| `OpenCode/` | OpenCode | skill e configurazione MCP, con uno script di installazione |

La skill `agentmesh` è la stessa nelle tre cartelle. Spiega all'agente:

- il ciclo di lavoro: inbox, claim, worktree, commit, done, review;
- come dividere il lavoro in task con file separati;
- come risolvere i conflitti di merge;
- le regole su identità git e file segreti;
- che usa solo file locali e git da terminale, mentre merge, pull e push restano all'utente.

## Prima di tutto

1. `agentmesh.exe` deve essere nel `PATH` (`cargo build --release`, poi copia `target\release\agentmesh.exe` in una cartella del `PATH`).
2. Nel repository su cui lavorare, avvia il broker e registra un id per ogni agente:

   ```powershell
   agentmesh start --background
   agentmesh add claude-1 --provider claude
   agentmesh add copilot-1 --provider copilot
   agentmesh add opencode-1 --provider opencode
   ```

3. Ogni agente legge il proprio id dalla variabile `AGENTMESH_AGENT`. Per lavorare in parallelo apri un terminale per agente e imposta un id diverso in ciascuno.

## Claude Code

```powershell
claude plugin marketplace add D:\AgentMesh\AgentWorkers\Plugin\Claude
claude plugin install agentmesh@agentmesh
```

Poi, in ogni terminale:

```powershell
$env:AGENTMESH_AGENT = "claude-1"
claude
```

Il plugin avvia `agentmesh mcp --repo ${CLAUDE_PROJECT_DIR}`, quindi il bridge trova sempre il repository della sessione. Contiene anche l'hook Stop `agentmesh inbox --hook`: se un altro agente o l'utente ti ha menzionato, il turno non si chiude finché non hai letto la menzione. Fuori da un repository AgentMesh, o senza id, l'hook non fa nulla.

Per provarlo senza installarlo: `claude --plugin-dir D:\AgentMesh\AgentWorkers\Plugin\Claude\agentmesh`.

## GitHub Copilot CLI

```powershell
copilot plugin install D:\AgentMesh\AgentWorkers\Plugin\GitHub-Copilot
```

Poi, in ogni terminale:

```powershell
$env:AGENTMESH_AGENT = "copilot-1"
copilot
```

- Il server MCP parte con `--repo ${COPILOT_SESSION_CWD}`.
- L'hook Stop si carica solo se la cartella del repository è considerata attendibile (Copilot lo chiede la prima volta).
- Per provarlo senza installarlo: `copilot --plugin-dir D:\AgentMesh\AgentWorkers\Plugin\GitHub-Copilot`.
- In modalità non interattiva, concedi i tool solo quelli necessari: `--allow-tool agentmesh --allow-tool write --allow-tool "shell(git:*)"`.

## OpenCode

Dalla radice del repository, con PowerShell 7:

```powershell
pwsh -File D:\AgentMesh\AgentWorkers\Plugin\OpenCode\install.ps1 -Agent opencode-1
```

Lo script fa due cose:

- copia la skill in `~/.config/opencode/skills/agentmesh`;
- aggiunge il server `agentmesh` al `opencode.json` del progetto (`OpenCode/opencode.json` è l'esempio).

L'id va nella config e non in una variabile del terminale, perché i server MCP di OpenCode li avvia il suo servizio in background, che non vede le variabili del terminale. Per lo stesso motivo nello stesso repository c'è un solo agente OpenCode. OpenCode non ha un equivalente dell'hook Stop: la skill gli chiede di leggere `mesh_inbox` all'inizio e prima di chiudere.

## Come lavorano insieme

1. Tu (o un agente) dividi il lavoro in task con `paths` separati: `agentmesh task new "..." --paths src/net`.
2. Ogni agente prende un task diverso (`claim`) e lavora nel proprio worktree `.agentmesh\worktrees\task-N`. Se due task toccassero gli stessi file, il secondo claim viene rifiutato.
3. Gli agenti committano nel proprio worktree a tuo nome e consegnano con `done`. Un altro agente, o tu, fa la review.
4. Tu integri: `agentmesh merge preview`, poi `agentmesh merge apply`. Se c'è un conflitto con il branch base nasce un task di risoluzione che un agente prende come gli altri.
5. Pull e push li fai tu dal terminale, con il tuo account.
