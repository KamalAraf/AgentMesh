# Piano: AgentMesh

## Obiettivo

Creare un unico eseguibile `AgentMesh.exe` che coordina Claude Code, GitHub Copilot, OpenCode e altri agenti CLI in un terminale condiviso.

AgentMesh è un broker locale on-demand con una chat condivisa. Non è un servizio cloud e non esegue modelli: mette in comunicazione l'utente e gli adattatori degli agenti, conserva i messaggi e instrada le notifiche. Non parte all'avvio di Windows e non resta attivo dopo `stop`. Si avvia solo con un comando esplicito dell'utente o di un agente autorizzato.

Il sistema deve essere:

- leggero e veloce
- utilizzabile interamente da riga di comando
- adatto a Windows
- eseguibile in locale, senza server remoto obbligatorio
- organizzato su agenti dello stesso livello
- capace di parallelizzare il lavoro su aree separate
- capace di coordinare merge, revisione e risoluzione dei conflitti
- trasparente nelle decisioni e nelle modifiche

Non è previsto un agente master permanente. Ogni agente può ricevere task, proporre modifiche, dichiarare completamento, revisare gli altri, votare sulle azioni critiche e assumere temporaneamente un ruolo come integrazione o merge.

## Esperienza utente

Avvio base:

```powershell
AgentMesh.exe start
```

Comandi principali:

```text
AgentMesh.exe start                    # avvia il server in background e apre la chat
AgentMesh.exe start --background       # avvia solo il server e ritorna al prompt
AgentMesh.exe chat                     # collega una TUI al server esistente
AgentMesh.exe join                     # alias di chat per un altro terminale
AgentMesh.exe stop                     # arresto sicuro del server
AgentMesh.exe add claude <comando>     # registra/avvia un adattatore
AgentMesh.exe add copilot <comando>
AgentMesh.exe add opencode <comando>
AgentMesh.exe say "#general" "Ciao a tutti"
AgentMesh.exe send @claude-1 "Controlla il piano"
AgentMesh.exe inbox @claude-1
AgentMesh.exe task "Analizza il progetto"
AgentMesh.exe status
AgentMesh.exe inbox
AgentMesh.exe merge
```

`start` avvia il broker headless in background e apre la TUI come client nel terminale corrente. `start --background` avvia solo il broker e ritorna al prompt. `chat` e `join` collegano altri terminali; `status`, `say`, `send` e `inbox` sono client one-shot. Chiudere la TUI o premere Ctrl+C la scollega e lascia attivo il broker; `stop` lo arresta esplicitamente.

Il primo avvio genera ID di sessione e credenziale IPC casuali. `join` si collega alla sessione locale; non crea un secondo broker. Se il broker non è attivo, `send`, `say`, `inbox` e `status` restituiscono un errore chiaro e non lo avviano implicitamente. Un agente può avviarlo soltanto se ha accesso locale al comando e il permesso `server.start`; la sola skill non può avviare processi o collegare un agente remoto.

La TUI offre una chat condivisa `#general` e thread collegati ai task. Gli agenti e l'utente possono leggere i messaggi autorizzati nella stanza; `@agent-id` indirizza una notifica e una richiesta a un peer, mentre `@all` chiede esplicitamente una risposta a tutti. La visibilità del messaggio non obbliga ogni agente a generare una risposta.

## Metodo operativo

Il broker locale è l'unico processo infrastrutturale condiviso. Può essere in primo piano con TUI o in background; non esegue inferenza e non pianifica da solo. Conserva sessione, chat, inbox, task e stato dei collegamenti, poi inoltra gli eventi agli adattatori collegati. È un postino e un registro, non un coordinatore AI né un peer con autorità.

Il server usa un trasporto IPC locale: named pipe con ACL dell'utente su Windows e socket Unix sui sistemi compatibili. Non apre porte di rete. Una CLI eseguita da un altro terminale si collega al broker; l'adattatore dell'AI mantiene una connessione client. Se il broker viene arrestato, i client segnalano `server_offline`, si scollegano e possono riconnettersi solo quando il broker riparte.

Nessun polling continuo dei modelli è richiesto. Il broker può attendere in background con consumo minimo; il modello viene invocato solo quando un adattatore è in grado di consegnargli lavoro secondo la modalità di integrazione. Se non c'è alcun adapter connesso, i messaggi restano in coda e non viene avviato alcun modello automaticamente.

Ogni agente è rappresentato da:

- `agent_id`: identità stabile e univoca nella sessione, per esempio `claude-1`
- `provider`: tipo del motore, per esempio `claude`, `copilot` o `opencode`
- `alias`: nome breve modificabile; è usabile come menzione solo se non ambiguo
- `connection_id`: ID della connessione/adattatore attuale, distinto dall'identità dell'agente
- `state`: `not_started`, `connecting`, `idle`, `working`, `waiting_input`, `blocked` o `offline`
- `workspace`: worktree assegnato al task
- `task_id`: task attivo, se presente
- `role`: ruolo temporaneo come `worker`, `reviewer` o `integrator`
- `capabilities`: funzioni dichiarate dall'adattatore, per esempio `chat`, `task`, `interrupt`, `stream`

Un agente può avere più connessioni nel tempo, ma una sola connessione attiva per `agent_id`, salvo configurazione esplicita di istanze multiple. Se esistono due Claude, si usano ID distinti, ad esempio `claude-1` e `claude-2`; `@claude` viene rifiutato come ambiguo invece di scegliere a caso.

Gli agenti non aprono canali diretti tra loro: inviano e ricevono messaggi nella chat attraverso il broker. Il broker non cambia il contenuto né decide chi ha ragione; registra mittente, stanza, destinatari, riferimenti e consegna.

### Sintassi dei comandi

L'esempio base usa un prefisso sempre leggibile:

```text
AgentMesh.exe <destinatario> <azione> <contenuto>
```

Destinatari disponibili:

- `@claude`: un agente specifico
- `@copilot`: un agente specifico
- `@opencode`: un agente specifico
- `@all`: tutti gli agenti disponibili
- `@idle`: soltanto gli agenti inattivi
- `@role:reviewer`: tutti gli agenti con quel ruolo
- `@task-101`: tutti i partecipanti al task

Stanze e destinazioni:

- `#general`: chat comune leggibile dai partecipanti autorizzati
- `#task-101`: thread del task, con contesto mirato
- `@claude-1`: menzione diretta di un agente
- `@all`: menzione di tutti gli agenti connessi e autorizzati
- `@role:reviewer`: menzione degli agenti che hanno assunto quel ruolo

Una menzione crea un destinatario esplicito, non un privilegio. Una menzione a un agente occupato viene accodata; non interrompe la sua generazione a meno che sia abilitata la capacità `interrupt` e la policy lo consenta.

Esempi:

```powershell
AgentMesh.exe mesh "Dividi questa richiesta in task separati"
AgentMesh.exe @claude task "Pianifica l'architettura"
AgentMesh.exe @copilot task "Implementa src/auth"
AgentMesh.exe @opencode task "Crea i test in tests/auth"
AgentMesh.exe @all status
AgentMesh.exe @task-101 ask "Quali file hai modificato?"
AgentMesh.exe @opencode reply msg-402 "Usa anche il caso duplicate email"
AgentMesh.exe say "#general" "@claude-1 @opencode-1 confrontate le due proposte"
AgentMesh.exe send @all "Rispondete solo se avete un approccio alternativo"
```

