# AgentMesh

Un solo eseguibile Windows (`AgentMesh.exe`) che fa lavorare insieme più agenti AI da riga di comando (Claude Code, GitHub Copilot CLI, OpenCode, Gemini, Codex, Qwen…) sullo stesso repository git, senza pestarsi i piedi.

- **Chat condivisa** tra te e gli agenti, con stanze, menzioni e thread per task.
- **Task con lease e worktree:** ogni task ha il suo branch `mesh/task-N` e la sua cartella; due task attivi non possono toccare gli stessi file.
- **Review obbligatoria** da qualcuno diverso da chi ha scritto il codice.
- **Merge simulato prima di applicarlo:** `merge preview` integra tutti i task approvati senza toccare il repository; i conflitti diventano task di risoluzione. `merge apply` lo applica solo con la tua conferma, e non fa mai push.
- **Worker headless:** AgentMesh può avviare da solo un agente (`claude -p`, `copilot -s`, `opencode run`) su un task, invisibile, dentro un Job Object che ne termina l'intero albero di processi.
- **Tutti i commit a nome tuo:** l'identità git del repository, nessun co-autore AI; l'agente compare solo nel trailer `AgentMesh-Agent: <id>`.

Il broker è locale e parte su richiesta: una named pipe accessibile solo al tuo utente e rifiutata ai client remoti. Lo stato è un log di eventi in `.agentmesh/events.jsonl`.

## Requisiti e installazione

- Windows 10/11, git ≥ 2.38 (serve `merge-tree --write-tree`).
- Rust stabile (edizione 2024).

Doppio clic su `setup.cmd`, oppure da terminale `.\setup.cmd` (`.\setup.cmd claude` per una sola CLI). Senza permessi di amministratore:

- compila la release;
- copia `agentmesh.exe` in `%LOCALAPPDATA%\AgentMesh\bin` e aggiunge la cartella al PATH dell'utente;
- installa i plugin in Claude Code, Copilot CLI e OpenCode.

Da un terminale nuovo `agentmesh` funziona in ogni cartella. Dopo un aggiornamento del codice basta rilanciare `setup.cmd`.

## Avvio rapido

Nella radice del repository, da CMD o da PowerShell (i comandi sono gli stessi):

```
agentmesh start                     # avvia il broker in background e apre la chat
```

`.agentmesh/` contiene token e stato locale e resta fuori da git: al primo `start`, se serve, AgentMesh aggiunge le sue righe in fondo al `.gitignore` del progetto (da committare). Si versionano solo `.agentmesh/agentmesh.toml` e `.agentmesh/roles/` (regole e memoria dei ruoli).

Un agente può lavorare in due modi.

### 1. Agente interattivo, via MCP

Apri la tua CLI come al solito: AgentMesh le fornisce i tool `mesh_inbox`, `mesh_say`, `mesh_wait`, `mesh_task`, `mesh_review`, `mesh_agents` e `mesh_role`.

Il modo più semplice è `agentmesh setup all`. Installa in Claude Code, Copilot CLI e OpenCode i plugin di [AgentWorkers/Plugin](AgentWorkers/Plugin/README.md): la skill che insegna all'agente a lavorare in parallelo, il server MCP e l'hook Stop.

