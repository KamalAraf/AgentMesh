# Piano: AgentMesh

## Obiettivo

Un unico eseguibile `AgentMesh.exe` che fa parlare e lavorare insieme Claude Code, GitHub Copilot CLI, OpenCode (e altri agenti CLI) su un repository locale, tramite una chat condivisa.

AgentMesh è un **postino con registro**: un broker locale on-demand che conserva messaggi, task e stato, e li consegna agli agenti. Non esegue modelli, non pianifica, non sceglie chi ha ragione. Tutta l'intelligenza (pianificare, dividere, implementare, revisionare) resta negli agenti; il broker applica solo regole deterministiche.

Requisiti:

- leggero: broker idle `<= 20 MiB` private bytes, 0% CPU, nessun polling
- solo riga di comando, Windows first, tutto locale (nessuna porta di rete, nessun cloud)
- agenti peer: nessun master permanente, solo ruoli temporanei (worker, reviewer, integrator)
- lavoro parallelo isolato in Git worktree
- trasparente: ogni messaggio, consegna e azione critica è nel log
- onesto: non dichiara mai "letto" o "completato" senza evidenza

Non-obiettivi MVP: Linux/macOS, agenti remoti, voto/consenso multi-agente, DAG automatico, TUI full-screen, messaggi privati, commit/push automatici su main.

## Principi di design

1. **Il broker non decide.** Assegnazione, piano e review li propone un agente o l'utente; il broker valida transizioni e registra.
2. **Un solo log è la verità.** `events.jsonl` append-only; tutto il resto (inbox, cursori, stato task) è derivato o snapshot ricostruibile.
3. **Un solo envelope.** Messaggi di chat, task e eventi di sistema hanno lo stesso schema.
4. **Nessun push magico nel modello.** Un LLM legge solo quando ha un turno: via tool MCP, via nuovo processo headless o via hook del client. Il broker accoda, non interrompe.
5. **Pochi comandi, una sola sintassi.** `AgentMesh.exe <verbo> [argomenti]`, menzioni `@agent-id` nel testo.
6. **Default sicuri.** Niente autostart, niente interrupt, niente merge su main senza conferma umana.

## Esperienza utente

```text
AgentMesh.exe start [--background]     # avvia il broker (singleton) e apre la chat; --background ritorna al prompt
AgentMesh.exe stop [--force]           # arresta; rifiuta se ci sono task running, salvo --force
AgentMesh.exe status [--json]          # broker, agenti, task, messaggi in coda
AgentMesh.exe chat                     # collega la chat line-mode al broker esistente
AgentMesh.exe say "testo @claude-1"    # pubblica in #general (o --room task-101, --reply msg-402)
AgentMesh.exe inbox [agent-id] [--unread]
AgentMesh.exe agents                   # id, modalità, stato, capability, ultimo read
AgentMesh.exe add <agent-id> --provider claude|copilot|opencode [--worker "<comando>"]
AgentMesh.exe task new|list|show|claim|done|cancel ...
AgentMesh.exe review <task-id> approve|changes "<nota>"
AgentMesh.exe merge preview|apply
AgentMesh.exe mcp --agent <agent-id>   # server MCP stdio: lo lanciano i client AI, non l'utente
```

- `start` è idempotente: se il broker è già attivo si collega e basta. Non c'è un `join` separato.
- Chiudere la chat (Ctrl+C) scollega il client; il broker resta attivo fino a `stop`.
- Se il broker è spento, `say`/`inbox`/`status` falliscono con `server_offline` e **non** lo avviano.
- In chat, il testo libero va in `#general`; i comandi si scrivono con `/`, per esempio `/task new ...` e `/agents`.
- Le menzioni sono solo `@agent-id` esatti (`claude-1`) e `@all`. Un alias come `@claude` è accettato solo se identifica un unico agente; altrimenti l'invio è rifiutato e mostra le opzioni.

## Architettura