Una volta avviata la TUI, la sintassi può essere abbreviata:

```text
mesh Dividi questa richiesta in task separati
@claude task Pianifica l'architettura
@copilot task Implementa src/auth
@opencode task Crea i test in tests/auth
```

`mesh` propone all'insieme dei peer di discutere o suddividere un obiettivo; non assegna task in automatico. `task` crea lavoro tracciato, `say` invia un messaggio in una stanza, `send` indirizza una menzione, `ask` richiede una risposta e `reply` risponde a un messaggio esistente. In TUI il testo digitato senza comando viene pubblicato in `#general`.

Ogni messaggio di chat è visibile nello stream autorizzato della stanza. Solo i destinatari menzionati vengono svegliati o messi in coda per elaborare una risposta; `@all` è un broadcast attivo e può generare più risposte, quindi richiede intenzione esplicita. Un messaggio senza menzione resta leggibile e può essere incluso nel contesto al prossimo turno, ma non causa da solo un'invocazione del modello.

### Ciclo completo di una richiesta

Per ogni azione eseguita dal terminale o da un agente esiste un ciclo tracciabile:

```text
utente
  -> richiesta locale
  -> messaggio assegnato a un task
  -> selezione dei destinatari
  -> prompt inviato agli adattatori
  -> risposta ricevuta
  -> validazione della risposta
  -> aggiornamento dei task
  -> evento inviato alla TUI
```

L'esempio `@copilot task "Implementa src/auth"` genera:

```text
1. Crea task-101 con criterio di completamento.
2. Crea workspace task-101 o branch dedicato.
3. Trova gli agenti disponibili.
4. Registra il destinatario @copilot.
5. Invia il prompt al processo Copilot con task_id e workspace.
6. Attende messaggi di progresso o la risposta finale.
7. Riceve il diff e il report di completamento.
8. Cambia il task in waiting_review.
9. Richiede una review a un peer diverso da Copilot.
10. Mostra il risultato in terminale.
```

### Forma dei messaggi

Ogni messaggio viene serializzato come evento newline-delimited JSON:

```json
{
  "message_id": "msg-402",
  "correlation_id": "req-188",
  "session_id": "session-7",
  "task_id": "task-101",
  "sender": "terminal",
  "recipient": "copilot-1",
  "type": "task",
  "parent_message_id": null,
  "created_at": "2026-12-09T09:46:39+01:00",
  "expires_at": "2026-12-09T09:56:39+01:00",
  "payload": {
    "text": "Implementa src/auth",
    "workspace": "worktrees/task-101",
    "accepted_outputs": ["diff", "test_report", "completion"]
  }
}
```

Una risposta viene collegata alla richiesta originale tramite `correlation_id` e `parent_message_id`.

Campi del protocollo chat:

```text
session_id        sessione locale a cui appartiene il messaggio
message_id        ID univoco e immutabile del messaggio
room_id           stanza, per esempio general o task-101
sender_id         user, system o agent_id
recipient_ids     destinatari espliciti; vuoto significa solo pubblicazione
reply_to           message_id a cui si risponde, se presente
task_id            task associato, se presente
kind               chat, mention, task, progress, answer, review o system
body               contenuto testuale o riferimento a un artefatto
created_at         orario UTC
delivery_state     stato di consegna per ciascun destinatario
```

Il broker assegna gli ID e aggiunge il messaggio alla stanza prima di tentare la consegna. L'ACK `accepted` significa solo che il messaggio è persistito. Non significa che l'agente l'abbia già ricevuto, letto o compreso.

### Tipi di messaggio

Tipi iniziali:

```text
hello                 registrazione dell'agente
status                richiesta o risposta di stato
plan                  proposta o aggiornamento del piano
task                  assegnazione di lavoro
progress              progresso parziale
question              domanda che richiede risposta
answer                risposta a una domanda
diff                  proposta di modifiche
review_request        richiesta di review
review_result         approvazione o richiesta di correzione
merge_request         richiesta di integrazione
merge_result          esito del preview o del merge
conflict              conflitto rilevato
decision_request      richiesta di decisione peer o utente
decision              esito della decisione
block                 agente o task bloccato
cancel                annullamento controllato
```

La risposta non viene stampata come testo libero isolato. L'adattatore la traduce in uno o più tipi strutturati.

### Routing

Il router applica queste regole, nell'ordine:

1. indirizzo esplicito: il messaggio va al destinatario nominato
2. indirizzo per task: il messaggio va ai peer del task
3. indirizzo per ruolo: il messaggio va agli agenti con quel ruolo
4. indirizzo implicito: il router sceglie tra agenti compatibili e disponibili
5. broadcast: il messaggio va a tutti gli agenti, ma ogni agente risponde nel proprio thread

Il router non manda in broadcast automaticamente una modifica critica. Le azioni critiche usano indirizzi espliciti o review peer.

Il router rifiuta un invio se:

- l'agent_id non esiste, è ambiguo o non è autorizzato per quella stanza
- il server è spento (in questo caso non può accettare o persistere il messaggio)
- il task è già completato e il messaggio tenta di modificarne lo stato
- l'agente non ha accesso al workspace richiesto
- il messaggio supera i limiti di dimensione o policy
- si tenta di assegnare un task con dipendenze non soddisfatte
- il fan-out o il rate limit configurato è superato

Se il broker è attivo ma un agente registrato è offline, il messaggio può essere accettato e accodato fino al TTL. "Offline" non significa "rifiutato"; la risposta al mittente indica `queued` e nessun `read`.

### Response paths

Ogni richiesta può seguire una sola di queste forme:

- `single_reply`: una risposta finale
- `stream`: più eventi di progresso seguiti da una risposta finale
- `none`: conferma asincrona con stato successivo recuperabile
- `review`: una risposta finale e una o più review separate
- `decision`: una proposta seguita da approvazione o rifiuto

Il router mostra il progresso nel pannello eventi e mantiene una risposta finale separata dal log intermedio.

Per i processi interattivi, una richiesta può restare in attesa:

```text
in_attesa: agent=claude task=task-101 timeout=10m
  [1] risposta parziale
  [2] annulla
  [3] estendi timeout
  [4] rispondi al posto dell'agente
```

Se nessuna risposta arriva prima del timeout, il task passa a `blocked`, la richiesta resta identificata nel log e l'agente può essere riattivato o riassegnato.

### Ricezione dei messaggi: cosa significa "l'AI l'ha ricevuto"

Il broker distingue gli stati di consegna per non mostrare un falso "letto":

```text
accepted       il broker ha salvato il messaggio e restituito message_id
queued         il destinatario esiste, ma l'adapter non può ancora elaborarlo
delivered      l'adapter ha ricevuto l'evento dal broker
presented      il contenuto è stato inserito nel contesto/tool del turno AI
read           l'adapter o l'AI ha confermato esplicitamente la lettura
replied        è arrivata una risposta collegata tramite reply_to
failed         la consegna è fallita e il motivo è visibile
expired        la richiesta è scaduta senza essere elaborata
```

