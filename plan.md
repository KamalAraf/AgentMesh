# Piano: AgentMesh

## Obiettivo

Un unico eseguibile `AgentMesh.exe` che fa parlare e lavorare insieme Claude Code, GitHub Copilot CLI, OpenCode (e altri agenti CLI) su un repository locale, tramite una chat condivisa.

AgentMesh è un **postino con registro**: un broker locale on-demand che conserva messaggi, task e stato, e li consegna agli agenti. Non esegue modelli, non pianifica, non sceglie chi ha ragione. Tutta l'intelligenza (pianificare, dividere, implementare, revisionare) resta negli agenti; il broker applica solo regole deterministiche.

Requisiti:

- leggero: broker idle `<= 20 MiB` private bytes, ogni bridge `mcp` `<= 5 MiB`, totale broker + 3 bridge `<= 35 MiB` (la memoria dei processi AI è esclusa e misurata a parte); nessun busy-loop né polling (misurato: CPU media < 0,1% su 10 minuti di idle con 3 client collegati)
- solo riga di comando, Windows first, tutto locale (nessuna porta di rete, nessun cloud)
- agenti peer: nessun master permanente, solo ruoli temporanei (worker, reviewer, integrator)
- lavoro parallelo isolato in Git worktree
- trasparente: ogni messaggio, consegna e azione critica è nel log
- onesto: non dichiara mai "letto" o "completato" senza evidenza

Non-obiettivi MVP: Linux/macOS, agenti remoti, voto/consenso multi-agente, DAG automatico, TUI full-screen, messaggi privati, commit/push automatici sul branch base.

## Principi di design

1. **Il broker non decide.** Assegnazione, piano e review li propone un agente o l'utente; il broker valida transizioni e registra.
2. **Un solo log è la verità.** `events.jsonl` append-only; tutto il resto (inbox, cursori, stato task) è derivato o snapshot ricostruibile.
3. **Un solo envelope.** Messaggi di chat, task e eventi di sistema hanno lo stesso schema.
4. **Nessun push magico nel modello.** Un LLM legge solo quando ha un turno: via tool MCP, via nuovo processo headless o via hook del client. Il broker accoda, non interrompe.
5. **Pochi comandi, una sola sintassi.** `AgentMesh.exe <verbo> [argomenti]`, menzioni `@agent-id` nel testo.
6. **Default sicuri.** Niente autostart, niente interrupt, niente merge sul branch base senza conferma umana.
7. **Tutto a nome dell'utente.** Ogni azione visibile fuori da AgentMesh (commit, merge, tag e, quando verranno aggiunti, push, pull request e commenti su GitHub) usa **solo** l'identità git e le credenziali dell'utente. Niente account bot, niente co-autori AI, niente identità per agente. Dentro AgentMesh ogni messaggio conserva il proprio `agent_id` (`claude-1`, `copilot-1`), perché serve a instradare le menzioni e a sapere chi ha detto cosa. Nella storia git l'agente compare solo come trailer `AgentMesh-Agent: <agent-id>`, mai come autore.

## Esperienza utente

```text
AgentMesh.exe start [--background]     # avvia il broker (singleton) e apre la chat; --background ritorna al prompt
AgentMesh.exe stop [--drain [--timeout 10m]|--force]   # senza opzioni: rifiuta se ci sono task running; --drain li attende; --force li interrompe
AgentMesh.exe status [--json]          # broker, agenti, task, messaggi in coda
AgentMesh.exe chat                     # collega la chat line-mode al broker esistente
AgentMesh.exe say "testo @claude-1"    # pubblica in #general (o --room task-101, --reply msg-402)
AgentMesh.exe inbox [agent-id] [--unread]
AgentMesh.exe agents                   # id, modalità, stato, capability, ultimo presented/replied
AgentMesh.exe add <agent-id> --provider claude|copilot|opencode   # il worker si configura in agentmesh.toml (argv)
AgentMesh.exe task new|list|show|claim|done|block|retry|release|cancel ...
AgentMesh.exe review <task-id> approve|changes "<nota>"
AgentMesh.exe merge preview|apply
AgentMesh.exe mcp --agent <agent-id>   # server MCP stdio: lo lanciano i client AI, non l'utente
AgentMesh.exe instructions --agent <id>  # regole per gli agenti e comandi di setup MCP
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

- Singleton per repository: la named pipe `\\.\pipe\agentmesh-<repo-id>` creata con `FILE_FLAG_FIRST_PIPE_INSTANCE` fa da lock. Non servono lock file né mutex separati.
- `repo-id`: hash di `git rev-parse --path-format=absolute --git-common-dir`, passato da `std::fs::canonicalize` (che risolve junction e symlink) e reso minuscolo. Si usa la *common dir* e non `--show-toplevel`, così sottocartelle, alias del percorso e **i worktree degli agenti** puntano tutti allo stesso broker e alla stessa `.agentmesh/` del repository principale. Fuori da un repository git, `start` rifiuta.
- `start --background` rilancia se stesso con `DETACHED_PROCESS | CREATE_NO_WINDOW`, poi stampa PID e stato.
- I/O bloccante, un thread per client (massimo ~10 client), più un thread che scrive il log. Niente tokio, niente timer di polling. I timeout (TTL, scadenza dei task) si calcolano al prossimo evento o con un solo thread che dorme fino alla scadenza più vicina.
- In RAM tiene solo il registro agenti, i task aperti, i cursori e una coda limitata per client. Lo storico resta su disco e viene letto paginato.
- Limiti in byte: un frame al massimo 64 KiB (testo di chat ≤ 32 KiB); una risposta di `mesh_inbox`/`inbox` al massimo 256 KiB complessivi. Al limite in byte la risposta si chiude con `more: true` come per il limite in numero di messaggi. Il bridge inoltra riga per riga, senza accumulare. Diff e file grandi viaggiano come path o hash, mai come contenuto.
- Backpressure: se un client non consuma la propria coda, viene scollegato e riprenderà dal cursore.

### Dipendenze

`serde`, `serde_json` e `windows-sys` (named pipe, ACL, processi detached, Job Object, console e `BCryptGenRandom` per i token). `toml` si aggiunge solo con la config dei worker (fase 5). Niente framework, ORM, SDK MCP o runtime async. Il protocollo MCP (JSON-RPC su stdio) si scrive a mano con serde_json: `initialize` e `notifications/initialized`, `ping`, `tools/list`, `tools/call`, gestione di `notifications/cancelled` ed errori JSON-RPC standard. La fase 0 verifica questo sottoinsieme sui client reali. Se non basta, si valuta l'SDK. Il file `Cargo.lock` è versionato.

Alternativa da valutare in fase 0: il crate `interprocess` invece di `windows-sys` per le named pipe. Si adotta solo se riduce davvero il codice senza aumentare troppo il binario.

### Moduli

```text
src/
  main.rs          # solo i moduli e main()
  cli/             # interfaccia a riga di comando
    mod.rs         #   argomenti, dispatch, codici di uscita
    broker.rs      #   start (broker staccato) / stop / status
    messages.rs    #   say / inbox (anche hook Stop) / agents / add
    tasks.rs       #   task new|list|show|claim|done|block|retry|release|cancel
    setup.rs       #   instructions
  broker/          # il server
    mod.rs         #   stato, avvio, replay, loop delle connessioni, dispatch delle op
    admin.rs       #   hello / agents / status / add / stop (anche drain)
    messages.rs    #   say / inbox (long-poll)
    tasks.rs       #   transizioni dei task e lease
  model.rs         # envelope, menzioni, hop, stream per agente (logica pura)
  task.rs          # modello dei task, regole sui path, operazioni git dei worktree
  log.rs           # events.jsonl append/replay con indice sparso
  win.rs           # named pipe + ACL, random, ora locale, console
  repo.rs          # identità del repository, controlli git e .gitignore
  client.rs        # client richiesta/risposta della pipe
  mcp.rs           # bridge MCP stdio <-> pipe
  chat.rs          # chat line-mode (ANSI) e resa degli eventi
  worker.rs        # (fase 5) worker headless e Job Object
