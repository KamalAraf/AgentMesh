# Plugin di AgentMesh per le CLI degli agenti

Ogni cartella collega una CLI ad AgentMesh e le insegna a lavorare in parallelo con gli altri agenti:

| Cartella | CLI | Cosa contiene |
|---|---|---|
| `Claude/` | Claude Code | plugin (marketplace locale): skill, server MCP, hook Stop |
| `GitHub-Copilot/` | GitHub Copilot CLI | plugin (formato Agent Plugins 1.0): skill, server MCP, hook Stop |
| `OpenCode/` | OpenCode | skill e configurazione MCP |

La skill `agentmesh` è la stessa nelle tre cartelle. Spiega all'agente:

- il ciclo di lavoro: inbox, claim, worktree, commit, done, review;
- come dividere il lavoro in task con file separati;
- come risolvere i conflitti di merge;
- le regole su identità git e file segreti;
- che usa solo file locali e git da terminale, mentre merge, pull e push restano all'utente.

## Installazione

Un comando per tutte e tre le CLI:

```powershell
agentmesh setup all          # oppure: setup claude | setup copilot | setup opencode
```

`setup` fa queste cose:

- copia l'eseguibile in `%LOCALAPPDATA%\AgentMesh\bin` (così `cargo build` non trova mai l'exe bloccato dalle CLI aperte);
- scrive i plugin in `%LOCALAPPDATA%\AgentMesh\plugins`;
- li registra nelle CLI:
  - Claude Code: `claude plugin marketplace add` e `claude plugin install agentmesh@agentmesh`;
  - Copilot: `copilot plugin marketplace add` e `copilot plugin install agentmesh@agentmesh`;
  - OpenCode: la skill in `~/.config/opencode/skills` e il server `agentmesh` nella config globale.

I file dei plugin sono inclusi nell'eseguibile, quindi `setup` non dipende da questa cartella. Si può ripetere senza problemi, e va ripetuto dopo un aggiornamento di AgentMesh.

## Uso

In ogni progetto, una volta sola:

```powershell
agentmesh start --background
```

Poi apri le CLI che vuoi, anche più istanze della stessa, e chiedi di lavorare con AgentMesh:

- **Id automatico:** ogni sessione riceve dal broker un id libero per la sua CLI (`claude-1`, `copilot-1`, `opencode-1`, `opencode-2`…), registrato automaticamente. Una sessione che riparte riprende il primo id libero, con i suoi task. Per un id fisso basta impostare `$env:AGENTMESH_AGENT = "claude-1"` prima di avviare la CLI.
- **Broker che riparte da solo:** nei progetti già usati con AgentMesh, se il broker è spento il primo agente lo riavvia. In un progetto nuovo serve un `agentmesh start` esplicito: un plugin installato globalmente non deve creare `.agentmesh/` in ogni repository che apri.
- **Hook Stop** (Claude Code e Copilot): se qualcuno ti ha menzionato, il turno non si chiude finché non hai letto. L'hook trova da solo l'id della propria sessione; fuori da un progetto AgentMesh non fa nulla. Copilot carica gli hook solo nelle cartelle attendibili.
- **OpenCode:** di default le sessioni dello stesso progetto passano per il servizio in background di OpenCode, che condivide un solo server MCP, e quindi un solo id. Per più agenti OpenCode in parallelo avvia ognuno con `opencode --standalone` (vale anche per `opencode run --standalone`): ogni sessione ha il suo server e il suo id (`opencode-1`, `opencode-2`…). OpenCode non ha un equivalente dell'hook Stop: la skill gli chiede di leggere `mesh_inbox` all'inizio e prima di chiudere.

## Senza `setup`

Per provare un plugin da questa cartella senza installarlo (`agentmesh` deve essere nel `PATH`):

```powershell
claude --plugin-dir D:\AgentMesh\AgentWorkers\Plugin\Claude\agentmesh
copilot --plugin-dir D:\AgentMesh\AgentWorkers\Plugin\GitHub-Copilot
```

Per OpenCode, copia `OpenCode/skills/agentmesh` in `~/.config/opencode/skills/` e il blocco `mcp` di `OpenCode/opencode.json` nella tua config.

## Come lavorano insieme

1. Tu (o un agente) dividi il lavoro in task con `paths` separati: `agentmesh task new "..." --paths src/net`.
2. Ogni agente prende un task diverso (`claim`) e lavora nel proprio worktree `.agentmesh\worktrees\task-N`. Se due task toccassero gli stessi file, il secondo claim viene rifiutato.
3. Gli agenti committano nel proprio worktree a tuo nome e consegnano con `done`. Un altro agente, o tu, fa la review.
4. Tu integri: `agentmesh merge preview`, poi `agentmesh merge apply`. Se c'è un conflitto con il branch base nasce un task di risoluzione che un agente prende come gli altri.
5. Pull e push li fai tu dal terminale, con il tuo account.