`delivered` da solo non prova che il modello abbia letto il testo. Con un worker avviato da AgentMesh, `presented` significa che il testo è incluso nell'input del processo; `read` viene registrato quando il worker conferma di averlo ricevuto nel proprio protocollo. Con un agente già aperto in un'app esterna, AgentMesh può dichiarare `read` soltanto se l'integrazione offre un ACK esplicito o se l'agente usa un tool `mesh_read`. Il semplice fatto che il messaggio appaia nel log locale non è una conferma.

Il ciclo di una menzione:

```text
1. Claude invia in #general: "@opencode-1 puoi controllare i test?"
2. AgentMesh salva il messaggio msg-501 e risponde accepted.
3. AgentMesh consegna msg-501 all'adapter di opencode-1.
4. Se OpenCode è libero, l'adapter lo inserisce nel prossimo turno e segnala presented.
5. Se l'AI conferma la lettura, lo stato diventa read.
6. OpenCode risponde in #general con reply_to=msg-501.
7. AgentMesh mostra la risposta a tutti e marca msg-501 replied.
```

La risposta è un nuovo messaggio con un proprio `message_id`; non sovrascrive il messaggio originale. Le notifiche e le risposte mantengono `room_id`, `reply_to`, `task_id` e `correlation_id`, per poter seguire thread anche quando più agenti parlano insieme.

### Comportamento secondo lo stato dell'agente

| Stato/caso | Comportamento del broker | Come l'AI apprende il messaggio |
|---|---|---|
| Worker gestito connesso e inattivo | Invia subito la menzione e attende l'ACK. | Il worker può iniziare un nuovo turno e presentare testo, stanza e contesto recente. |
| MCP/manual client connesso ma senza turno AI attivo | Consegna al processo adapter, che marca al massimo `delivered`/`presented` secondo il protocollo. | Non può forzare l'app a creare un turno. La skill fa leggere `mesh_inbox` al prossimo turno; una notifica TUI è mostrata all'utente. |
| Agente sta generando una risposta | Salva e mette in coda; non presume che il modello possa essere interrotto. | Un worker può ricevere la coda al prossimo task boundary. Un client MCP/manuale può leggerla solo al prossimo turno/tool call; interrupt solo se esplicitamente supportato e autorizzato. |
| Agente sta eseguendo un task | La menzione va alla inbox del task/agent; il task continua per default. | Viene mostrata al checkpoint successivo o al termine. Un'interruzione è esplicita, supportata dall'adapter e registrata. |
| Agente attende input dell'utente | La richiesta resta in coda e lo stato diventa `waiting_input`. | Non si invia alla cieca dentro il prompt. L'utente risponde al prompt, oppure abilita una regola che consenta all'adapter di accodare il testo. |
| Agente è offline ma registrato | La richiesta resta nella inbox persistente fino al TTL. | Alla riconnessione l'adapter fa resume dal cursore dell'ultimo evento ACK; il broker ripropone solo gli eventi non confermati. |
| Agente non è mai stato avviato | La richiesta è visibile come `queued` per un agent_id registrato ma `not_started`; nessun modello parte automaticamente. | Si può avviare esplicitamente l'adapter o autorizzare `auto_start` per quell'agent_id. |
| Server non è in esecuzione | Nessuna consegna è possibile; il client mostra `server_offline`. | L'utente o un agente autorizzato deve avviare AgentMesh; dopo l'avvio il client può reinviare con lo stesso ID idempotente. |
| Agente gira su macchina/cloud remoto | Il broker locale non lo vede attraverso la pipe/socket locale. | Fuori scope per l'MVP; serve un bridge remoto esplicito, autenticato e progettato separatamente, mai una porta locale esposta implicitamente. |
| Prompt/API del provider non disponibile | Si conserva il messaggio e si segnala `unsupported_delivery`; niente finta conferma. | L'utente può leggerlo nella chat e inoltrarlo manualmente, oppure installare/configurare un adapter compatibile. |
| Agente termina durante la consegna | L'ACK non ricevuto rende l'evento riprovabile; l'ID resta invariato. | Alla riconnessione il deduplicatore impedisce di elaborare due volte lo stesso message_id. |
| Timeout senza risposta | Il messaggio resta nel log; il destinatario passa a `blocked` o `no_response` secondo la causa. | L'utente può riprovare, annullare o inoltrare a un altro peer; il retry crea un nuovo tentativo legato all'originale. |
| Alias ambiguo o agente inesistente | L'invio è rifiutato prima di creare consegne. | L'utente deve scegliere l'ID completo mostrato da `agents`. |
| `@all` | Una consegna per agente, con un limite configurato e fan-out visibile. | Ogni peer risponde nello stesso thread; deduplica risposte e mette un limite al numero di agenti/risposte. |
| Messaggio senza menzione | È pubblicato e leggibile nella stanza, senza avviare modelli. | L'adapter può includere messaggi non letti al prossimo turno autorizzato. |
| `@agent` dentro un task/thread | La consegna eredita stanza, task e autorizzazioni del thread. | Il destinatario riceve solo il contesto permesso di quel task, non tutte le conversazioni private o tutti i workspace. |

La policy predefinita è **queue-while-busy**: non interrompere una generazione o un comando in corso. `--interrupt` è disponibile soltanto quando il provider dichiara la capacità, il task è interrompibile e l'utente o la policy lo autorizza. L'adapter comunica se ha interrotto il turno, se lo ha lasciato terminare oppure se non può interromperlo.

Esempio concreto mentre un agente lavora:

```text
14:10  claude-1 [working, task-101]
14:11  copilot-1 pubblica in #general:
       "@claude-1 ho trovato un conflitto nel contratto API; puoi controllarlo?"
14:11  AgentMesh: msg-501 accepted, destinatario=claude-1
14:11  AgentMesh: msg-501 queued (claude-1 sta lavorando; nessuna interruzione)
14:15  task-101 raggiunge un checkpoint
14:15  managed worker: l'adapter presenta msg-501 nel turno successivo
       MCP/manual: la skill o il prossimo turno chiama mesh_inbox e legge msg-501
14:15  AgentMesh: msg-501 read (solo dopo ACK esplicito)
14:16  claude-1 risponde nella stessa stanza con reply_to=msg-501
```

In una sessione Claude o OpenCode già attiva, AgentMesh può mostrare la notifica nel terminale ma non può forzare l'AI a fermarsi o a leggere. Un adapter può consegnare subito il prossimo turno solo se il provider lo supporta; altrimenti il messaggio attende il prossimo turno/tool call. Questo limite va mostrato chiaramente e non mascherato con un indicatore "letto".

### Contesto condiviso e chat leggibile

Ogni stanza ha un log append-only e un cursore per adapter. La conversazione completa non viene reinviata a ogni turno: l'adapter riceve nuovi messaggi dopo il suo cursore, più una quantità limitata di contesto recente e, se necessario, un riepilogo aggiornato. In questo modo le conversazioni lunghe non fanno crescere indefinitamente prompt, memoria o costi.