```

`model.rs` e le regole sui path di `task.rs` non fanno I/O: lì si concentrano gli unit test. Il broker applica le transizioni sotto un unico lock e chiama git solo fuori dal lock.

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
- Il client può mandare `client_ref` per l'idempotenza: un reinvio con la stessa coppia (`from`, `client_ref`) nella stessa sessione restituisce lo stesso `id`. Lo stesso `client_ref` usato da mittenti diversi non entra mai in conflitto. La mappa di dedup vive nello snapshot e riparte da zero con una nuova sessione.
- `to` vuoto vuol dire "solo pubblicazione": il messaggio è leggibile da tutti ma non sveglia nessuno.
- `hop` = `hop` del messaggio a cui si risponde + 1. Oltre `max_hops` (default 6) il broker accetta il messaggio ma non lo consegna ad agenti, e avvisa l'utente (anti ping-pong).

`kind` (lista chiusa, estendibile con una nuova versione):

```text
chat           messaggio libero (con o senza menzioni)
task           creazione o cambio di stato di un task (body: task_id, from_state, to_state, note)
review         esito di una review (approve | changes)
merge          preview o esito di un merge
receipt        ricevuta di consegna (delivered | presented) per un messaggio
agent          connesso, disconnesso, capability, stato
system         errori, avvisi, start/stop
```

### Stati di consegna (per destinatario)

```text
queued     salvato nel log; il destinatario non l'ha ancora ricevuto
delivered  il bridge o il worker l'ha ricevuto dal broker (ACK di trasporto)
presented  il testo è stato inserito nel contesto dell'AI: risultato di mesh_inbox/mesh_wait restituito al modello, oppure prompt passato al worker
replied    esiste un messaggio con reply_to verso questo: è l'unica prova che l'AI l'abbia elaborato
expired    TTL scaduto senza risposta (solo per messaggi con TTL; la chat non scade)
```

`accepted` non è uno stato: è la risposta sincrona a chi invia (`{ok, id, seq}`) e significa solo "persistito". Non esiste uno stato `read`: `presented` dimostra che il testo è stato mostrato al modello, non che il modello l'abbia letto o capito. Un agente che vuole confermare senza rispondere nel merito risponde con un breve `reply_to` ("preso in carico"). La UI mostra `presented` e `replied` con queste parole, senza icone tipo "letto". Gli stati del task sono separati e non vanno mescolati con questi.

### Consegna e ripresa

- **Stream e cursore.** Ogni agente ha **un solo stream**: gli eventi, in ordine di `seq` globale, delle stanze a cui è iscritto (dal `joined_seq` di ciascuna in poi), più tutti i messaggi in cui compare in `to`, anche se arrivano da stanze a cui non è iscritto. Il broker conserva **un solo cursore per agente**: l'ultimo `seq` del suo stream confermato. Non esistono cursori per stanza.
- Il cursore avanza solo con una conferma esplicita: `ack <seq>` per chat e worker, una chiamata `mesh_inbox` per il bridge MCP. Il bridge non tiene una coda propria: chiede al broker lo stream dopo il cursore. Alla riconnessione si riparte da `cursor + 1` (at-least-once).
- **Nuova iscrizione** a una stanza (per esempio a un task appena assegnato): il broker fissa `joined_seq` e mette nello stream un evento `system` "iscritto a #task-7, N messaggi precedenti", con il puntatore allo storico. I messaggi precedenti all'iscrizione non vengono saltati: non sono mai stati "nuovi" per quell'agente, e si leggono con `mesh_inbox(room=task-7, before_seq=...)`. Uscendo da una stanza non arriva più nulla da lì, tranne le menzioni dirette.
- Dedup lato bridge sull'`id`: un frame ritrasmesso non viene ripresentato al modello.
- **Queue-while-busy** per default: il broker non interrompe mai un turno. Un interrupt è fuori dall'MVP.
- `@all` genera una consegna per agente, con limite `max_fanout` (default 5). Un agente non viene mai svegliato dai propri messaggi.

## Integrazione con gli agenti

Esistono due modalità, dichiarate per ogni agente e mostrate in `agents`:

### 1. MCP (modalità principale): l'agente già aperto dall'utente

"Copilot" in questo piano significa sempre **GitHub Copilot CLI** (non l'estensione dell'IDE). Claude Code, Copilot CLI e OpenCode dichiarano supporto per server MCP locali via stdio: la fase 0 lo verifica su ciascuno, e un provider che non lo supporta resta solo worker headless. L'utente registra il bridge una volta, per esempio:

```powershell
claude mcp add agentmesh -- AgentMesh.exe mcp --agent claude-1
```

Per Copilot CLI e OpenCode la configurazione equivalente va nei rispettivi file di config MCP. La sintassi esatta si verifica in fase 0 sulla versione installata.

Tool esposti (pochi, con descrizioni chiare):

```text
mesh_inbox(room?, before_seq?, limit=50)  (anche limitato a 256 KiB per risposta) senza argomenti: tutti i messaggi nuovi dopo il mio cursore nelle stanze a cui sono iscritto; marca presented e avanza il cursore. Con room/before_seq: storico più vecchio, senza toccare il cursore
mesh_say(text, room?, reply_to?)          pubblica; le @menzioni nel testo diventano destinatari
mesh_wait(timeout_s=30, max 120)          blocca fino a un nuovo messaggio per me o al timeout
mesh_agents()                             chi c'è e in che stato
mesh_task(action, ...)                    new | list | claim | done | block | retry | release | cancel (cancel solo con permesso task.cancel)
mesh_review(task_id, verdict, note)
```

**Lettura della chat pubblica.** Ogni agente è iscritto a `general` e, automaticamente, alle stanze dei task di cui è assegnatario o reviewer. `mesh_inbox` legge il suo stream dal cursore unico (vedi *Stream e cursore*) e restituisce **tutti** i messaggi nuovi di quelle stanze, non solo le menzioni: un agente vede l'intero flusso pubblico, anche ciò che non è indirizzato a lui. L'ordine è per `seq`, con le menzioni marcate `"to_me": true`. Se i messaggi nuovi superano `limit`, la risposta include `"more": true` e il cursore dell'agente avanza solo fino all'ultimo messaggio restituito, quindi nulla viene saltato. `presented` si registra solo per i destinatari espliciti; per gli altri avanza soltanto il cursore.

**Regole per l'agente.** Le regole (controllare `mesh_inbox` all'inizio e ai checkpoint, rispondere con `reply_to`, non usare `@all` senza motivo, non rispondere a se stessi, lavorare solo nel proprio worktree, `task block` prima di fermarsi) stanno in tre posti:
1. nelle **descrizioni dei tool**, che i client mostrano sempre al modello;
2. nel campo `instructions` del server MCP, che non tutti i client passano al modello (la fase 0 verifica quali lo fanno);
3. in `AgentMesh.exe instructions --agent <id>`, che stampa lo stesso testo da incollare in `CLAUDE.md` o `AGENTS.md` per i client che ignorano `instructions`.

Il limite va detto in modo esplicito: **non è una chat push in tempo reale**. Il modello legge solo quando ha un turno e chiama un tool. Se l'agente è inattivo, il messaggio resta `queued` o `delivered` e la chat lo mostra all'utente.

`mesh_wait` costa poco al broker, ma tiene occupato il turno del modello finché aspetta, e alcuni client hanno un proprio timeout sui tool. Va usato solo quando l'agente aspetta davvero una risposta, con un timeout breve, e se il client annulla la chiamata (`notifications/cancelled`) termina subito.

**Wake-up opzionale (Claude Code):** un hook `Stop` può eseguire `AgentMesh.exe inbox claude-1 --unread --hook`. Se ci sono menzioni, l'hook blocca la chiusura del turno e passa il testo come motivo, così l'agente prosegue e risponde. È opt-in e si verifica in fase 0. Per gli altri provider si fa lo stesso solo se offrono un meccanismo equivalente.

### 2. Worker headless: AgentMesh avvia un processo per task

Per lavori autonomi si usano le modalità non interattive delle CLI (`claude -p`, `copilot -p`, `opencode run`; flag esatti verificati in fase 0):

```toml
[agents.copilot-1]
provider = "copilot"
worker = ["copilot", "-s"]                 # argv, mai una stringa shell; il prompt arriva da stdin
allow_tools = ["shell(git:*)", "write"]   # tradotti nei flag di allow-list del provider; mai "allow all"
cwd = "{worktree}"
timeout = "20m"
```

**Avvio sicuro.** `worker` è un array argv. AgentMesh lo avvia con `std::process::Command`, senza shell, e sostituisce i segnaposto **per singolo argomento**. Il prompt non viene mai concatenato in una riga di comando: passa sempre da stdin, che la fase 0 ha verificato su tutte e tre le CLI. In questo modo virgolette e metacaratteri nel testo sono innocui, e si evita il limite di circa 32K caratteri della riga di comando di Windows. Le CLI installate via npm su Windows sono spesso shim `.cmd`, che `cmd.exe` interpreta: la fase 0 risolve l'eseguibile reale (`node <script>` o `.exe`). Se resta solo lo shim, nessun testo dell'utente o degli agenti va comunque negli argomenti, perché il prompt viaggia su stdin.

**Albero dei processi.** Ogni worker viene avviato sospeso (`CREATE_SUSPENDED`), assegnato a un **Job Object** dedicato con `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` e solo dopo ripreso, così anche i processi figli che genera (shell, `node`, tool) restano nel job. Per terminarlo (timeout, `task cancel`, `stop --force`) si usa `TerminateJobObject`, che chiude l'intero albero. Prima di `task retry` o del rilascio della lease, il broker verifica con `QueryInformationJobObject` che il job abbia 0 processi attivi; altrimenti ritenta la terminazione e, se fallisce, lascia il task `blocked` con l'elenco dei PID superstiti. Se il broker va in crash, la chiusura dell'handle del job termina i worker: nessun processo orfano continua a scrivere nel worktree.

Il worker parte con i permessi minimi dichiarati in `allow_tools`. I flag del provider (allow-list, modalità di approvazione) si verificano in fase 0. Le modalità "consenti tutto" (`--allow-all-tools`, `--dangerously-skip-permissions` e simili) non sono mai il default: l'utente le abilita per un singolo agente, e `agents` le segnala in evidenza. Se il provider chiede un'approvazione che in headless non arriva, il task passa a `blocked` con il motivo.

- Il worker parte solo con `task claim` esplicito o con `auto_start = true` per quell'agente (default `false`).
- Il prompt contiene task, criterio di completamento, worktree e messaggi non letti del thread. La consegna conta come `presented`.
- L'output finale (stdout) viene pubblicato come `chat` nel thread del task, e stderr va in un file di log. Il task passa a `waiting_review` **solo** se il processo termina con codice 0 *e* il branch ha almeno un commit dopo `fork_point`. Altrimenti passa a `blocked`, con il motivo indicato.
- Il worker headless è una conversazione nuova: non si aggancia mai a una sessione interattiva già aperta.

Gli adapter specifici per provider sono solo righe di config (comando, flag, parsing dell'output), non moduli separati, finché non serve davvero di più.

## Task, worktree, review, merge

### Task

Campi: `id`, `title`, `done_when` (criterio di completamento), `paths` (file e directory ammessi), `depends_on`, `assignee`, `reviewer`, `state`, `branch`, `fork_point` (il commit da cui è partito il branch del task, fissato quando il branch viene creato e mai cambiato: per un task normale è il commit di `<base>` al primo claim, per un task `resolve` è `P(i-1)`).

```text
open -> claimed -> running -> waiting_review -> approved -> merged
  ^                  ^   |         |
  |                  |   |         +-- changes --> running
  |                  |   v
  +--- release ---- blocked
                     (retry: stesso assegnatario)