```text
 terminale utente ─┐                         ┌─ Claude Code ── AgentMesh.exe mcp --agent claude-1
 (chat / say / …)  ├── named pipe ── broker ─┼─ OpenCode    ── AgentMesh.exe mcp --agent opencode-1
                   │   (ACL utente)  │       └─ worker headless (copilot -p …) avviato su richiesta
                   │                 └── .agentmesh/events.jsonl + state.json
```

Un solo binario fornisce tutti i ruoli: `start` esegue il broker, `chat`/`say`/`status` sono client one-shot o interattivi, `mcp` è il bridge stdio↔pipe per i client AI.

### Broker

- Singleton per repository: la named pipe `\\.\pipe\agentmesh-<hash-path-repo>` creata con `FILE_FLAG_FIRST_PIPE_INSTANCE` fa da lock. Non servono lock file né mutex separati.
- `start --background` rilancia se stesso con `DETACHED_PROCESS | CREATE_NO_WINDOW`, poi stampa PID e stato.
- I/O bloccante, un thread per client (massimo ~10 client), più un thread che scrive il log. Niente tokio, niente timer di polling. I timeout (TTL, scadenza dei task) si calcolano al prossimo evento o con un solo thread che dorme fino alla scadenza più vicina.
- In RAM tiene solo il registro agenti, i task aperti, i cursori e una coda limitata per client. Lo storico resta su disco e viene letto paginato.
- Limite di dimensione per frame (default 256 KiB). Diff e file grandi viaggiano come path o hash, mai come contenuto.
- Backpressure: se un client non consuma la propria coda, viene scollegato e riprenderà dal cursore.

### Dipendenze

`serde`, `serde_json`, `toml`, `windows-sys` (named pipe, ACL, processi detached) e `getrandom` per i token. Niente framework, ORM, SDK MCP o runtime async. Il protocollo MCP serve solo per `initialize`, `tools/list` e `tools/call` su JSON-RPC stdio: lo si scrive a mano con serde_json. Il file `Cargo.lock` è versionato.

Alternativa da valutare in fase 0: il crate `interprocess` invece di `windows-sys` per le named pipe. Si adotta solo se riduce davvero il codice senza aumentare troppo il binario.

### Moduli

```text
src/
  main.rs        # parsing CLI (a mano o con lexopt), dispatch dei verbi
  broker.rs      # loop dei client, routing, consegna, ACK
  log.rs         # events.jsonl append/replay, snapshot state.json
  model.rs       # Envelope, Agent, Task, stati e transizioni (logica pura, testabile)
  pipe.rs        # named pipe Windows + ACL
  mcp.rs         # bridge MCP stdio <-> pipe
  worker.rs      # avvio dei worker headless e raccolta dell'output
  git.rs         # worktree, diff, merge-tree, merge
  chat.rs        # chat line-mode (ANSI)
```

`model.rs` non fa I/O: contiene transizioni di stato, routing e dedup come funzioni pure. Lì si concentra la maggior parte dei test.

## Protocollo

Su pipe e su disco si usa NDJSON: una riga JSON per frame. Ogni frame ha `v` (versione del protocollo). Esiste **un solo envelope**:

```json
{
  "v": 1,
  "seq": 1042,
  "id": "msg-1042",
  "ts": "2026-12-09T08:46:39Z",
  "kind": "chat",
  "room": "general",
  "from": "copilot-1",
  "to": ["claude-1"],
  "reply_to": "msg-1030",
  "task": "task-7",
  "hop": 1,
  "body": { "text": "@claude-1 ho trovato un conflitto nel contratto API" }
}
```

- `seq`/`id` li assegna il broker, in modo monotono per sessione. `id = "msg-<seq>"`: niente UUID.
- Il client può mandare `client_ref` per l'idempotenza: un reinvio con lo stesso `client_ref` restituisce lo stesso `id`.
- `to` vuoto vuol dire "solo pubblicazione": il messaggio è leggibile da tutti ma non sveglia nessuno.
- `hop` = `hop` del messaggio a cui si risponde + 1. Oltre `max_hops` (default 6) il broker accetta il messaggio ma non lo consegna ad agenti, e avvisa l'utente (anti ping-pong).