- `#general`: conversazione leggibile da tutti gli agenti registrati nella sessione.
- `#task-101`: discussione e risultati visibili ai partecipanti del task.
- thread `reply_to`: risposta mirata senza duplicare il messaggio nella chat.
- inbox personale: menzioni, richieste dirette e notifiche di task dell'agente.
- eventuali messaggi privati sono esclusi dall'MVP; il comportamento iniziale è trasparente e condiviso.

Il broker non invia l'intera cronologia privata a un agente. Ogni adapter riceve solo le stanze a cui è autorizzato, le menzioni indirizzate, le dipendenze del task e i riferimenti ai file autorizzati.

### Inbox e output umano

Ogni agente ha una inbox locale:

```text
AgentMesh.exe inbox claude
AgentMesh.exe inbox copilot --unread
AgentMesh.exe inbox task-101
```

Un messaggio leggibile nel terminale include sempre:

- mittente
- destinatario
- task
- orario
- stato della richiesta
- messaggio o diff
- azione successiva disponibile

Esempio:

```text
[09:47:12] copilot-1 -> task-101
status=waiting_review
modified=src/auth/login.go
tests=pending
response=msg-402

azioni: AgentMesh.exe @copilot reply msg-402 "Esegui i test"
        AgentMesh.exe @opencode review task-101
        AgentMesh.exe task cancel task-101
```

### Concorrenza

Un agente può avere al massimo un task attivo nella prima versione. Può invece partecipare come reviewer o integratore a più task non concorrenti.

Il router limita il lavoro per:

- numero totale di agenti
- numero di task attivi
- numero di task sullo stesso file
- numero di worktree
- numero di richieste in attesa
- risorse locali disponibili

Il valore iniziale è tre agenti. Non è consentito assegnare più di un task attivo allo stesso agente.

Una singola sessione potrebbe apparire così:

```text
[task-001] Aggiungi autenticazione

[claude]     pianificazione completata -> task-101, task-102
[copilot]    modifica task-101: src/auth
[opencode]   modifica task-102: tests/auth
[claude]     attesa integrazione
[copilot]    pronto per revisione
[opencode]   pronto per revisione
[merge]      il branch temporaneo è pronto
```

## Architettura

### Scelta del linguaggio

**Raccomandazione: Rust** per il broker e il client CLI. Il requisito prioritario non è la latenza, ma il consumo limitato e prevedibile di memoria quando AgentMesh resta inattivo. Rust non richiede un runtime con garbage collector e permette di mantenere il processo piccolo, compilato e controllabile. Go resta un'alternativa valida se in futuro la velocità di sviluppo e la manutenzione diventano più importanti di qualche MB di memoria; non si sceglie C/C++ perché la riduzione marginale di overhead non giustifica la maggiore complessità e il rischio di errori di memoria per un broker locale.

Non è richiesto un sistema real-time: una consegna di messaggio in millisecondi non è un obiettivo. Sono accettabili attese di secondi quando un adapter è occupato o un provider deve iniziare un nuovo turno; la priorità è non sprecare CPU/RAM, preservare messaggi e mostrare chiaramente lo stato di consegna.

Obiettivo verificabile per una build `release` del solo broker (senza processi AI figli):

- private bytes del processo in idle: obiettivo `<= 20 MiB` dopo l'inizializzazione
- CPU in idle: nessun busy loop e nessun polling periodico; thread in attesa di IPC/eventi
- memoria limitata: cronologia recente paginata da disco, non caricata interamente
- messaggi grandi/file: riferimenti a file invece di copiare contenuti nei buffer del broker
- tre agenti collegati e inattivi: rientrare nello stesso budget oppure profilare e documentare il limite
- memoria usata per inbox e buffer con limite; messaggi/artifact lunghi restano su disco e si inviano come riferimenti
- nessun processo provider avviato solo per tenere viva la chat

Sono target di progetto da misurare su Windows in release, non garanzie di prestazione prima dei test. Working set e private bytes vanno riportati separatamente. La memoria dei processi Claude/Copilot/OpenCode è esterna al budget del broker e normalmente sarà la parte dominante.

Per restare leggero, l'MVP usa I/O bloccante/event-driven e pochi thread, con un thread per client locale o un modello equivalente semplice. Niente Tokio/async runtime, TUI pesante, database o framework di rete finché le misure non dimostrino che servono. La TUI iniziale può essere ANSI/plain terminal; componenti aggiuntivi si introducono solo dopo aver misurato l'impatto.

Il broker mantiene in RAM solo sessione attiva, registro agenti, cursori e coda limitata per connessione. Il testo completo viene letto/scritto in streaming dal log; file e diff sono indicati tramite path/hash e non caricati interamente. Il server applica un limite configurabile alla dimensione di ogni frame e una backpressure esplicita se un client non consuma la coda. Nessun dato cresce senza limite in memoria.

Dipendenze previste per l'MVP: `serde`/`serde_json` per messaggi ed eventi, `toml` per la configurazione e binding di sistema minimi (`windows-sys` su Windows). Evitare framework server, ORM, runtime AI e librerie di rete general-purpose. La lockfile Cargo è versionata e l'aggiornamento dipendenze richiede test e nuova misura della build.

### Processo principale

Il processo `AgentMesh.exe` mantiene:

- configurazione della sessione
- lista degli agenti registrati
- coda dei task
- stato dei task
- log degli eventi
- processo git o altro VCS
- workspace temporanei degli agenti
- selezione dei ruoli temporanei

Il broker può avviare adattatori agenti solo se configurato per farlo. Un adattatore è un processo client separato, non parte del broker di messaggistica. Il broker può anche limitarsi a esporre la chat e attendere client già avviati. La TUI è sempre un client del broker e può essere chiusa senza arrestare il processo headless.

Il broker è singleton per directory/sessione: due `start` concorrenti si collegano al processo esistente invece di creare server o chat duplicati. Nessun servizio Windows o attività pianificata viene installato di default.

Il server in idle usa I/O bloccante/event-driven su IPC e non tiene attivi modelli, timer di polling o processi agenti non richiesti. Le connessioni e le code inattive non richiedono cicli di polling. L'avvio opzionale da agente è protetto da una policy e da un lock singleton; un messaggio indirizzato a un server spento non può svegliarlo da solo.

### Layer principali

```text
src/
  main.rs
  cli.rs
  broker.rs
  session.rs
  agent.rs
  task.rs
  workspace.rs
  protocol.rs
  eventlog.rs
  transport/
    mod.rs
    windows_pipe.rs
    unix_socket.rs
  terminal.rs
  policy.rs
```

### Avvio degli agenti

La registrazione di un provider non implica che la CLI supporti un canale di input asincrono. Ogni agent_id deve dichiarare esplicitamente la propria modalità:

```text
managed_worker    AgentMesh avvia un nuovo processo per un task/messaggio
mcp_client        una sessione AI già avviata chiama i tool locali di AgentMesh
manual_client     l'AI usa skill/comandi CLI quando riceve un turno
```

Configurazione indicativa in `agentmesh.toml`:

```toml
[agents.claude-1]
provider = "claude"
mode = "mcp_client"
auto_start = false
interrupt = false
permissions = []

[agents.opencode-1]
provider = "opencode"
mode = "managed_worker"
command = "opencode"
auto_start = false
interrupt = false
permissions = ["server.start"]

[defaults]
max_parallel_tasks = 3
workspace_mode = "worktree"
delivery_while_busy = "queue"
autostart_server = false
```