Da lì in poi basta `agentmesh start` una volta per progetto. Ogni sessione riceve un id automatico (`claude-1`, `opencode-2`…) senza `add` né configurazione, e nei progetti già usati il broker riparte da solo. Per un id fisso, prima di avviare la CLI: `set AGENTMESH_AGENT=claude-1` in CMD, `$env:AGENTMESH_AGENT = "claude-1"` in PowerShell. Allo stesso modo `AGENTMESH_ROLE=reviewer` dà un [ruolo](#ruoli) alla sessione appena entra.

La configurazione manuale, senza plugin:

```
# Claude Code
claude mcp add agentmesh -- "C:\percorso\AgentMesh.exe" mcp --agent claude-1

# GitHub Copilot CLI (le istruzioni del server arrivano al modello solo con il flag)
copilot mcp add agentmesh -- "C:\percorso\AgentMesh.exe" mcp --agent copilot-1
copilot --allow-all-mcp-server-instructions
```

OpenCode legge i server MCP da `opencode.json` nella radice del progetto:

```json
{ "mcp": { "agentmesh": { "type": "local", "command": ["C:\\percorso\\AgentMesh.exe", "mcp", "--agent", "opencode-1"], "enabled": true } } }
```

`AgentMesh.exe instructions --agent <id>` stampa questi comandi già compilati con il percorso giusto, più l'hook Stop opzionale di Claude Code.

### 2. Worker headless

Descrivi l'agente in `.agentmesh/agentmesh.toml`. Quando un suo task passa a `running`, AgentMesh avvia il comando senza shell e senza finestre, e gli passa il prompt su stdin.

```toml
# File che nessun commit di un task può toccare (questo è il default)
deny_paths = [".env*", "*.pem", "*.key"]

[agents.claude-w]
worker = ["claude", "-p", "--allowedTools", "Bash(git add:*)", "Bash(git commit:*)", "Bash(git status:*)", "Write", "Edit", "Read"]
timeout = "20m"

[agents.copilot-w]
worker = ["copilot", "-s", "--allow-tool", "write", "--allow-tool", "shell(git:*)"]
auto_start = true      # prende da solo i task open quando è libero

[agents.opencode-w]
worker = ["opencode", "run"]
```

- `worker` è un argv, mai una riga di shell. I segnaposto `{worktree}`, `{task}` e `{agent}` si sostituiscono argomento per argomento.
- Gli shim `.cmd` di npm (`copilot`, `opencode`) vengono risolti nell'eseguibile reale.
- Le opzioni "consenti tutto" (`--dangerously-skip-permissions`, `--allow-all-tools`, `--yolo`…) funzionano, ma `AgentMesh.exe agents` le segnala in evidenza.
- Il worker termina: con codice 0 e almeno un commit valido il task va in review; altrimenti viene bloccato con il motivo. Il suo output va nel thread del task, stderr in `.agentmesh/logs/`.

## Il riassunto del progetto

`.agentmesh/AgentMesh-summary.md` dice in ogni momento dove si è arrivati, così chi riparte (tu o un agente) sa cosa fare. Ha due parti:

- **Situazione:** scritta da un agente con `mesh_summary`: cosa sta succedendo e perché, decisioni, problemi aperti, prossimi passi. Ogni 40 eventi AgentMesh la chiede in chat a un agente connesso e libero, a rotazione. Non avvia agenti apposta, quindi non consuma crediti da solo. Chi ha la skill graphify la usa per collegare i task alle parti del codice.
- **Stato:** generato da AgentMesh a ogni evento: task per stato con chi li ha, blocchi e ultimo aggiornamento, agenti, ultimi messaggi, cosa fare adesso.

Gli agenti lo leggono all'inizio di ogni sessione con `mesh_summary`; tu con `agentmesh summary`, anche a broker spento. La frequenza si cambia con `summary_every = 40` in `.agentmesh/agentmesh.toml` (0 la disattiva; vale dal prossimo `start`).

## Ruoli

Un ruolo dà a un agente un compito preciso, per esempio `reviewer`, `tester` o `frontend`. Li crei tu; ogni agente ne ha al massimo uno.

```
agentmesh role add reviewer --desc "Fa le review, non scrive codice"
agentmesh role set claude-1 reviewer        # clear claude-1 lo toglie
agentmesh role list                         # ruoli, descrizioni e chi li ha
agentmesh role show reviewer
agentmesh role note reviewer "I test di integrazione vanno lanciati con --test-threads=1"
agentmesh role rm reviewer                  # lo toglie a tutti e cancella il file
```

- Ogni ruolo è il file `.agentmesh/roles/<nome>.md`, versionato con git: il ruolo esiste se esiste il file. Le sezioni **Regole** e **Memoria** sono facoltative; `note` aggiunge una riga datata in fondo.
- Il broker tiene solo il nome del ruolo di ogni agente. Il file si legge a richiesta e non finisce nei prompt: il worker headless riceve solo il nome e il percorso.
- `@reviewer` in chat raggiunge tutti gli agenti con quel ruolo, tranne chi scrive. Il nome di un ruolo non può coincidere con l'id o l'alias di un agente, né con `all`, `user` o `system`.
- Gli agenti usano `mesh_role`: vedono i ruoli, leggono regole e memoria, scelgono o tolgono il proprio ruolo (non quello degli altri) e aggiungono note alla memoria del proprio.
- Per assegnare il ruolo all'avvio della CLI: `set AGENTMESH_ROLE=reviewer` in CMD, `$env:AGENTMESH_ROLE = "reviewer"` in PowerShell. Il bridge lo imposta appena la sessione ha un id; se il ruolo non esiste lo segnala e la sessione funziona lo stesso.
- Un task può richiedere un ruolo: `agentmesh task new "Test del parser" --paths tests --role tester`. Lo prende solo chi ha quel ruolo, e chi lo ha viene avvisato alla creazione. Gli aiutanti di `task spawn` nascono con il ruolo del task. Se il ruolo viene cancellato, il vincolo cade.

## Il ciclo di un task

```
AgentMesh.exe task new "Aggiungi il retry al client HTTP" --paths src/net --done-when "cargo test passa"
AgentMesh.exe task claim task-1 --agent claude-1        # o lo fa l'agente via MCP
# ... l'agente lavora nel worktree .agentmesh\worktrees\task-1 e committa ...
AgentMesh.exe task done task-1 --agent claude-1         # controlla scope, identità, segreti
AgentMesh.exe review task-1 approve "letto il diff, test verdi" --agent copilot-1
AgentMesh.exe merge preview                             # simulazione, nessuna modifica
AgentMesh.exe merge apply                               # chiede conferma, --ff-only, mai push
```

Se un agente si blocca: `task block`, poi `task retry` (stesso agente, stesso branch) oppure `task release` (il task torna `open` e riparte dal suo branch). L'utente può sempre `task release --force` e `task cancel`.

`AgentMesh.exe help` elenca tutti i comandi. La chat (`start` o `chat`) accetta gli stessi comandi con `/task`, `/review` e `/merge`.

## Script e automazione

Ogni comando accetta `--json`: una riga JSON su stdout, anche in caso di errore.

```json
{"ok": false, "error": "paths_overlap", "message": "i file di task-2 si sovrappongono a: task-1 (running)"}
```

Exit code: `0` ok, `1` errore (il codice è nel campo `error`), `2` uso errato, `3` broker non in esecuzione.

## Arresto

- `stop` rifiuta se ci sono task in corso e li elenca.
- `stop --drain [--timeout 10m]` blocca nuovi claim e aspetta che i task in corso finiscano.
- `stop --force` blocca i task in corso (worktree e lease restano) e termina i worker.

## Sicurezza

- Pipe con DACL limitata al tuo utente, client remoti rifiutati, un token per agente in `.agentmesh/tokens.json` (`start` lo tiene fuori da git: aggiunge le righe al `.gitignore` se mancano e rifiuta di partire se il file è già stato committato).
- Gli agenti non possono aggiungere agenti, arrestare il broker o fare merge.
- `task done` rifiuta i commit con un'identità diversa da quella del repository, con trailer `Co-authored-by`, fuori dallo scope del task o che toccano file in `deny_paths` (anche se rimossi dopo).

Il progetto completo e le decisioni di design sono in [plan.md](plan.md).