qualsiasi stato non terminale -> cancelled
```

| Transizione | Chi |
|---|---|
| `new` → `open` | utente o qualsiasi agente (tipicamente un agente "planner" che spezza l'obiettivo) |
| `open` → `claimed` | un agente o l'utente per conto di un agente; il broker verifica `depends_on` completate, l'agente libero (max 1 task attivo) e `paths` che non si sovrappongono a task attivi |
| `claimed` → `running` | broker, dopo aver creato worktree e branch |
| `running` → `waiting_review` | assegnatario (`task done`), con almeno un commit sul branch dopo `fork_point` e il controllo di scope superato |
| `waiting_review` → `approved` / `running` | un reviewer **diverso** dall'assegnatario |
| `approved` → `merged` | `merge apply`, con conferma dell'utente |
| `running` → `blocked` | assegnatario (`task block "motivo"`, anche per fermarsi a un checkpoint) o broker (timeout, errore del worker, stop forzato) |
| `blocked` → `running` | assegnatario o utente (`task retry`): **stesso** assegnatario, **stesso** worktree e branch; solo se il Job Object del worker ha 0 processi |
| `blocked` → `open` | assegnatario (`task release`): il broker verifica solo che il Job Object di un eventuale worker abbia 0 processi, perché è l'agente stesso a dichiarare di essersi fermato. Oppure utente (`task release --force`), con le stesse verifiche della riga seguente. In entrambi i casi la lease viene liberata e `assignee` azzerato, mentre `branch`, `fork_point` e worktree **restano** sul task |
| `claimed` / `running` / `blocked` → `open` | **solo l'utente**, con `task release --force` (un agente in `running` deve prima fare `task block`). Le verifiche sono **identiche per tutti e tre gli stati**, perché anche un task `blocked` può avere un agente MCP che sta ancora scrivendo. Nell'ordine: (1) se c'è un worker gestito, `TerminateJobObject` e controllo che il job abbia 0 processi, altrimenti rifiuta; (2) se l'assegnatario ha un bridge MCP connesso, la CLI lo segnala e chiede una conferma esplicita ("claude-1 è ancora connesso: confermi che si è fermato?"); (3) mostra le modifiche non committate nel worktree. Dopo il rilascio il broker invia all'ex assegnatario un messaggio di sistema ("task-7 non è più tuo, non scrivere nel worktree") e registra l'evento con la conferma dell'utente |
| `open` → `claimed` (riassegnazione) | come un claim normale. Se il task ha già un `branch`, il nuovo assegnatario riprende quel worktree e branch, con i commit del precedente; non se ne crea uno nuovo |
| → `cancelled` | utente |

**Lease del worktree.** Un task `claimed`/`running`/`blocked` appartiene al suo assegnatario, che ne tiene la *lease*: nessun altro agente può fare claim su quel task o scrivere nel suo worktree, anche se il broker l'ha portato a `blocked` (timeout, `stop --force`). Un agente MCP esterno potrebbe infatti stare ancora lavorando senza che il broker lo sappia. Riassegnare a un altro agente richiede di liberare prima la lease: l'assegnatario conferma di essersi fermato (`task release`), oppure l'utente se ne assume la responsabilità (`task release --force`). Il task torna `open` e chiunque può fare claim (`task claim task-7 --agent altro`). `claim` non è mai ammesso direttamente da `blocked`: la sequenza è sempre `release` → `open` → `claim`. Il worktree resta com'è, con le modifiche non committate del precedente assegnatario, e il nuovo assegnatario riparte da lì.

`claim` è atomico nel broker: due claim simultanei → uno vince, l'altro riceve errore. Il broker non sceglie mai l'assegnatario. Il "piano" è solo un insieme di task con `depends_on`, creati da un agente o dall'utente; il broker non genera DAG.

### Worktree

- Branch base: al primo `start` il broker rileva il branch corrente (non presume `main`) e lo salva in `state.json` come `base`; si può cambiare con `--base <branch>`. In questa sezione `<base>` indica quel branch.
- **Working tree sporco.** `start` esegue `git status --porcelain` e, se ci sono modifiche non committate, avvisa e le elenca: i worktree partono dal commit di `<base>` e quelle modifiche non saranno visibili agli agenti. Al `claim`, se modifiche non committate toccano i `paths` del task, il claim viene rifiutato finché l'utente non le committa o le mette da parte; se toccano altri file, il claim procede con un avviso.
- Primo `claim` → `git worktree add .agentmesh/worktrees/task-7 -b mesh/task-7 <base>`, e `fork_point` = commit risolto di `<base>` in quel momento. Un claim successivo, dopo un release, o un `retry` riusano il worktree esistente; se è stato cancellato a mano, lo ricreano dal branch `mesh/task-7`, mai da `<base>`.
- L'agente lavora e **fa commit sul proprio branch**: è permesso e necessario. Commit su `<base>` e push sono vietati.
- **Identità dei commit:** tutti i commit, sia quelli degli agenti nei worktree sia i merge di AgentMesh, sono a nome dell'utente, con la `user.name`/`user.email` configurata nel repository. AgentMesh non imposta `GIT_AUTHOR_*`/`GIT_COMMITTER_*` e non aggiunge co-autori AI. Il worktree non ha una config git propria, quindi eredita quella del repo. L'agente che ha scritto il commit si indica solo con il trailer `AgentMesh-Agent: <agent-id>`, che le istruzioni chiedono di aggiungere. Alcune CLI aggiungono da sole trailer di co-autore (per esempio `Co-Authored-By` di Claude Code): la fase 0 verifica come disattivarli per ogni provider, e `agentmesh.toml` lo documenta.
- Fuori scope: al `task done` il broker confronta `git diff --name-only <fork_point> mesh/task-7` con `paths`. Si usa il `fork_point` del task e non `<base>`: così un task `resolve`, che parte da `P(i-1)`, non si vede attribuire i file dei task già integrati, e un `<base>` avanzato nel frattempo non cambia il risultato. Per un task `resolve`, `paths` è quello del task in conflitto `task-N`: i file in conflitto stanno per forza lì, perché `task-N` li ha modificati superando a sua volta il controllo. Se un file è fuori scope, il task resta `running` con un avviso, oppure passa a `blocked` se la policy è `strict`.
- La pulizia del worktree avviene solo dopo `merged` o `cancelled`, e solo se non ci sono modifiche non committate.

### Review e merge

- `task done` crea automaticamente una richiesta di review verso il reviewer indicato, oppure pubblica in `#task-7` "serve reviewer": diventa reviewer il primo agente, diverso dall'assegnatario, che invia `review`/`mesh_review` su quel task; le review successive di altri agenti vengono rifiutate. La review contiene esito, nota e test eseguiti.
- `merge preview` simula l'**integrazione cumulativa**, non ogni task da solo. Ordine: topologico su `depends_on`, a parità per id del task (deterministico). Si parte da `P0 = <base>` e, per ogni task approvato, si calcola `T = git merge-tree --write-tree P(i-1) mesh/task-N` e poi `P(i) = git commit-tree T -p P(i-1) -p mesh/task-N -m "mesh: merge task-N"`. Ogni passo vede quindi tutti i merge precedenti, e due branch puliti rispetto alla base ma in conflitto tra loro vengono scoperti. Si scrivono solo oggetti git, senza worktree né checkout. I commit di merge usano l'identità git già configurata nel repository (`user.name`/`user.email`, come un `git merge` dell'utente). Se manca, `merge preview` si ferma con un errore chiaro: AgentMesh non inventa un'identità. Ogni messaggio porta i trailer `AgentMesh-Task: task-N` e `Reviewed-by: <agent-id>`, così si vede chi ha implementato e chi ha approvato. Il risultato finale va nel ref `refs/agentmesh/preview`, insieme al commit di `<base>` da cui è partito. Facoltativo: `merge preview --test` crea un worktree temporaneo sul commit di preview, lancia il comando di test configurato e poi lo rimuove.
- Ogni `merge preview` come **primo passo cancella** `refs/agentmesh/preview` (e i relativi metadati in `state.json`), quindi un preview fallito o interrotto non lascia mai applicabile un risultato precedente. Il ref viene riscritto solo se l'intera simulazione è pulita.
- In caso di conflitto la simulazione si ferma al primo task che confligge e lo mostra con i task già integrati prima di lui. L'ultimo commit pulito `P(i-1)` viene fissato creando subito il branch `mesh/resolve-task-N` su quel commit (un branch vero, che sopravvive a riavvii e al garbage collection), e insieme si crea il task `resolve` con quel branch, `fork_point = P(i-1)` e `paths` uguali a quelli di `task-N`. Nel suo worktree l'agente unisce `mesh/task-N` e risolve. Se `P(i-1)` è ancora `<base>` (conflitto al primo task), il branch parte da `<base>`. Una volta approvato, `resolve` prende il posto di task-N nell'ordine; quando `merge apply` lo unisce, anche task-N passa a `merged`, e se il resolve viene cancellato task-N torna `approved` in attesa di un nuovo tentativo. Non c'è voto: decide la review, e se i peer non sono d'accordo decide l'utente.
- `merge apply` richiede sempre conferma umana. Prima verifica che il repo principale sia su `<base>`, che il working tree sia pulito, che `<base>` sia ancora il commit da cui è partito il preview e che i branch dei task non siano cambiati; altrimenti ripete il preview. Poi esegue `git merge --ff-only refs/agentmesh/preview`. In questo modo viene applicato **esattamente** il risultato previsto e testato, con un merge commit per ogni task. Non fa mai push.

## Persistenza

```text
.agentmesh/
  agentmesh.toml   # config (agenti, limiti, policy); versionabile, senza segreti
  tokens.json      # token degli agenti; mai versionato
  events.jsonl     # log append-only: unica fonte di verità
  state.json       # snapshot (agenti, task, cursori, ultimo seq), scritto atomico ogni N eventi e allo stop
  worktrees/
  logs/            # stderr dei worker
```

- Avvio: si carica `state.json` (sessione, base, cursori) e si rilegge `events.jsonl` per ricostruire agenti, dedup e indice sparso. Un'ultima riga troncata viene scartata; una riga corrotta in mezzo blocca l'avvio senza perdere dati. La rotazione (sotto) tiene limitato il tempo di avvio.
- Scrittura: append + flush per ogni frame; `fsync` su eventi di task/merge e ogni 1 s per la chat.
- Rotazione: oltre una dimensione configurata, `events.jsonl` viene archiviato in `events-<n>.jsonl` dopo uno snapshot.
- `.agentmesh/` va aggiunto a `.gitignore`, tranne `agentmesh.toml`. `start` controlla che `tokens.json` sia ignorato da git (`git check-ignore`) e in caso contrario rifiuta di partire.

## Sicurezza

Le regole oneste:

- La pipe ha una DACL solo per l'utente corrente, quindi altri utenti e la rete non possono collegarsi.
- **Tutti gli agenti girano con lo stesso utente Windows.** I permessi per agente sono un parapetto contro errori e allucinazioni, non un confine di sicurezza: un processo malevolo dello stesso utente può comunque leggere `.agentmesh/`.
- **Una sola connessione attiva per `agent_id`.** Se arriva un secondo `mcp --agent claude-1` mentre il primo è collegato, viene rifiutato con `agent_already_connected` (con il PID del bridge attivo) e il cursore non viene toccato. Una connessione caduta viene rilevata subito dalla chiusura della pipe, quindi un bridge riavviato dopo un crash si ricollega senza attese. Due sessioni Claude contemporanee usano ID distinti (`claude-1`, `claude-2`). Fa eccezione l'utente (`user`): può avere più terminali di chat insieme, ma non ha cursore di consegna; ogni chat mostra gli ultimi N messaggi e poi il flusso live.
- Ogni agente riceve un token casuale al momento di `add`, salvato in `.agentmesh/tokens.json` (ignorato da git, mai in `agentmesh.toml`). Il bridge lo legge da lì tramite `--agent`, così il token non compare nella config MCP del client. Serve solo a impedire che un agente si presenti per sbaglio come un altro: le ACL della pipe restano la vera protezione.
- Permessi per agente, negati per default: `server.start`, `task.cancel`, `merge`. Commit e push sul branch base non sono mai permessi agli agenti.
- Il testo della chat è un dato, non un comando: nessun messaggio esegue shell. Ogni tool che il modello usa è governato dalle impostazioni del provider (permessi di Claude Code e così via).
- Nei log nessun secret: i token sono mascherati e i file elencati in `deny_paths` (default `.env*`, `*.pem`, `*.key`) non vengono mai inclusi nei prompt dei worker.

## Gestione errori

| Caso | Comportamento |
|---|---|
| Broker spento | `server_offline`; nessun autostart; il client può reinviare con lo stesso `client_ref` |
| Agente offline o non avviato | messaggio `queued` nell'inbox; consegna alla riconnessione |
| Agente occupato | `queued`; lo leggerà alla prossima chiamata `mesh_inbox`/`mesh_wait` o al prossimo hook |
| Alias ambiguo o agente inesistente | invio rifiutato prima di persistere |
| Worker con exit ≠ 0, timeout o senza commit | task `blocked` con motivo e path del log; azioni: `task retry` (stesso agente), `task release` + `task claim --agent altro`, `task cancel` |
| Loop di risposte | stop della consegna a `max_hops` e avviso all'utente |
| Crash del broker | al riavvio: snapshot + replay; i client si riconnettono dal cursore |
| `stop` con task running | `stop` senza opzioni rifiuta ed elenca i task. `--drain`: nessun nuovo claim o worker. Pubblica a ogni assegnatario un messaggio di sistema ("stop richiesto: committa e chiudi con `task done` o `task block`"), poi attende che **ogni** task, gestito o MCP, esca da `running`, e infine si arresta. Lo stato di drain vive nel broker; il comando `stop` mostra solo chi stiamo aspettando. Se scade `--timeout` (default 10 minuti) o l'utente preme Ctrl+C, il drain viene **annullato**: il broker torna operativo e accetta di nuovo claim, nulla viene terminato e l'elenco dei task ancora running resta a schermo. Da lì si può riprovare o usare `--force`. `--force`: termina i worker gestiti con tutti i loro processi figli (Job Object, vedi sopra) e verifica che non ne resti nessuno, poi porta tutti i task running (anche quelli MCP) a `blocked` con il worktree intatto e la lease ancora al vecchio assegnatario: si riprendono con `task retry`, oppure si riassegnano solo dopo `task release`. I client MCP dell'utente non vengono mai terminati: le chiamate successive ricevono `server_offline` finché il broker non riparte |

## Fasi (slice verticali: ognuna termina con qualcosa di usabile)

### Fase 0: Verifica (1-2 giorni, nessun codice di prodotto)

- Verificare sulle versioni installate: modalità headless e flag di permesso/allow-list di `claude`, `copilot`, `opencode`; sintassi della config MCP di ciascuno; comportamento dell'hook `Stop` di Claude Code; versione di git ≥ 2.38 (serve `merge-tree --write-tree`); per ogni CLI, se aggiunge trailer di co-autore ai commit e come si disattivano.
- Server MCP minimo scritto a mano, provato con i 3 client: handshake, `tools/list`/`tools/call`, errori, cancellazione, timeout dei tool lato client, `mesh_wait` da 30 s, e se il campo `instructions` arriva davvero al modello.
- Worker: come ciascuna CLI accetta il prompt (stdin, file o argomento) e se l'eseguibile è uno shim `.cmd`.
- Misura: memoria del bridge `mcp` idle (obiettivo ≤ 5 MiB).
- Prototipo: pipe con `FIRST_PIPE_INSTANCE` + DACL in Rust, per misurare memoria idle e dimensione del binario.
- Risultato: tabella delle capability reali per provider, da inserire in questo piano. Le funzioni che non esistono si tolgono.

#### Risultati fase 0 (verificati il 2026-12-09)

Ambiente: Windows 11, git 2.51, Rust 1.100.1 stable `x86_64-pc-windows-msvc` (installato con `winget install Rustlang.Rustup`), Visual Studio 2022 con strumenti C++ e Windows SDK 10.0.26100 (linker MSVC disponibile).

| | Claude Code 2.1.340 | Copilot CLI 1.0.99 | OpenCode 2.3.0 |
|---|---|---|---|
| Eseguibile reale | `~\.local\bin\claude.exe` (nativo) | shim npm `.cmd` → `node …\npm\node_modules\@github\copilot\npm-loader.js` | shim npm `.cmd` → `…\npm\node_modules\@opencode\cli\bin\opencode.exe` |
| Headless | `claude -p` | `copilot -s` (oppure `-p <testo>`) | `opencode run` |
| Prompt da stdin | verificato | verificato (stdin senza `-p`) | verificato |
| Permessi minimi | `--allowedTools`, `--disallowedTools`, `--permission-mode` | `--allow-tool`, `--deny-tool`, `--available-tools` | regole `permission` nella config; `--auto` approva solo ciò che non è negato |
| Tool senza permesso in headless | da verificare in fase 5 | **negato senza bloccarsi, exit 0** (verificato) | da verificare in fase 5 |
| Output strutturato | `--output-format json\|stream-json` | `--output-format json` (JSONL) | `--format json` |
| Aggiunta server MCP | `claude mcp add <nome> -- <cmd…>` | `copilot mcp add <nome> -- <cmd…>` | `opencode mcp add <nome> -- <cmd…>` |
| MCP di progetto | `.mcp.json` | `.mcp.json` o `.github/mcp.json` | config di progetto |
| `instructions` MCP al modello | **sì** (verificato in fase 2) | **no per default**: solo con `--allow-all-mcp-server-instructions` (verificato in fase 2) | **sì** (verificato in fase 2) |
| Skill (`SKILL.md`) | `~/.claude/skills/`, `.claude/skills/` | `~/.copilot/skills/`, **`~/.agents/skills/`**, `.agents/skills/`, `.claude/skills/` | da verificare |

Conseguenze per il piano:

- **Worker e shim:** `copilot` e `opencode` sono shim `.cmd` npm. AgentMesh risolve lo shim (formato standard di `cmd-shim`: la riga con `"%dp0%\…"`) e avvia direttamente `node <script>` o l'`.exe`, mai il `.cmd`. Il prompt passa **sempre da stdin**, perché tutte e tre le CLI lo supportano: il segnaposto `{prompt_file}` non serve e si toglie.
- **Nessun "consenti tutto":** l'help di Copilot dice che `--allow-all-tools` è "required for non-interactive mode", ma in pratica non lo è. Con `--allow-tool write` il worker scrive il file e senza permesso il tool viene negato. Resta quindi la regola dei permessi minimi.
- **Tool negato = exit 0:** un worker a cui manca un permesso non si blocca e termina con successo senza aver fatto il lavoro. La regola "`waiting_review` solo con exit 0 **e** almeno un commit dopo `fork_point`" è indispensabile.
- **Modello OpenCode:** il modello predefinito può non essere disponibile ("not available in your country"). Il worker OpenCode deve indicare il modello con `-m` nella config (per esempio `opencode/big-pickle`, verificato).
- **Istruzioni:** Copilot conferma che il campo `instructions` del server MCP non basta. Valgono le descrizioni dei tool e `AgentMesh.exe instructions`.
- **Skill condivise:** la cartella `~/.agents/skills/` è letta da Copilot e usata da `npx skills` (che crea anche il collegamento per Claude Code). È il posto naturale per la skill globale di AgentMesh (fase 6).
- Rimandati alle fasi in cui c'è il codice per provarli: `instructions` MCP e hook `Stop` (fase 2, fatti: vedi le note della fase 2), comportamento dei permessi di Claude e OpenCode in headless (fase 5), disattivazione dei trailer di co-autore delle CLI (fase 3).

### Fase 1: Broker + chat

- `start` (singleton, background), `stop`, `status`, `chat`, `say`, `inbox`, `agents`, `add`
- envelope, `events.jsonl` + snapshot, cursori, ACK, dedup `client_ref`, `max_hops`
- **Done:** due terminali chattano, `stop`/`start` conserva la cronologia, broker idle ≤ 20 MiB.

#### Note di implementazione fase 1 (completata il 2026-12-09)

- **Richiesta/risposta + long-poll.** Su una named pipe sincrona di Windows, una `ReadFile` bloccata blocca anche le `WriteFile` di altri thread sullo stesso handle. Ogni connessione è quindi strettamente richiesta/risposta. I messaggi live arrivano con `inbox` + `wait_s`: il broker dorme su una `Condvar` e risponde appena arriva un evento. La chat usa due connessioni (invio e ricezione). Una connessione inattiva resta in `ReadFile`, quindi la chiusura del client si vede subito. Durante un'attesa il broker scrive ogni 10 s una riga vuota di keepalive, che rivela i client spariti.
- **Ereditarietà degli handle.** Su Windows un figlio eredita tutti gli handle ereditabili del padre. Senza precauzioni il broker staccato ereditava la pipe da cui chi esegue `start` legge l'output, e quel lettore (un test, il tool Bash di un agente) restava appeso per sempre. `start` rende non ereditabili i propri stdin/stdout/stderr prima di lanciare il broker.
- **Nessuna finestra.** Il broker parte con `CREATE_NO_WINDOW` (console invisibile), non con `DETACHED_PROCESS`: un processo senza console fa aprire a Windows una finestra visibile per ogni figlio console, come git. Con la console invisibile i figli la ereditano. Vale anche per i worker (fase 5).
- **Eseguibile in uso.** Il broker è lo stesso `AgentMesh.exe`, e Windows non permette di sostituire un eseguibile in esecuzione: per aggiornarlo, e per ricompilare durante lo sviluppo, prima `stop`. I test di integrazione fermano sempre il proprio broker, anche quando falliscono.
- **Messaggi di sistema.** Gli eventi di sistema pubblici (broker avviato/arrestato) non entrano nello stream degli agenti: sarebbero token sprecati a ogni lettura. Arrivano solo quelli indirizzati all'agente.
- **Messaggi fermati dal limite di hop.** Restano nel log per l'utente ma sono esclusi dallo stream di **tutti** gli agenti, anche come messaggi pubblici della stanza; altrimenti un agente potrebbe riprendere il ping-pong.
- **Output non su console.** Quando l'output è una pipe (per esempio letto da un agente), la resa usa solo ASCII (`->`, `re:`, `[@me]`): PowerShell decodifica le pipe con la codepage OEM e i simboli Unicode diventerebbero illeggibili.
- **`tokens.json`** invece di `tokens.toml`, per non aggiungere la dipendenza `toml` prima del necessario.
- **Misure (build release, 3 agenti collegati in long-poll, 60 s di inattività):** memoria privata 0,98 MiB (obiettivo ≤ 20), working set 7,1 MiB, CPU 0,0022% (obiettivo < 0,1%), 5 thread, eseguibile 438 KB.
- **Test:** 26 unitari e 9 di integrazione (binario e broker veri su repository git temporanei).

### Fase 2: Bridge MCP (primo traguardo reale)

- `AgentMesh.exe mcp` con i 6 tool, `instructions`, `AgentMesh.exe instructions`, stream per agente con iscrizioni alle stanze
- stati `delivered`/`presented`/`replied` visibili in chat
- hook `Stop` opzionale per Claude Code
- **Done:** Claude Code e OpenCode (e Copilot CLI, se la fase 0 conferma MCP), aperti dall'utente, si scambiano messaggi in `#general` **quando hanno un turno e chiamano i tool**, e l'utente vede le ricevute. Non è richiesta la consegna push in tempo reale.

#### Note di implementazione fase 2 (completata il 2026-12-09)

- **Tool:** in questa fase `mesh_inbox`, `mesh_say`, `mesh_wait` e `mesh_agents`. `mesh_task` arriva con la fase 3 e `mesh_review` con la fase 4: un tool che non fa ancora niente confonderebbe il modello.
- **Prova reale con i 3 client**, ognuno con una domanda dell'utente in chat: tutti hanno letto la menzione con `mesh_inbox`, risposto con `mesh_say` e `reply_to` corretto, e l'utente ha visto la ricevuta `presented` e la risposta.
  - **Claude Code:** `claude -p --mcp-config <file> --strict-mcp-config` (la configurazione dell'utente non si tocca). Il campo `instructions` arriva al modello.
  - **Copilot CLI:** `copilot -s --additional-mcp-config @<file> --allow-tool agentmesh`. Il campo `instructions` arriva al modello **solo** con `--allow-all-mcp-server-instructions`: lo useranno il worker (fase 5) e le istruzioni di setup.
  - **OpenCode:** legge i server MCP da `opencode.json` nella radice del progetto; la variabile `OPENCODE_CONFIG` viene ignorata. Il campo `instructions` arriva al modello. Il servizio in background `opencode serve --service` tiene vivi i bridge MCP anche dopo la fine di `opencode run`: per ricompilare o aggiornare `AgentMesh.exe` bisogna chiudere anche quei bridge.
- **`mesh_wait`** usa una connessione propria in un thread, così `ping` e gli altri tool non si bloccano durante l'attesa. Aspetta in modalità peek e consuma i messaggi solo se la richiesta non è stata annullata (`notifications/cancelled`): un messaggio non risulta mai `presented` senza essere arrivato al modello. Se il client chiude stdin il bridge esce subito, anche con un'attesa in corso.
- **Bridge resiliente:** `initialize` riesce anche fuori da un repository o con il broker spento; ogni tool spiega allora al modello cosa chiedere all'utente (`AgentMesh.exe start`). Se il broker si riavvia, la connessione di sessione si riapre da sola alla chiamata successiva.
- **Hook `Stop` di Claude Code:** `AgentMesh.exe inbox <agent> --hook`. Restituisce `{"decision":"block","reason":...}` con i messaggi solo se ci sono menzioni nuove per l'agente; altrimenti non stampa nulla ed esce con 0, anche con il broker spento. Il comando esatto lo stampa `AgentMesh.exe instructions --agent <id>`.
- **Test:** 3 di integrazione in più (sessione MCP completa, broker spento, hook).

### Fase 3: Task + worktree

- `task new/list/show/claim/done/block/retry/release/cancel`, `depends_on`, controllo di sovrapposizione dei `paths`, un task attivo per agente, lease e `release --force`
- worktree e branch al claim con `fork_point`, controllo di scope al done, pulizia sicura, trailer `AgentMesh-Agent`
- **Done:** due agenti lavorano in parallelo su task diversi in worktree separati.

#### Note di implementazione fase 3 (completata il 2026-12-09)

- **Stato dei task dagli eventi.** Ogni transizione scrive un evento `task` con la fotografia completa del task; il replay ricostruisce la mappa. Nessun file in più, e replay e uso normale non possono divergere.
- **Git fuori dal lock.** `claim`: sotto lock `open → claimed`, git crea il worktree senza lock, poi sotto lock `→ running` (o ritorno a `open` se git fallisce). `done` uguale: controlli git senza lock, poi la transizione solo se il task non è cambiato. `retry` è ammesso anche da `claimed`, per riprendere un claim interrotto da un crash.
- **Notifiche.** Un evento `task` con `to` entra nello stream di quell'agente; l'assegnazione la firma `system`, perché un agente non riceve i propri eventi.
- **Identità applicata dal codice.** `task done` rifiuta commit con autore o committer diversi da `user.email` del repository e commit con trailer `Co-authored-by`; avvisa se manca `AgentMesh-Agent`.
- **Stop.** Senza opzioni rifiuta con task running; `--force` li porta a `blocked` con lease intatta; `--drain` blocca claim e retry, avvisa gli assegnatari e attende sulla Condvar, annullandosi da solo a timeout o se il client sparisce.
- **Interfacce.** CLI `task ...`, `/task ...` in chat con la stessa sintassi, tool MCP `mesh_task` (tutte le azioni tranne `cancel`, riservata all'utente).
- **Fatto in fase 5:** terminazione del Job Object nei `release --force` e nei `retry` con worker gestiti.
- **Test:** 12 di integrazione sui task (lista F3), più gli unit test su path, id e durate.

### Fase 4: Review + merge

- review con reviewer ≠ assegnatario, `merge preview` cumulativo (merge-tree + commit-tree), task `resolve` sui conflitti, `merge apply` con conferma
- **Done:** due task approvati vengono uniti sul branch base, con il conflitto risolto tramite un task.

#### Note di implementazione fase 4 (completata il 2026-12-09)

- **Review:** `review <task> approve|changes <nota>` (CLI, `/review` in chat, tool MCP `mesh_review`). Nota obbligatoria; reviewer diverso dall'assegnatario: quello indicato nel task, altrimenti il primo che fa review. Anche l'utente può fare review. `changes` riporta il task a `running` e manda la nota all'assegnatario.
- **Preview cumulativo** come da piano (`merge-tree --write-tree` + `commit-tree`, solo oggetti git), in `src/merge.rs`. Il primo passo cancella sempre `refs/agentmesh/preview` e i suoi metadati (`state.json`). Se un task aspetta un resolve non ancora approvato, la simulazione si ferma lì senza crearne un altro.
- **Da dove nascono i conflitti.** Il controllo di sovrapposizione dei `paths` impedisce a due task attivi di toccare gli stessi file, quindi in pratica un conflitto nasce rispetto alla **base** (l'utente cambia un file mentre un agente lavora sullo stesso). Il caso è provato end-to-end: il preview crea `mesh/resolve-task-N` e il task resolve, l'agente esegue `git merge mesh/task-N` nel suo worktree, risolve, committa e passa in review; l'apply integra il resolve e porta a `merged` anche task-N. Il claim di un resolve è escluso dal controllo di sovrapposizione con il task che risolve.
- **Apply:** solo l'utente, con conferma (`[s/N]` da terminale, `--yes` da script e chat). Verifica branch base, working tree pulito, base e branch invariati, preview ancora quello registrato e task ancora approvati; poi `merge --ff-only`. Rimuove i worktree puliti, i branch restano. Mai push.
- **Rimandato:** `merge preview --test` (facoltativo nel piano) alla fase 6.
- **Test:** 5 di integrazione (lista F4) più l'ordinamento topologico.

### Fase 5: Worker headless

- avvio di un worker da config con template di prompt, timeout, log, output nel thread del task
- **Done:** `task claim task-9 --agent copilot-1` avvia Copilot headless e il risultato arriva in review.

#### Note di implementazione fase 5 (completata il 2026-12-09)

- **Config:** `.agentmesh/agentmesh.toml`, sezione `[agents.<id>]` con `worker` (argv), `timeout` (default 20m) e `auto_start`. Chiavi sconosciute rifiutate. Un agente senza sezione è un agente MCP. `allow_tools` non c'è: i flag di permesso del provider si scrivono direttamente nell'argv (una traduzione per provider è rimandata alle integrazioni per CLI). `agents` mostra la modalità e segnala in evidenza i flag "consenti tutto".
- **Avvio:** `CREATE_SUSPENDED | CREATE_NO_WINDOW`, Job Object con `KILL_ON_JOB_CLOSE`, poi ripresa dei thread (via Toolhelp, la std non espone l'handle del thread). Segnaposto `{worktree}`, `{task}`, `{agent}` per singolo argomento. Gli shim `.cmd` di npm si risolvono in `node <script>` o nel `.exe` reale; uno script non riconosciuto è rifiutato, mai passato a `cmd.exe`.
- **Quando parte:** a ogni passaggio a `running` di un task il cui assegnatario ha un worker: claim, retry, e review `changes` (la nota arriva nel prompt come messaggio non letto). Con `auto_start` il broker fa il claim da solo dei task open per gli agenti liberi, dopo `task new`, `release`, `done`, `cancel` e `merge`.
- **Esito:** stdout (ultimi 64 KiB) va nel thread del task, stderr in `.agentmesh/logs/task-N-<seq>.log`. Codice 0 → stessi controlli di `task done` → `waiting_review`; altrimenti, o se i controlli falliscono, `blocked` con il motivo. Se il task nel frattempo è stato bloccato, liberato o annullato, l'esito non lo tocca.
- **Terminazione:** `TerminateJobObject` al termine (nessun discendente sopravvive), al timeout e in `block`, `retry`, `release --force` e `cancel`; questi ultimi falliscono con `worker_alive` se il job non si svuota. `stop --force` chiude il broker e con lui i job.
- **Test:** prompt con metacaratteri e più di 60 KiB via stdin, auto_start fino alla review, timeout e cancel che terminano il processo, worker introvabile. Prova dal vivo con `claude -p` come worker.

### Fase 6: Rifinitura e rilascio

- output `--json` per tutti i comandi, rotazione dei log, `deny_paths`, messaggi d'errore curati
- build release, misure in CI (dimensione dell'exe, memoria idle), README con setup MCP per i 3 provider

#### Note di implementazione fase 6 (completata il 2026-12-09)

- **`--json` ovunque:** ogni comando stampa una riga JSON; anche gli errori, su stdout, come `{"ok":false,"error":<codice>,"message":…}`. Exit code: 0 ok, 1 errore del broker o generico, 2 uso errato, 3 broker offline. `start --json` non apre la chat.
- **`deny_paths`** (in `agentmesh.toml`, default `.env*`, `*.pem`, `*.key`): `task done` rifiuta un branch se **qualsiasi** commit tocca quei file, anche se poi li rimuove, perché il segreto resterebbe nella storia. Il prompt dei worker non contiene mai il contenuto dei file, e le regole gli vietano di leggerli. Pattern senza `/` sul nome del file, con `/` sul percorso; con una config illeggibile valgono i default.
- **Log:** `events.jsonl` è la fonte di verità e non si ruota. `broker.log` si ricrea a ogni avvio; i log dei worker in `.agentmesh/logs` si limitano ai 100 più recenti. Nessun token compare in log, eventi o output.
- **Misure (release, 2026-12-09):** exe di 807 KiB; broker a riposo con 5,9 MiB di working set, 0,9 MiB privati e 4 thread. Misurate in locale: una pipeline CI non c'è ancora.
- **README** con build, avvio, setup MCP per Claude Code, Copilot CLI e OpenCode, config dei worker, ciclo dei task, `--json` e sicurezza.
- **Non fatto:** `merge preview --test` (facoltativo) e la CI. Le integrazioni per CLI (plugin, skill, hook per Claude, Copilot, OpenCode, Gemini, Codex, Qwen) sono il passo successivo.

#### Integrazioni per CLI (2026-12-09)

- **`AgentWorkers/Plugin/`** con una cartella per CLI: `Claude/` (marketplace locale e plugin), `GitHub-Copilot/` (plugin Agent Plugins 1.0) e `OpenCode/` (skill e `opencode.json` di esempio). La skill `agentmesh` è la stessa per tutte.
- **Id dell'agente:** flag `--agent`, poi la variabile `AGENTMESH_AGENT`, altrimenti automatico. Il plugin avvia `mcp --provider <cli>` e il bridge, alla prima chiamata, chiede al broker `agent_auto`: il primo `<cli>-N` registrato e non connesso, altrimenti uno nuovo registrato al volo. L'id resta riservato 30 s, finché il bridge non apre la sessione; due bridge che partono insieme ricevono quindi id diversi, e una sessione che riparte riprende il primo id libero con i suoi task. `agent_auto` è un'operazione dell'utente: il bridge è un processo dell'utente, lanciato dalla sua CLI.
- **Hook senza id:** il bridge scrive `.agentmesh/run/bridge-<pid>.json` con l'id e la catena dei processi antenati. L'hook risale i propri antenati e prende l'id del primo antenato condiviso da un solo bridge: la CLI, non il terminale che ne ospita diverse. I file dei bridge terminati si scartano.
- **Riassunto (`.agentmesh/AgentMesh-summary.md`):** il broker lo riscrive dopo ogni evento task, chat, agent o summary, con le sole informazioni in memoria: stato dei task, agenti, e una piccola struttura `Recent` (ultimi 15 messaggi, ultimo aggiornamento per task, situazione corrente). `Recent` si riempie anche durante il replay, evento per evento, senza tenere il log in memoria. La situazione scritta da un agente (op `summary` con `text`, tool `mesh_summary`) è un evento `summary` del log, quindi sopravvive ai riavvii. Ogni `summary_every` eventi (default 40, letto all'avvio) senza una situazione nuova, il broker la chiede in chat a un agente connesso, non aiutante e preferibilmente senza task running, a rotazione; se non arriva, dopo altri `summary_every` eventi la chiede al successivo. Non avvia worker per questo. `agentmesh summary` legge dal broker, o dal file a broker spento.
- **`.gitignore` automatico:** se git non ignora `.agentmesh/tokens.json`, `start` aggiunge in fondo al `.gitignore` del progetto (o lo crea) il blocco `.agentmesh/*` e `!.agentmesh/agentmesh.toml`, una volta sola: c'è un solo `.gitignore`, quello dell'utente. Se i token restano visibili (già committati) `start` rifiuta e indica `git rm --cached`.
- **Setup per agente:** `AgentWorkers/Plugin/<CLI>/setup.cmd` accanto a ogni plugin chiama lo `setup.cmd` della radice con la sua CLI: la logica (compilazione, PATH, plugin) resta in un solo posto.
- **Installazione:** `setup.cmd` nella radice compila la release e lancia `agentmesh setup`. `setup` aggiunge `%LOCALAPPDATA%\AgentMesh\bin` al PATH dell'utente scrivendo in `HKCU\Environment` con le API del registro: conserva il tipo del valore (`REG_EXPAND_SZ`, così le voci con `%VARIABILI%` restano valide), non aggiunge doppioni e avvisa Esplora risorse con `WM_SETTINGCHANGE`. Niente `setx` (tronca a 1024 caratteri) né `[Environment]::SetEnvironmentVariable` (riscrive il valore come stringa semplice).
- **OpenCode e il servizio condiviso:** le sessioni OpenCode che passano dal servizio in background condividono un solo server MCP, ma ogni `tools/call` porta `_meta["ai.opencode/sessionID"]`. Il bridge tiene un'identità (id e connessione di sessione) per ogni chiave; senza chiave si usa quella vuota, e con un id fisso tutte le sessioni condividono quello. Con l'id automatico la registrazione avviene alla prima chiamata e non all'`initialize`, che non dice ancora per quale sessione: altrimenti resterebbe un id fantasma.
- **Aiutanti (`task spawn`):** un agente affida un task `open` o proprio, l'utente qualsiasi task attivo (con conferma se l'assegnatario è connesso). Il broker crea un id `<cli>-N` libero, lo segna in `spawned` e passa il task con un evento `handoff` (nota per il nuovo assegnatario, poi claim normale con tutti i controlli). Il worker dell'aiutante è `[providers.<cli>]` oppure un preset (claude `-p` con `--allowedTools`, copilot con `--allow-tool`, `opencode run --standalone`), avviato con `AGENTMESH_AGENT=<id>` perché il plugin della CLI entri in chat con quell'id. Un id ceduto a una sessione interattiva (`agent_auto`) esce da `spawned`; `agent_auto` non assegna id con un worker vivo.
- **Failover per limiti e crediti:** un worker che esce con errore o va in timeout, e nel cui output o log compaiono frasi di limite (`rate limit`, `usage limit`, `quota`, `too many requests`, `out of credits`...), blocca il task con quel motivo. Il broker lo passa alla prossima CLI di `failover` che non ha già esaurito i limiti su quel task (`exhausted`, in memoria) ed è installata; altrimenti lo lascia bloccato e lo scrive all'utente nel thread. Le sessioni interattive non si possono osservare: l'agente può affidare il proprio task prima di fermarsi, oppure l'utente usa `task spawn`.
- **Broker automatico:** se il broker è spento e il progetto ha già `.agentmesh/events.jsonl`, il bridge lo avvia con gli stessi controlli di `start`. In un progetto mai usato serve un `start` esplicito, così un plugin globale non crea `.agentmesh/` ovunque.
- **`agentmesh setup <claude|copilot|opencode|all>`:** i file dei plugin sono inclusi nell'eseguibile (`include_str!`). `setup` copia l'exe in `%LOCALAPPDATA%\AgentMesh\bin` (rinominando la copia vecchia se è in uso), scrive i plugin in `%LOCALAPPDATA%\AgentMesh\plugins` con il percorso assoluto dell'exe e li registra come marketplace locali. Claude e Copilot li caricano dalla cartella, senza copiarli. Per OpenCode scrive la skill e il server nella config globale; se la config ha commenti non la riscrive e mostra il blocco da aggiungere.
- **Repository della sessione:** i client avviano i server dei plugin nella cartella del plugin, quindi il bridge riceve il progetto esplicitamente: `--repo ${CLAUDE_PROJECT_DIR}` e `--repo ${COPILOT_SESSION_CWD}`.
- **Hook Stop** (Claude Code e Copilot, con il nome di evento di Claude): fuori da un repository o senza id esce con 0 senza output.
- **Solo locale:** la skill, le regole MCP e il prompt dei worker vietano push, pull, fetch, pull request e API di GitHub. Gli agenti lavorano sui file locali e committano da terminale con l'identità dell'utente; merge, pull e push restano all'utente.
- **Ruoli (tag):** ogni agente ha al massimo un ruolo (`reviewer`, `tester`…), creato dall'utente. Il ruolo è il file `.agentmesh/roles/<nome>.md`, senza altro registro, versionato con git (`!.agentmesh/roles/` nel blocco del `.gitignore`); le sezioni Regole e Memoria sono facoltative. Il broker tiene in memoria solo `Agent.role`, ricostruito dal replay degli eventi `agent` con `action: "role"`; i file si leggono a richiesta, fuori dal lock, senza cache. Op `role` con `list`, `show`, `set`, `note` per tutti e `add`, `rm` solo per l'utente; un agente cambia e annota solo il proprio ruolo. `note` aggiunge in append la riga `- <data> <chi>: <testo>` (max 2000 byte, su una riga). Il nome segue le regole dell'id agente e non può coincidere con `all`, `user`, `system`, un id o un alias registrato, perché `@nome` resti non ambiguo: le menzioni si risolvono per id, poi alias, poi ruolo (tutti gli agenti con quel ruolo tranne il mittente, entro `max_fanout`). Il ruolo compare in `agents`, `mesh_agents` e chat (`[reviewer]`) e nel riassunto. Il prompt del worker riceve solo nome e percorso del file, mai il contenuto. CLI `agentmesh role list | add | show | set | clear | note | rm`, tool MCP `mesh_role` (list, show, set su se stessi, note). `AGENTMESH_ROLE`: il bridge fa `role set` una volta per id appena l'ha risolto; un errore va su stderr e non blocca la sessione.
- **Prova dal vivo:** Claude Code, Copilot CLI e OpenCode, ciascuno con il proprio plugin, in parallelo sullo stesso repository. Hanno preso tre task diversi, li hanno completati nei propri worktree e li hanno consegnati in review, con commit a nome dell'utente e trailer `AgentMesh-Agent`.

## Test

Ogni fase porta i propri test. La logica pura in `model.rs` usa unit test, il resto test di integrazione con broker reale su una pipe temporanea.

- **F1:** `start` rifiuta se `tokens.json` non è ignorato da git; singleton con doppio `start` simultaneo; ordine dei messaggi uguale per tutti i client; crash con ultima riga troncata, poi replay corretto; reinvio con stesso `client_ref` non duplica, stesso `client_ref` da mittenti diversi crea due messaggi; `start` da sottocartella, junction o worktree di un agente si collega allo stesso broker; `max_hops`; `server_offline` senza autostart; client con un altro utente Windows rifiutato (test manuale); memoria idle con 3 client collegati.
- **F2:** un secondo bridge con lo stesso `agent_id` viene rifiutato e il cursore non cambia; dopo il kill del primo bridge, il secondo si collega subito; due chat `user` insieme funzionano; iscrizione a una stanza durante una sessione: l'evento `system` arriva nello stream e lo storico precedente è leggibile; una menzione da una stanza non iscritta arriva comunque; riconnessione a metà di una risposta `more: true` riparte senza buchi né duplicati; un agente vede via `mesh_inbox` anche i messaggi pubblici non indirizzati a lui, senza buchi quando c'è `more: true`; totale broker + 3 bridge ≤ 35 MiB misurato insieme, anche durante una `mesh_inbox` con backlog di 50 messaggi da 32 KiB (risposta ≤ 256 KiB, `more: true`); `mesh_inbox` marca `presented` solo quando viene chiamato e nessun messaggio diventa mai "letto" senza `reply_to`; `mesh_wait` annullato dal client termina subito; menzione ad agente non connesso resta `queued` e viene consegnata alla connessione; ACK perso, quindi ritrasmissione senza doppia presentazione; alias ambiguo rifiutato; `@all` limitato da `max_fanout`.
- **F3:** il controllo di scope di un task `resolve` partito da `P(i-1)` non segnala i file dei task già integrati, e un `<base>` avanzato dopo il claim non cambia il controllo di un task normale; `release --force` su un task `blocked` con bridge MCP dell'assegnatario ancora connesso chiede conferma e invia il messaggio di sistema, come da `running`; `task release` dell'agente da `blocked` rifiutato se il job ha processi attivi; `release --force` su un task `running` con worker gestito termina il job prima di liberare la lease, e rifiuta se restano processi; con bridge MCP connesso chiede conferma e invia il messaggio di sistema; un agente non può fare `release` da `running` senza prima `task block`; un commit fatto da un agente nel worktree ha autore e committer uguali alla `user.email` del repo e il trailer `AgentMesh-Agent`; `release` porta il task a `open` mantenendo branch e worktree; claim di un altro agente su `blocked` rifiutato, e dopo `release` riprende lo stesso worktree con i commit precedenti; `retry` non cambia mai assegnatario; worktree cancellato a mano ricreato dal branch del task; claim rifiutato se ci sono modifiche non committate sui `paths` del task, avviso se riguardano altri file; claim concorrente, un solo vincitore; claim con dipendenza aperta rifiutato; `paths` sovrapposti rifiutati; file fuori scope rilevati; worktree con modifiche non committate non eliminato.
- **F4:** un preview in conflitto cancella `refs/agentmesh/preview` di un preview precedente riuscito, e `merge apply` dopo di esso viene rifiutato; `mesh/resolve-task-N` punta all'ultimo commit pulito e sopravvive al riavvio del broker; senza `user.email` configurato il preview fallisce con errore chiaro; i merge commit hanno i trailer `AgentMesh-Task`/`Reviewed-by`; due task puliti singolarmente rispetto a `<base>` ma in conflitto tra loro vengono rilevati dal preview cumulativo; `merge apply` produce lo stesso tree di `refs/agentmesh/preview`; un branch di task modificato dopo il preview obbliga a rifarlo; repo senza `main` usa il branch base rilevato; `merge apply` rifiutato con working tree sporco o base avanzata dopo il preview; reviewer uguale all'assegnatario rifiutato; preview senza effetti sul repo; conflitto genera un task `resolve`; `merge apply` senza conferma rifiutato.
- **F5:** prompt con virgolette, `&`, `|`, `%VAR%` e newline arriva al worker identico e non esegue nulla; prompt > 32K funziona; `stop --drain` aspetta anche i task MCP finché non passano a `done`/`block`, e con timeout o Ctrl+C torna operativo senza terminare nulla; dopo `--force` un claim di un altro agente su un task `blocked` viene rifiutato finché non c'è `task release`; worker con exit ≠ 0, timeout, senza commit o in attesa di approvazione porta a `blocked`; `--force` preserva i worktree; un worker che genera processi figli (anche un nipote che si stacca) viene terminato per intero da timeout e `--force`, e dopo non resta alcun processo nel job; nessun worker parte con `auto_start = false`.

## Build

```powershell
cargo build --release
cargo test
.\target\release\agentmesh.exe start
```

Prerequisiti: Windows 10 o successivo, Rust stable, **git ≥ 2.38** (per `merge-tree --write-tree`; `start` controlla la versione e rifiuta di partire se è più vecchia), le CLI dei provider che si vogliono usare.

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
| Merge | preview cumulativo (merge-tree + commit-tree) in `refs/agentmesh/preview`, apply in fast-forward solo con conferma umana, mai push |
| UI | chat line-mode ANSI + comandi one-shot + `--json` |
| Default | niente autostart, niente interrupt, max 3 agenti, 1 task attivo per agente |
| Identità | commit, merge e ogni azione git/GitHub a nome dell'utente; l'agente solo nel trailer `AgentMesh-Agent` |

## Risultato atteso

L'utente esegue `AgentMesh.exe start`. Claude Code e OpenCode, e Copilot CLI se la fase 0 conferma il supporto MCP (altrimenti partecipa solo come worker headless), aperti come al solito, hanno i tool `mesh_*` e, quando hanno un turno, si scrivono in `#general` con menzioni `@agent-id`, mentre l'utente vede ogni messaggio e lo stato reale di consegna. Quando dalla discussione nasce lavoro, un agente crea i task, altri li prendono e lavorano in worktree separati, un peer diverso li revisiona e l'utente conferma il merge. Il broker resta un processo piccolo e silenzioso finché qualcuno non lo ferma.