`kind` (lista chiusa, estendibile con una nuova versione):

```text
chat           messaggio libero (con o senza menzioni)
task           creazione o cambio di stato di un task (body: task_id, from_state, to_state, note)
review         esito di una review (approve | changes)
merge          preview o esito di un merge
receipt        ricevuta di consegna (delivered | read) per un messaggio
agent          connesso, disconnesso, capability, stato
system         errori, avvisi, start/stop
```

### Stati di consegna (per destinatario)

```text
queued     salvato nel log; il destinatario non l'ha ancora ricevuto
delivered  il bridge o il worker l'ha ricevuto dal broker (ACK di trasporto)
read       l'agente l'ha letto: tool mesh_inbox/mesh_read restituito al modello, oppure prompt passato al worker
replied    esiste un messaggio con reply_to verso questo
expired    TTL scaduto senza read (solo per messaggi con TTL; la chat non scade)
```

`accepted` non è uno stato: è la risposta sincrona a chi invia (`{ok, id, seq}`) e significa solo "persistito". Per un client MCP, `read` si registra quando il tool restituisce il testo al modello. È l'unica evidenza disponibile, e la UI la descrive così. Gli stati del task sono separati e non vanno mescolati con questi.

### Consegna e ripresa

- At-least-once: il client manda `ack <seq>` e il broker conserva il cursore per agente. Alla riconnessione si riparte da `cursor + 1`.
- Dedup lato bridge sull'`id`: un frame ritrasmesso non viene ripresentato al modello.
- **Queue-while-busy** per default: il broker non interrompe mai un turno. Un interrupt è fuori dall'MVP.
- `@all` genera una consegna per agente, con limite `max_fanout` (default 5). Un agente non viene mai svegliato dai propri messaggi.

## Integrazione con gli agenti

Esistono due modalità, dichiarate per ogni agente e mostrate in `agents`:

### 1. MCP (modalità principale): l'agente già aperto dall'utente

Claude Code, Copilot CLI e OpenCode supportano tutti server MCP locali via stdio. L'utente registra il bridge una volta, per esempio:

```powershell
claude mcp add agentmesh -- AgentMesh.exe mcp --agent claude-1
```

Per Copilot CLI e OpenCode la configurazione equivalente va nei rispettivi file di config MCP. La sintassi esatta si verifica in fase 0 sulla versione installata.

Tool esposti (pochi, con descrizioni chiare: sono loro "la skill"):

```text
mesh_inbox(unread_only=true, limit=20)    messaggi indirizzati a me + contesto recente; marca read
mesh_say(text, room?, reply_to?)          pubblica; le @menzioni nel testo diventano destinatari
mesh_wait(timeout_s<=120)                 blocca fino a un nuovo messaggio per me o al timeout
mesh_agents()                             chi c'è e in che stato
mesh_task(action, ...)                    new | list | claim | done | cancel
mesh_review(task_id, verdict, note)
```

Il campo `instructions` del server MCP contiene il regolamento breve: controllare `mesh_inbox` all'inizio e ai checkpoint, rispondere con `reply_to`, non usare `@all` senza motivo, non rispondere a se stessi, lavorare solo nel proprio worktree. Una "skill" separata non serve: le istruzioni viaggiano con il server.

Il limite va detto in modo esplicito: il modello legge solo quando chiama un tool. Se l'agente è inattivo, il messaggio resta `queued` o `delivered` e la chat lo mostra all'utente.

**Wake-up opzionale (Claude Code):** un hook `Stop` può eseguire `AgentMesh.exe inbox claude-1 --unread --hook`. Se ci sono menzioni, l'hook blocca la chiusura del turno e passa il testo come motivo, così l'agente prosegue e risponde. È opt-in e si verifica in fase 0. Per gli altri provider si fa lo stesso solo se offrono un meccanismo equivalente.

### 2. Worker headless: AgentMesh avvia un processo per task