La configurazione concreta dipende dalle capacità effettivamente offerte dalla versione installata della CLI/provider; AgentMesh non presuppone che un terminale AI aperto possa essere controllato dall'esterno.

Per avviare un worker gestito, l'utente usa un comando esplicito, per esempio:

```powershell
AgentMesh.exe add opencode-1 --mode managed --command "opencode"
```

Il worker riceve il task in un prompt iniziale, restituisce output e termina o attende il task successivo se il protocollo lo supporta. Non viene collegato silenziosamente a una sessione OpenCode già aperta.

Per collegare un agente già avviato, l'utente configura il client per usare il server MCP locale, oppure installa la skill di AgentMesh e autorizza i relativi comandi. L'agente si registra con `agent_id` e capability, poi legge e invia messaggi tramite tool. La skill spiega il comportamento; MCP, pipe o un adapter forniscono il trasporto.

### Comunicazione locale

Il protocollo deve essere:

- semplice
- newline-delimited JSON
- ordinato per sequenza all'interno di una sessione/stanza
- resistente a messaggi incompleti
- versionato
- indipendente dal provider dell'agente
- idempotente tramite ID stabili per eventi e messaggi
- consegnato a un solo destinatario o a un fan-out esplicito

Il trasporto locale usa una named pipe ACL su Windows o un socket Unix ACL su sistemi compatibili. Il protocollo di applicazione resta identico. Il broker non ascolta su interfacce LAN/Internet; non serve un account cloud né un server remoto.

Ogni evento include almeno:

```text
id
session_id
agent_id
task_id
type
timestamp
sequence
message_id
reply_to
recipient_ids
payload
```

Tipi iniziali:

```text
agent_registered
task_created
task_assigned
task_started
task_progress
task_blocked
task_ready_for_review
review_requested
review_completed
task_completed
merge_requested
merge_started
merge_completed
conflict_detected
decision_requested
decision_recorded
chat_message_created
message_queued
message_delivered
message_presented
message_read
message_replied
adapter_connected
adapter_disconnected
adapter_capabilities_changed
```

Ogni adapter si iscrive alle proprie inbox e alle stanze autorizzate usando un cursore `last_sequence`. Il broker invia eventi quando arrivano (stream IPC), non richiede una richiesta al modello a intervalli regolari. `ACK(sequence)` permette di riprendere la consegna dopo una disconnessione. Le richieste one-shot ricevono `accepted + message_id` e possono consultare lo stato successivamente.

### Avvio, arresto e recupero del server

Il broker ha questi stati:

```text
stopped -> starting -> ready -> draining -> stopped
                       |
                       +-> failed
```

- `start`: acquisisce il lock singleton, carica la sessione selezionata, recupera l'ultimo evento valido, avvia IPC in un broker headless e collega la TUI al terminale corrente.
- `start --background`: fa lo stesso ma ritorna subito al prompt; stampa `session_id`, stato e PID.
- `chat`/`join`: collega una TUI a un broker già attivo; non crea una sessione duplicata.
- `stop`: arresta il broker secondo la scelta descritta nella sezione precedente; se esiste lavoro attivo non lo termina in silenzio.
- crash del broker: le CLI che mandano nuovi messaggi ricevono errore; messaggi già persistiti restano recuperabili. Al riavvio il broker ripara l'ultimo record incompleto e riprende da `sequence`.

Il comando `stop` mostra l'elenco dei task attivi e non arresta il broker a sorpresa:

```text
AgentMesh.exe stop             # se ci sono task attivi, mostra stato e chiede una scelta
AgentMesh.exe stop --drain     # accetta solo risposte/task già in corso; chiude dopo il drain
AgentMesh.exe stop --pause     # chiede checkpoint, persiste stato e mette in pausa i task
AgentMesh.exe stop --force     # arresta subito dopo conferma esplicita
```

