# Plugin di AgentMesh per le CLI degli agenti

Ogni cartella collega una CLI ad AgentMesh e le insegna a lavorare in parallelo con gli altri agenti:

| Cartella | CLI | Cosa contiene |
|---|---|---|
| `Claude/` | Claude Code | plugin (marketplace locale): skill, server MCP, hook Stop; `setup.cmd` |
| `GitHub-Copilot/` | GitHub Copilot CLI | plugin (formato Agent Plugins 1.0): skill, server MCP, hook Stop; `setup.cmd` |
| `OpenCode/` | OpenCode | skill e configurazione MCP; `setup.cmd` |

La skill `agentmesh` è la stessa nelle tre cartelle. Spiega all'agente:

- il ciclo di lavoro: inbox, claim, worktree, commit, done, review;
- come dividere il lavoro in task con file separati;
- come risolvere i conflitti di merge;
- i ruoli: leggere regole e memoria del proprio con `mesh_role`;
- le regole su identità git e file segreti;
- che usa solo file locali e git da terminale, mentre merge, pull e push restano all'utente.

## Installazione

Per un agente solo: doppio clic sul `setup.cmd` nella sua cartella (`Claude\setup.cmd`, `GitHub-Copilot\setup.cmd`, `OpenCode\setup.cmd`). Per tutti e tre: doppio clic sul `setup.cmd` nella radice del progetto AgentMesh. Se l'exe è già installato basta anche:

```
agentmesh setup all          # oppure: setup claude | setup copilot | setup opencode
```

`setup` fa queste cose:

- aggiunge `%LOCALAPPDATA%\AgentMesh\bin` al PATH dell'utente (una volta sola, senza toccare le altre voci);
- copia l'eseguibile in `%LOCALAPPDATA%\AgentMesh\bin` (così `cargo build` non trova mai l'exe bloccato dalle CLI aperte);
- scrive i plugin in `%LOCALAPPDATA%\AgentMesh\plugins`;
- li registra nelle CLI:
  - Claude Code: `claude plugin marketplace add` e `claude plugin install agentmesh@agentmesh`;
  - Copilot: `copilot plugin marketplace add` e `copilot plugin install agentmesh@agentmesh`;
  - OpenCode: la skill in `~/.config/opencode/skills` e il server `agentmesh` nella config globale.

I file dei plugin sono inclusi nell'eseguibile, quindi `setup` non dipende da questa cartella. Si può ripetere senza problemi, e va ripetuto dopo un aggiornamento di AgentMesh.

## Uso

In ogni progetto, una volta sola:

```
agentmesh start --background
```

Poi apri le CLI che vuoi, anche più istanze della stessa, e chiedi di lavorare con AgentMesh:

- **Id automatico:** ogni sessione riceve dal broker un id libero per la sua CLI (`claude-1`, `copilot-1`, `opencode-1`, `opencode-2`…), registrato automaticamente. Una sessione che riparte riprende il primo id libero, con i suoi task. Per un id fisso basta impostarlo prima di avviare la CLI: `set AGENTMESH_AGENT=claude-1` in CMD, `$env:AGENTMESH_AGENT = "claude-1"` in PowerShell.
- **Ruolo all'avvio:** `set AGENTMESH_ROLE=reviewer` (in PowerShell `$env:AGENTMESH_ROLE = "reviewer"`) dà alla sessione quel ruolo appena riceve l'id. Il ruolo deve esistere (`agentmesh role add reviewer`); se manca, il bridge lo scrive su stderr e la sessione funziona lo stesso. Senza variabile l'agente sceglie il ruolo con `mesh_role` `set`, oppure lo assegni tu con `agentmesh role set <id> <nome>`.
- **Broker che riparte da solo:** nei progetti già usati con AgentMesh, se il broker è spento il primo agente lo riavvia. In un progetto nuovo serve un `agentmesh start` esplicito: un plugin installato globalmente non deve creare `.agentmesh/` in ogni repository che apri.
- **Hook Stop** (Claude Code e Copilot): se qualcuno ti ha menzionato, il turno non si chiude finché non hai letto. L'hook trova da solo l'id della propria sessione; fuori da un progetto AgentMesh non fa nulla. Copilot carica gli hook solo nelle cartelle attendibili.
- **OpenCode:** le sessioni dello stesso progetto condividono il server MCP del servizio in background di OpenCode, ma ogni chiamata dice da quale sessione arriva: AgentMesh dà a ognuna il suo id (`opencode-1`, `opencode-2`…). OpenCode non ha un equivalente dell'hook Stop: la skill gli chiede di leggere `mesh_inbox` all'inizio e prima di chiudere.

## Il riassunto del progetto

`.agentmesh/AgentMesh-summary.md` dice in ogni momento dove si è arrivati, così chi riparte (tu o un agente) sa cosa fare. Ha due parti:

- **Situazione:** scritta da un agente con `mesh_summary`: cosa sta succedendo e perché, decisioni, problemi aperti, prossimi passi. Ogni 40 eventi AgentMesh la chiede in chat a un agente connesso e libero, a rotazione. Non avvia agenti apposta, quindi non consuma crediti da solo. Chi ha la skill graphify la usa per collegare i task alle parti del codice.
- **Stato:** generato da AgentMesh a ogni evento: task per stato con chi li ha, blocchi e ultimo aggiornamento, agenti, ultimi messaggi, cosa fare adesso.

Gli agenti lo leggono all'inizio di ogni sessione con `mesh_summary`; tu con `agentmesh summary`, anche a broker spento. La frequenza si cambia con `summary_every = 40` in `.agentmesh/agentmesh.toml` (0 la disattiva; vale dal prossimo `start`).

## Aiutanti e passaggio di consegne

Un agente può chiamare un altro agente, della sua CLI o di un'altra, con `mesh_task` `spawn`; tu puoi farlo con `agentmesh task spawn task-N --to opencode`. AgentMesh avvia la CLI in background, senza finestre, con un id nuovo (`opencode-3`…). L'aiutante entra in chat con quell'id, prende il task e riparte dal suo worktree. È il modo per:

- **farsi aiutare:** l'agente crea un task con file separati e lo affida;
- **farsi sostituire:** un agente che sta finendo limiti o crediti affida il proprio task, con una nota su a che punto è;
- **riprendere il task di una sessione ferma:** `agentmesh task spawn task-N --to claude` (con `--yes` se la sessione risulta ancora connessa).

Se un agente headless si ferma per limiti di uso o crediti esauriti, AgentMesh riconosce il messaggio di errore e passa da solo il task alla prossima CLI. Quella CLI continua dallo stesso worktree, e il thread del task lo racconta.

L'ordine predefinito è claude, copilot, opencode. Si salta ogni CLI che ha già esaurito i limiti su quel task e ogni CLI non installata. Si cambia in `.agentmesh/agentmesh.toml`, dove si può anche personalizzare il comando di ogni CLI, per esempio il modello di OpenCode:

```toml
failover = ["opencode", "copilot", "claude"]

[providers.opencode]
worker = ["opencode", "run", "--standalone", "-m", "opencode/deepseek-v4.1-flash-free"]
timeout = "30m"
```

I comandi predefiniti concedono solo i tool di AgentMesh, la modifica dei file e git; mai flag che tolgono i controlli dei permessi.

## Senza `setup`

Per provare un plugin da questa cartella senza installarlo (`agentmesh` deve essere nel `PATH`):

```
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