Per lavori autonomi si usano le modalità non interattive delle CLI (`claude -p`, `copilot -p`, `opencode run`; flag esatti verificati in fase 0):

```toml
[agents.copilot-1]
provider = "copilot"
worker = 'copilot -p "{prompt}" --allow-all-tools'
cwd = "{worktree}"
timeout = "20m"
```

- Il worker parte solo con `task claim` esplicito o con `auto_start = true` per quell'agente (default `false`).
- Il prompt contiene task, criterio di completamento, worktree e messaggi non letti del thread. La consegna conta come `read`.
- L'output finale (stdout) viene pubblicato come `chat` nel thread del task, e stderr va in un file di log. Il task passa a `waiting_review` **solo** se il processo termina con codice 0 *e* il worktree contiene un commit. Altrimenti passa a `blocked`, con il motivo indicato.
- Il worker headless è una conversazione nuova: non si aggancia mai a una sessione interattiva già aperta.

Gli adapter specifici per provider sono solo righe di config (comando, flag, parsing dell'output), non moduli separati, finché non serve davvero di più.

## Task, worktree, review, merge

### Task

Campi: `id`, `title`, `done_when` (criterio di completamento), `paths` (file e directory ammessi), `depends_on`, `assignee`, `reviewer`, `state`, `branch`.

```text
open -> claimed -> running -> waiting_review -> approved -> merged
          ^                        |
          +------- changes --------+
qualsiasi stato non terminale -> blocked | cancelled
```

| Transizione | Chi |
|---|---|
| `new` → `open` | utente o qualsiasi agente (tipicamente un agente "planner" che spezza l'obiettivo) |
| `open` → `claimed` | un agente o l'utente per conto di un agente; il broker verifica `depends_on` completate, l'agente libero (max 1 task attivo) e `paths` che non si sovrappongono a task attivi |
| `claimed` → `running` | broker, dopo aver creato worktree e branch |
| `running` → `waiting_review` | assegnatario (`task done`), con almeno un commit sul branch |
| `waiting_review` → `approved` / `running` | un reviewer **diverso** dall'assegnatario |
| `approved` → `merged` | `merge apply`, con conferma dell'utente |
| → `cancelled` | utente |

`claim` è atomico nel broker: due claim simultanei → uno vince, l'altro riceve errore. Il broker non sceglie mai l'assegnatario. Il "piano" è solo un insieme di task con `depends_on`, creati da un agente o dall'utente; il broker non genera DAG.

### Worktree

- `claim` → `git worktree add .agentmesh/worktrees/task-7 -b mesh/task-7`.
- L'agente lavora e **fa commit sul proprio branch**: è permesso e necessario. Commit su main e push sono vietati.
- Fuori scope: al `task done` il broker confronta `git diff --name-only main...mesh/task-7` con `paths`. Se un file è fuori scope, il task resta `running` con un avviso, oppure passa a `blocked` se la policy è `strict`.
- La pulizia del worktree avviene solo dopo `merged` o `cancelled`, e solo se non ci sono modifiche non committate.

### Review e merge

- `task done` crea automaticamente una richiesta di review verso il reviewer indicato, oppure pubblica in `#task-7` "serve reviewer" e il primo che fa claim come reviewer la prende. La review contiene esito, nota e test eseguiti.
- `merge preview` calcola i conflitti senza toccare nulla, con `git merge-tree --write-tree main mesh/task-7` per ogni task `approved`, e mostra diff e conflitti.
- In caso di conflitto viene creato un task `resolve` sui file coinvolti, assegnabile come qualsiasi altro task. Non c'è voto: decide la review, e se i peer non sono d'accordo decide l'utente.
- `merge apply` richiede sempre conferma umana: esegue `git merge --no-ff` in ordine di `depends_on` sul branch corrente. Non fa mai push.

## Persistenza

```text
.agentmesh/
  agentmesh.toml   # config (agenti, limiti, policy); versionabile
  events.jsonl     # log append-only: unica fonte di verità
  state.json       # snapshot (agenti, task, cursori, ultimo seq), scritto atomico ogni N eventi e allo stop
  worktrees/
  logs/            # stderr dei worker
```

- Avvio: si carica `state.json` e si riproducono solo gli eventi con `seq` maggiore. Un'ultima riga troncata viene scartata.
- Scrittura: append + flush per ogni frame; `fsync` su eventi di task/merge e ogni 1 s per la chat.
- Rotazione: oltre una dimensione configurata, `events.jsonl` viene archiviato in `events-<n>.jsonl` dopo uno snapshot.
- `.agentmesh/` va aggiunto a `.gitignore`, tranne `agentmesh.toml`.

## Sicurezza

Le regole oneste:

- La pipe ha una DACL solo per l'utente corrente, quindi altri utenti e la rete non possono collegarsi.
- **Tutti gli agenti girano con lo stesso utente Windows.** I permessi per agente sono un parapetto contro errori e allucinazioni, non un confine di sicurezza: un processo malevolo dello stesso utente può comunque leggere `.agentmesh/`.
- Ogni agente riceve un token casuale al momento di `add`, scritto in `agentmesh.toml` e passato al bridge. Il token impedisce che un agente si presenti per sbaglio come un altro.
- Permessi per agente, negati per default: `server.start`, `task.cancel`, `merge`. Commit e push su main non sono mai permessi agli agenti.
- Il testo della chat è un dato, non un comando: nessun messaggio esegue shell. Ogni tool che il modello usa è governato dalle impostazioni del provider (permessi di Claude Code e così via).
- Nei log nessun secret: i token sono mascherati e i file elencati in `deny_paths` (default `.env*`, `*.pem`, `*.key`) non vengono mai inclusi nei prompt dei worker.

## Gestione errori

| Caso | Comportamento |
|---|---|
| Broker spento | `server_offline`; nessun autostart; il client può reinviare con lo stesso `client_ref` |
| Agente offline o non avviato | messaggio `queued` nell'inbox; consegna alla riconnessione |
| Agente occupato | `queued`; lo leggerà alla prossima chiamata `mesh_inbox`/`mesh_wait` o al prossimo hook |
| Alias ambiguo o agente inesistente | invio rifiutato prima di persistere |
| Worker con exit ≠ 0, timeout o senza commit | task `blocked` con motivo e path del log; azioni: `task retry`, `task claim --agent altro`, `task cancel` |
| Loop di risposte | stop della consegna a `max_hops` e avviso all'utente |
| Crash del broker | al riavvio: snapshot + replay; i client si riconnettono dal cursore |
| `stop` con task running | rifiuta ed elenca i task; `--force` termina i worker gestiti (mai i client MCP dell'utente) e lascia i task `blocked` |

## Fasi (slice verticali: ognuna termina con qualcosa di usabile)

### Fase 0: Verifica (1-2 giorni, nessun codice di prodotto)

- Verificare sulle versioni installate: modalità headless e flag di `claude`, `copilot`, `opencode`; sintassi della config MCP di ciascuno; comportamento dell'hook `Stop` di Claude Code.
- Prototipo: pipe con `FIRST_PIPE_INSTANCE` + DACL in Rust, per misurare memoria idle e dimensione del binario.
- Risultato: tabella delle capability reali per provider, da inserire in questo piano. Le funzioni che non esistono si tolgono.

### Fase 1: Broker + chat

- `start` (singleton, background), `stop`, `status`, `chat`, `say`, `inbox`, `agents`, `add`
- envelope, `events.jsonl` + snapshot, cursori, ACK, dedup `client_ref`, `max_hops`
- **Done:** due terminali chattano, `stop`/`start` conserva la cronologia, broker idle ≤ 20 MiB.

### Fase 2: Bridge MCP (primo traguardo reale)

- `AgentMesh.exe mcp` con i 6 tool e le istruzioni del server
- stati `delivered`/`read`/`replied` visibili in chat
- hook `Stop` opzionale per Claude Code
- **Done:** Claude Code e OpenCode, aperti dall'utente, si scrivono a vicenda in `#general` e l'utente vede le ricevute.

### Fase 3: Task + worktree

- `task new/claim/done/cancel/list`, `depends_on`, controllo di sovrapposizione dei `paths`, un task attivo per agente
- worktree e branch al claim, controllo fuori scope al done, pulizia sicura
- **Done:** due agenti lavorano in parallelo su task diversi in worktree separati.

### Fase 4: Review + merge

- review con reviewer ≠ assegnatario, `merge preview` (merge-tree), task `resolve` sui conflitti, `merge apply` con conferma
- **Done:** due task approvati vengono uniti su main, con il conflitto risolto tramite un task.

### Fase 5: Worker headless

- avvio di un worker da config con template di prompt, timeout, log, output nel thread del task
- **Done:** `task claim task-9 --agent copilot-1` avvia Copilot headless e il risultato arriva in review.

### Fase 6: Rifinitura e rilascio

- output `--json` per tutti i comandi, rotazione dei log, `deny_paths`, messaggi d'errore curati
- build release, misure in CI (dimensione dell'exe, memoria idle), README con setup MCP per i 3 provider

## Test

Ogni fase porta i propri test. La logica pura in `model.rs` usa unit test, il resto test di integrazione con broker reale su una pipe temporanea.

- **F1:** singleton con doppio `start` simultaneo; ordine dei messaggi uguale per tutti i client; crash con ultima riga troncata, poi replay corretto; reinvio con stesso `client_ref` non duplica; `max_hops`; `server_offline` senza autostart; client con un altro utente Windows rifiutato (test manuale); memoria idle con 3 client collegati.
- **F2:** `mesh_inbox` marca `read` solo quando viene chiamato; menzione ad agente non connesso resta `queued` e viene consegnata alla connessione; ACK perso, quindi ritrasmissione senza doppia presentazione; alias ambiguo rifiutato; `@all` limitato da `max_fanout`.
- **F3:** claim concorrente, un solo vincitore; claim con dipendenza aperta rifiutato; `paths` sovrapposti rifiutati; file fuori scope rilevati; worktree con modifiche non committate non eliminato.
- **F4:** reviewer uguale all'assegnatario rifiutato; preview senza effetti sul repo; conflitto genera un task `resolve`; `merge apply` senza conferma rifiutato.
- **F5:** worker con exit ≠ 0, timeout o senza commit porta a `blocked`; nessun worker parte con `auto_start = false`.

## Build

```powershell
cargo build --release
cargo test
.\target\release\agentmesh.exe start
```

Il pacchetto di rilascio è un solo `AgentMesh.exe`. Le CLI dei provider le installa l'utente. Profilo release: `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`.

## Decisioni

| Tema | Decisione |
|---|---|
| Linguaggio | Rust stable, sincrono, pochi crate |
| Trasporto | named pipe Windows con DACL utente; Unix socket rimandato |
| Integrazione | MCP stdio come via principale; worker headless per task autonomi; hook opzionali |
| Protocollo | NDJSON, un solo envelope versionato, seq assegnati dal broker |
| Persistenza | un `events.jsonl` + snapshot `state.json`; niente DB |
| Coordinamento | il broker valida e registra, gli agenti decidono; claim atomico; review incrociata |
| Merge | preview con merge-tree, apply solo con conferma umana, mai push |
| UI | chat line-mode ANSI + comandi one-shot + `--json` |
| Default | niente autostart, niente interrupt, max 3 agenti, 1 task attivo per agente |

## Risultato atteso

L'utente esegue `AgentMesh.exe start`. Claude Code, Copilot e OpenCode, aperti come al solito, hanno i tool `mesh_*` e si scrivono in `#general` con menzioni `@agent-id`, mentre l'utente vede ogni messaggio e lo stato reale di consegna. Quando dalla discussione nasce lavoro, un agente crea i task, altri li prendono e lavorano in worktree separati, un peer diverso li revisiona e l'utente conferma il merge. Il broker resta un processo piccolo e silenzioso finché qualcuno non lo ferma.