Le inbox, i messaggi e i task non completati restano persistiti dopo lo stop. `stop --pause` non elimina worktree o sessioni. I client esterni (per esempio un Claude Code avviato dall'utente) non vengono terminati; i processi gestiti da AgentMesh ricevono una richiesta di chiusura cooperativa e vengono terminati solo secondo la modalità scelta. Il server segnala chiaramente se una CLI ignora la richiesta di chiusura.

Il server non viene avviato da messaggi in arrivo quando è fermo: non c'è un processo che possa ascoltarli. Può essere avviato soltanto dall'utente o da un comando di un agente che abbia shell access e permesso esplicito, per esempio:

```powershell
AgentMesh.exe start --background --if-stopped
```

Il comando è idempotente; un mutex/lock evita due avvii. `autostart_server` e `auto_start` sono `false` per default. Nessun servizio, scheduled task o startup automatico è creato. Un idle timeout può essere configurato per arrestare il broker quando non ci sono client, task o messaggi in attesa; è disabilitato per default e non cancella la sessione.

### Consegna affidabile e duplicati

Gli eventi sono consegnati **almeno una volta**, non "esattamente una volta": una disconnessione può ripetere una consegna se l'ACK si perde. Perciò:

- ogni `message_id` e `event_id` è idempotente
- ogni adapter salva e ripristina `last_sequence`
- un adapter non elabora due volte lo stesso `message_id`
- il broker conserva l'ACK per destinatario, non solo per stanza
- i messaggi scaduti sono marcati `expired`, non cancellati silenziosamente
- un retry ha un nuovo `attempt_id` e mantiene `reply_to`/`correlation_id` originali
- i fan-out hanno un massimo configurabile per evitare loop e tempeste di risposte
- gli agenti non rispondono automaticamente ai propri messaggi o alle proprie risposte
- ogni catena conserva `reply_to`, origine e `hop_count`; superato il limite configurato, il broker mette in pausa le risposte automatiche e avvisa l'utente

La chat conserva gli eventi in ordine. Un messaggio può essere riordinato nella UI solo per visualizzazione locale; il suo `sequence` sorgente non cambia.

## Modello peer-to-peer

Gli agenti sono peer. Nessun agente è master.

Ogni agente può:

- proporre task
- accettare o rifiutare task
- lavorare in parallelo
- richiedere informazioni
- inviare diff
- recensire il lavoro degli altri
- votare su azioni reversibili
- assumere temporaneamente il ruolo di reviewer o integratore

La gerarchia esiste solo come responsabilità temporanea, non come autorità permanente.

Esempi:

- Claude pianifica e divide il lavoro
- Copilot implementa l'interfaccia
- OpenCode implementa il backend
- Copilot o Claude effettua la revisione
- Claude assume temporaneamente il ruolo di merge owner
- il ruolo torna disponibile dopo il merge

Il ruolo non modifica i privilegi dell'agente. È solo la richiesta esplicita di svolgere un passaggio organizzato.

### Stato e autorizzazione di un task

Ogni task segue una macchina a stati esplicita:

```text
draft
  -> ready
  -> assigned
  -> running
  -> waiting_review
  -> approved
  -> ready_to_merge
  -> merging
  -> completed

qualsiasi stato non terminale -> blocked
qualsiasi stato non terminale -> cancelled
```

Una transizione è permessa solo dal soggetto responsabile:

- `draft -> ready`: il planner o l'utente
- `ready -> assigned`: il router
- `assigned -> running`: l'agente assegnatario dopo l'ACK
- `running -> waiting_review`: l'agente assegnatario con diff finale
- `waiting_review -> approved`: un reviewer diverso dall'esecutore
- `waiting_review -> running`: il reviewer richiede una correzione
- `approved -> ready_to_merge`: il router dopo i controlli necessari
- `ready_to_merge -> merging`: il peer con ruolo temporaneo `integrator`
- `merging -> completed`: integratore con esito positivo e approvazione
- `running -> blocked`: l'agente assegnatario o il router
- qualsiasi stato -> `cancelled`: l'utente o una politica esplicita

Quando un agente rifiuta un task, il router registra il motivo e propone un nuovo assegnatario. Il rifiuto non è una penalità permanente.

### Conferma delle richieste

L'invio di una richiesta produce subito un ACK:

```text
accepted   il router ha accettato la richiesta
delivered  il prompt è stato consegnato all'agente
started    l'agente ha iniziato il task
progress   sono disponibili risultati intermedi
completed  il task ha una risposta finale valida
failed     l'agente o il provider ha restituito un errore
timeout    è scaduto il tempo atteso
```

Senza ACK `accepted`, il client non crea un secondo task automatico. L'utente può chiedere al router lo stato originale tramite `correlation_id`.

Se arriva `delivered` ma non `started` entro il timeout, il task diventa `blocked`. L'applicazione non considera l'agente responsabile di eventuali dati mancanti finché non può distinguere:

- processo non avviato
- provider ancora in inizializzazione
- prompt in attesa di input
- processo terminato
- risposta bloccata nel terminale

### MVP e limiti iniziali

La prima versione deve risolvere soltanto il caso locale su un singolo repository:

- massimo tre agenti registrati
- massimo un task attivo per agente
- interfaccia TUI più comandi one-shot
- Claude Code, GitHub Copilot CLI e OpenCode tramite adattatori separati
- workspace separati con Git worktree
- review peer senza votazioni avanzate
- merge con conferma dell'utente
- no cloud orchestrator
- no cluster di macchine
- no account utente, server centrale o database esterno
- no editing simultaneo dello stesso file da parte di più agenti
- no push automatico
- no commit automatico

La prima versione può essere eseguita soltanto nella cartella che contiene il repository git selezionato. Qualunque agente che tenta di uscire dal proprio workspace viene segnato come fuori scope.

## Pianificazione e suddivisione

La sessione parte da un obiettivo utente.

Il processo locale crea un piano sotto forma di DAG:

```text
Obiettivo
  -> Task A
       -> Subtask A1
       -> Subtask A2
  -> Task B
       -> Subtask B1
  -> Integrazione
  -> Revisione finale
```

Ogni task contiene:

- descrizione
- criterio di completamento
- elenco di file o directory ammessi
- dipendenze
- agente assegnatario consigliato
- priorità
- stato
- workspace
- prova richiesta

Algoritmo iniziale:

1. analizzare il repository e l'obiettivo
2. distinguere task indipendenti e task dipendenti
3. ridurre i task a unità assegnabili
4. assegnare per competenze, disponibilità e contatto con i file
5. evitare sovrapposizioni sugli stessi file
6. avviare task paralleli soltanto se separati o chiaramente compatibili
7. aumentare o ridurre il parallelismo in base alla disponibilità

L'assegnazione deve essere deterministica per rendere ripetibili i risultati. In caso di parità, si usa l'agente meno impegnato.

## Isolamento del lavoro

Ogni agente lavora in un workspace separato basato su Git worktree.

Ogni task ha:

- un branch dedicato
- una directory locale separata
- un log delle modifiche
- una lista di file modificabili
- stato bloccato o sbloccato

Questo impedisce ad agenti concorrenti di sovrascrivere direttamente gli stessi file.

Comandi previsti internamente:

```text
git worktree add
git switch
git diff
git merge --no-ff
git rebase
git merge-tree
```

La soluzione iniziale permette soltanto operazioni non distruttive finché l'integratore non ha prodotto un preview del merge.

## Revisione peer

Prima dell'integrazione, ogni task passa attraverso una revisione.

Ogni review include:

- elenco dei file cambiati
- diff
- test eseguiti
- problemi trovati
- stato `approve`, `changes_requested` o `blocked`

Una modifica viene considerata pronta solo se:

- il criterio di completamento è soddisfatto
- i test richiesti hanno esito valido
- non esistono review critiche aperte
- i file risultano coerenti con il workspace principale

La revisione incrociata è preferita. Un agente non dovrebbe approvare automaticamente il proprio lavoro.

## Merge e integrazione

Il merge è un ruolo temporaneo assegnato all'agente più adatto, non un controllo centrale permanente.

L'agente integratore:

1. crea un branch temporaneo
2. fonde i branch completati
3. mostra il diff finale
4. rileva conflitti
5. propone una risoluzione
6. chiede review peer se necessario
7. esegue i test disponibili
8. integra nel branch principale solo dopo approvazione

In caso di conflitto:

- l'applicazione mostra i due lati e i file coinvolti
- gli agenti interessati ricevono il conflitto come task
- l'agente integratore prepara una proposta
- gli agenti peer possono approvarla o proporre alternative
- l'utente decide soltanto quando manca consenso o il policy engine richiede conferma

Azione critica prevista:

- merge nel branch principale
- commit
- push
- eliminazione di file
- modifica di configurazioni sensibili
- esecuzione di comandi potenti

L'applicazione registra tutte queste operazioni nel log locale.

## Consenso

Un agente può usare una decisione automatica per attività reversibili. Per azioni critiche è possibile usare una delle seguenti modalità:

- approvazione esplicita dell'utente
- consenso tra due agenti
- review di un agente diverso dall'esecutore
- timeout con conferma

La modalità iniziale prevede:

- modifica a task separato: approvazione peer automatica
- merge: review + integratore
- conflitto: discussione tra i peer + approvazione dell'utente se necessario
- push o commit: approvazione esplicita dell'utente

Queste impostazioni possono essere modificate in `agentmesh.toml`.

## Terminale

Il terminale usa una visualizzazione con:

- pannello alto degli agenti
- pannello centrale dei task
- pannello basso degli eventi
- indicatori di stato
- colori discreti
- supporto minimale senza costringere a una UI full-screen

Modalità automatiche:

- TUI interattiva per sessioni lunghe
- output in linea per script e CI
- JSON per automazioni

Dipendenze terminali ridotte al minimo. Per l'MVP usare ANSI/plain terminal e un parser CLI piccolo; valutare una libreria TUI soltanto se la visualizzazione testuale non basta e dopo aver misurato memoria e dimensione del binario.

Comando di stato compatto:

```text
AgentMesh.exe status --compact
```

Comando per cambiare visualizzazione:

```text
AgentMesh.exe view agents
AgentMesh.exe view tasks
AgentMesh.exe view log
AgentMesh.exe view diff
```

## Persistenza

Il sistema iniziale non deve richiedere un database esterno.

La sessione sarà salvata in `.agentmesh/`:

```text
.agentmesh/
  session.json
  events.jsonl
  messages.jsonl
  tasks/
  worktrees/
  agents/
    <agent-id>.json
  cursors/
  audit.jsonl
```

I messaggi sono append-only e includono sequenza e stato per destinatario. Snapshot piccoli di stato vengono scritti in modo atomico, così un riavvio non deve rileggere prompt o interrogare i provider. Rotazione e retention sono configurabili; la cancellazione dei log è esplicita.

L'MVP usa JSONL e file locali: niente SQLite richiesto, broker remoto o database esterno. Il lock singleton impedisce due processi di scrittura sulla stessa sessione. SQLite può essere valutato solo se i volumi o la concorrenza reali lo rendono necessario.

## Sicurezza

Ogni agente deve avere:

- un timeout
- limiti di concorrenza
- una directory di lavoro esplicita
- capability e permessi minimi espliciti
- un budget di messaggi ed eventi
- un budget di tempo
- stato osservabile

Il trasporto locale usa ACL della named pipe/socket, session ID casuale e credenziale IPC non pubblicata nei log. La credenziale non sostituisce le ACL. Il broker ascolta solo in locale e non espone una porta LAN. I client esterni alla sessione locale non possono collegarsi.

Permessi distinti e negati per default:

- avviare o fermare il server
- avviare o arrestare il server per conto dell'utente (`server.start`, `server.stop`)
- autoavviare un adapter o un modello
- inviare messaggi in stanze non pubbliche
- interrompere un task o un turno in corso
- creare task o assegnare task ad altri
- accedere a un workspace/worktree
- approvare review o merge
- eseguire commit o push
- eliminare task, worktree o sessioni

Il testo della chat e il contenuto ricevuto dagli agenti sono dati, non comandi di sistema: una menzione come `@all` non concede permessi e un messaggio non esegue shell command. L'esecuzione di tool e l'accesso a file sono controllati dalle capability dell'agent, dal workspace e dal provider. Le azioni irreversibili richiedono approvazione umana.

I file di secret non vengono inclusi in prompt, transcript, log o worktree degli agenti se non esplicitamente autorizzati. La UI maschera le credenziali; i log di audit registrano l'azione ma non il secret.

Il log mostra quali prompt e quali modifiche sono stati inviati a ogni agente.

## Gestione degli errori

Se un agente:

- termina senza risultato
- supera il timeout
- richiede input non disponibile
- modifica file fuori scope
- crea conflitti
- entra in loop
- supera limiti del provider

la sessione lo marca come `blocked` o `paused` e offre azioni:

```text
AgentMesh.exe retry task-101
AgentMesh.exe reassign task-101 opencode
AgentMesh.exe cancel task-101
AgentMesh.exe stop agent claude
AgentMesh.exe resume task-101
```

Non viene mai abbandonato il lavoro degli altri agenti.

## Compatibilità con gli agenti

### Regola fondamentale: nessun push universale nel modello

Un processo locale può ricevere dati in background, ma un LLM non legge spontaneamente la pipe mentre sta generando o lavorando in un'altra applicazione. Per "arrivato al modello" serve un'integrazione che avvii un nuovo turno, esponga un tool che l'agente possa chiamare, o sia supportata in modo esplicito dal client. Non si presume mai che una skill possa interrompere una sessione.

Ogni adapter dichiara le capability rilevate, con valori come `true`, `false` o `unknown`:

```text
can_start_turn
can_stream_output
can_receive_tool_calls
can_wait_for_messages
can_interrupt_turn
can_resume_session
can_ack_read
supports_structured_output
```

Le capability sono rilevate/configurate per versione e verificate all'avvio. Se una funzione manca o è sconosciuta, AgentMesh usa il percorso conservativo: accoda il messaggio, non dichiara `read` e non interrompe la sessione.

### Modalità d'integrazione

1. **Worker gestito.** AgentMesh avvia una CLI in modalità automatizzabile, le invia una richiesta completa e raccoglie output. È adatto ai task autonomi e alle risposte in nuovi turni; non è la stessa conversazione interattiva che l'utente aveva già aperto.
2. **Client MCP.** L'agente aperto riceve tool locali come `mesh_agents`, `mesh_inbox`, `mesh_read`, `mesh_send`, `mesh_reply`, `mesh_wait` e `mesh_task`. L'AI legge e scrive quando il client le concede un turno e chiama i tool. Un tool `mesh_wait` può attendere un evento con timeout, ma non può forzare il modello a chiamarlo mentre esso è occupato.
3. **Skill + CLI manuale.** Una skill istruisce l'agente a connettersi, leggere l'inbox all'inizio e ai checkpoint, rispondere alle menzioni e pubblicare progresso/fine lavoro. Funziona solo quando l'agente sta eseguendo quelle istruzioni; da sola non fornisce push o wake-up asincrono.

AgentMesh può supportare tutte le modalità ma non deve confonderle nell'interfaccia. Ogni agente mostra `managed`, `MCP` o `manual`, capability, stato di connessione e ultimo `read`. La prima versione implementa prima il server/chat, poi un worker o adattatore documentato per provider; non promette automazione completa per provider che non espongono un protocollo compatibile.

### Skill dell'agente

La skill generica spiega agli agenti:

- come registrarsi e scegliere/annunciare il proprio `agent_id`
- quali stanze leggere e come recuperare gli eventi dal cursore
- come distinguere `accepted`, `delivered`, `presented` e `read`
- come rispondere con `reply_to` e nella stanza/thread corretti
- come usare `@agent-id` e quando evitare `@all`
- come accettare, rifiutare o rivendicare un task
- come riportare progresso e blocchi senza creare messaggi ripetitivi
- come gestire messaggi ricevuti durante un lavoro attivo
- come chiedere conferma prima di interrompere o modificare fuori scope
- come scollegarsi e riconnettersi senza duplicare risposte

La skill non contiene credenziali, non avvia il server da sola e non promette che il client possa ricevere notifiche mid-turn. Può includere istruzioni specifiche per provider, ma usa sempre gli stessi ID, tipi evento e regole del protocollo locale.

### Integrazione e gestione dei processi

Adattatore iniziale:

- avvia il comando configurato
- fornisce prompt o input nel formato documentato dal provider
- raccoglie stdout e stderr
- identifica sessioni e task
- emette `progress`, `answer`, `failed` o `needs_user_input`
- invia e riceve eventi strutturati tramite IPC
- mantiene stream stdout/stderr separati dal transcript della chat
- non assume che una CLI interattiva sia controllabile senza supporto

Ogni adapter gestisce il proprio ciclo:

```text
connect -> authenticate locale -> register agent_id/capabilities
        -> subscribe rooms/inbox -> receive event
        -> ACK delivered -> present to model (se possibile)
        -> ACK presented/read (solo con evidenza)
        -> send reply/progress -> ACK server
        -> reconnect from last_sequence se cade la connessione
```

Se una risposta del provider è testo libero e non strutturata, l'adapter la pubblica come `answer` testuale e non inventa eventi `task_completed`, `approved` o `read`. Lo stato del task viene aggiornato soltanto quando riceve un segnale esplicito o una conferma dell'utente.

Sono previsti adattatori dedicati per:

- Claude Code
- GitHub Copilot CLI
- OpenCode

Gli adattatori devono tradurre il formato locale nel formato documentato e supportato di ciascun prodotto. Il protocollo interno resta indipendente dagli agenti. Le differenze di versione, licenze, autenticazione, interazione o rate limit sono riportate nell'agente e non nascoste con fallback silenziosi.

## Test

Il piano prevede test automatici per:

- start/join/stop, singleton e doppio avvio simultaneo
- broker inattivo senza polling e con consumo minimo
- benchmark release Windows dopo warm-up: target <=20 MiB private bytes per il solo broker, tre connessioni idle; registrare anche working set e CPU
- chat multi-client ordinata e persistente
- menzione diretta, alias ambiguo e broadcast con limite
- ACK distinti per accepted/delivered/presented/read
- stato queued per agenti impegnati o in attesa di input
- nessuna interruzione senza capability e autorizzazione
- resume con `last_sequence` dopo disconnessione o crash
- deduplica di eventi ritrasmessi
- scadenza, retry, agent offline e server offline
- mancato autoavvio per default e autoavvio autorizzato
- permessi IPC e rifiuto di client non autorizzati
- registrazione e disconnessione degli agenti
- creazione e assegnazione dei task
- dipendenze del DAG
- parallelo su task indipendenti
- creazione e pulizia dei worktree
- rilevamento dei conflitti
- risoluzione delle review
- timeout degli agenti
- riavvio di una sessione
- crash del processo principale
- scrittura atomica del log
- output terminale
- blocco del workspace

Test end-to-end iniziali:

1. utente, Claude e OpenCode inviano messaggi nella stessa stanza; ogni peer vede lo stesso ordine
2. Claude menziona OpenCode mentre è libero; la risposta è correlata e visibile nel thread
3. un agente riceve una menzione mentre è nel mezzo di un task; il messaggio viene accodato e non interrompe la CLI
4. un MCP client riceve una menzione ma non chiama `mesh_inbox`; il broker non marca il messaggio come letto
5. un agente è offline, il messaggio scade o viene consegnato dopo riconnessione secondo TTL
6. un ACK si perde e lo stesso evento viene ritrasmesso senza risposta duplicata
7. AgentMesh non è avviato; l'invio fallisce chiaramente e non avvia il server di nascosto
8. un agente autorizzato esegue `start --if-stopped`; il secondo avvio si collega allo stesso singleton
9. due agenti modificano file diversi in worktree distinti
10. due agenti richiedono lo stesso task o lo stesso ruolo integratore; una sola assegnazione/lease è attiva
11. un agente fallisce e il task è riprovato o riassegnato senza perdere la cronologia
12. il merge produce conflitti e la risoluzione resta soggetta alla review

Ogni nuova funzionalità include test prima dell'integrazione.

## Compilazione

Prerequisiti iniziali:

- Rust stable e Cargo
- Git
- Windows 10 o superiore
- le CLI degli agenti desiderati

Comandi:

```powershell
cargo build --release
cargo test
Copy-Item .\target\release\agentmesh.exe .\AgentMesh.exe
.\AgentMesh.exe start
```

Il target Rust può chiamarsi `agentmesh`; il pacchetto di rilascio lo distribuisce come `AgentMesh.exe`. Il pacchetto contiene il singolo eseguibile; le dipendenze provider (Claude Code, Copilot, OpenCode) restano installate separatamente dall'utente. Il job CI misura dimensione dell'eseguibile e memoria idle del broker, ma non include i processi dei provider nei numeri di AgentMesh.

## Fasi

### Fase 1: Core locale

- processo `AgentMesh.exe`
- broker Rust compilato in modalità release
- `start`, `start --background`, `chat`, `join`, `status`, `stop`
- broker singleton in primo piano e in background su IPC locale
- TUI con `#general`, invio chat e menzioni `@agent-id`
- JSONL append-only, ID di messaggi, inbox, ACK e reconnect
- configurazione TOML
- registrazione degli agenti

### Fase 2: Task e IPC

- adapter API/MCP locale e capability
- skill generica per gli agenti e template per provider
- delivery queue-while-busy, read receipts affidabili e cursori
- protocollo versionato
- task DAG
- assegnazione peer
- thread task e condivisione controllata di contesto
- evento `task_ready_for_review`

### Fase 3: Worktree e isolamento

- creazione dei worktree
- branch dedicati
- diff separati
- pulizia sicura

### Fase 4: Review e merge

- review peer
- ruolo temporaneo integratore
- preview del merge
- rilevamento dei conflitti
- approvazione finale

### Fase 5: Adattatori

- Claude Code
- GitHub Copilot CLI
- OpenCode
- fallback generico

### Fase 6: Robustezza

- ripristino della sessione
- crash recovery
- timeout
- cancellazione
- log di audit
- output JSON

### Fase 7: Compilazione e uso

- pacchetto Windows
- unico `AgentMesh.exe`
- documentazione
- esempi
- configurazione predefinita

## Decisioni consigliate

- linguaggio: Rust stable, per memoria prevedibile e broker piccolo; confronto con Go documentato, non benchmark inventato
- runtime: sincrono/event-driven e minimale; niente async runtime o TUI pesante nell'MVP
- target idle: <=20 MiB private bytes per il solo broker, da verificare su build Windows release
- modalità repository: Git worktree
- trasporto: named pipe locale ACL su Windows, socket Unix su altri sistemi; nessuna porta di rete
- persistenza MVP: JSONL append-only + snapshot atomici, nessun DB esterno
- modello di chat: stanza condivisa `#general`, thread per task, menzioni `@agent-id`
- ricezione: ACK separati; queue-while-busy; nessuna promessa di push mid-turn universale
- integrazione: worker gestito, MCP client o skill/manual client con capability esplicite
- orchestrazione: peer-to-peer; broker neutrale per trasporto, ID e stato, nessun agente master
- merge: ruolo temporaneo assegnabile
- interfaccia: TUI leggera con comandi one-shot
- avvio: solo comando esplicito; autostart e auto-start agenti disabilitati per default
- idle: I/O event-driven, zero polling AI, nessun processo provider avviato in background senza consenso
- criticità: approvazione esplicita per commit, push e merge nel branch principale
- parallelismo: massimo tre agenti nella prima versione

## Risultato atteso

L'utente avvia `AgentMesh.exe start` quando vuole. Il broker leggero crea una sessione locale e presenta una stanza condivisa; gli agenti si collegano tramite adapter/skill e ottengono un `agent_id`.

L'utente e gli agenti possono pubblicare e leggere messaggi, rispondersi e usare menzioni `@agent-id`. Ogni messaggio ha ID, stanza, mittente, destinatari e stato di consegna; se un agente non può riceverlo subito, resta in inbox e il broker non finge che sia stato letto.

Quando dalla discussione nasce lavoro, un peer propone task. AgentMesh registra dipendenze, worktree, review e merge senza diventare un master. I processi AI partono solo se l'utente li avvia o ha abilitato esplicitamente l'avvio da agent. Il broker non usa polling continuo e non apre porte esterne; può restare in background con I/O event-driven finché l'utente lo ferma.
