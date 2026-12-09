# Piano: AgentMesh

## Obiettivo

Creare un unico eseguibile `AgentMesh.exe` che coordina Claude Code, GitHub Copilot, OpenCode e altri agenti CLI in un terminale condiviso.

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
AgentMesh.exe
```

Comandi principali:

```text
AgentMesh.exe start
AgentMesh.exe join
AgentMesh.exe add claude <comando>
AgentMesh.exe add copilot <comando>
AgentMesh.exe add opencode <comando>
AgentMesh.exe task "Analizza il progetto"
AgentMesh.exe status
AgentMesh.exe inbox
AgentMesh.exe merge
AgentMesh.exe stop
AgentMesh.exe quit
```

Le CLI dei singoli agenti restano isolate. L'utente comunica con il coordinatore locale tramite il terminale, che mostra stato, attività, messaggi, diff e risultati.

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

Il progetto sarà scritto in Go per ottenere:

- compilazione in un singolo `AgentMesh.exe`
- basso consumo di memoria
- avvio rapido
- libreria standard adatta a processi, file, rete locale e terminale
- supporto concreto per Windows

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

Il processo principale non invia prompt direttamente agli agenti senza un protocollo locale verificato. Ogni agente viene avviato come processo figlio con un ambiente limitato e identificato da un ID stabile.

### Layer principali

```text
cmd/agentmesh
  main.go

internal/
  cli/
  session/
  agent/
  task/
  workspace/
  protocol/
  eventlog/
  vcs/
  terminal/
  policy/
```

### Avvio degli agenti

L'applicazione usa processi locali configurati dall'utente, per esempio:

```text
claude=claude
copilot=copilot
opencode=opencode
```

Configurazione iniziale consigliata in `agentmesh.yaml`:

```yaml
agents:
  claude:
    command: claude
  copilot:
    command: copilot
  opencode:
    command: opencode

defaults:
  max_parallel_tasks: 3
  workspace_mode: worktree
```

Il progetto fornisce valori sensati senza richiedere configurazione. L'utente può aggiungere o rimuovere agenti al momento.

### Comunicazione locale

La comunicazione tra processi avviene tramite named pipe o socket locale.

Il protocollo deve essere:

- semplice
- newline-delimited JSON
- append-only
- resistente a messaggi incompleti
- versionato
- indipendente dal provider dell'agente

Ogni evento include almeno:

```text
id
session_id
agent_id
task_id
type
timestamp
parent_event_id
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
```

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

Queste impostazioni possono essere modificate in `agentmesh.yaml`.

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

Dipendenze terminali ridotte al minimo. In Go si può usare una libreria TUI consolidata oppure implementare una prima versione con ANSI diretto.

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
  tasks/
  worktrees/
  logs/
  diff/
  audit.jsonl
```

Un file JSON append-only rende il sistema facile da ispezionare, ripristinare e cancellare.

Il primo prototipo può usare SQLite incorporato, ma non è necessario se JSON e locking locale sono sufficienti.

## Sicurezza

Ogni agente deve avere:

- un timeout
- limiti di concorrenza
- una directory di lavoro esplicita
- una lista di comandi vietati
- un budget di messaggi ed eventi
- un budget di tempo
- stato osservabile

Comandi vietati di default:

- `rm -rf`
- `Reset`
- `format`
- `shutdown`
- cancellazione di worktree non richiesti
- push automatici
- pubblicazione di credenziali

I file di secret non vengono inviati agli agenti se non esplicitamente autorizzati.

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

Adattatore iniziale generico:

- avvia il comando configurato
- fornisce prompt su stdin
- raccoglie stdout e stderr
- identifica sessioni e task
- invia eventi strutturati tramite IPC
- resta operativo se la CLI usa terminale interattivo

Sono previsti adattatori dedicati per:

- Claude Code
- GitHub Copilot CLI
- OpenCode

Gli adattatori devono tradurre il formato locale nel formato di ciascun prodotto. Il protocollo interno resta indipendente dagli agenti.

## Test

Il piano prevede test automatici per:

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

1. due agenti modificano file diversi
2. due agenti modificano lo stesso file senza sovrascriversi
3. uno degli agenti fallisce e viene riassegnato
4. il merge produce conflitti e viene risolto
5. uno degli agenti viene aggiunto durante una sessione
6. una sessione viene chiusa e ripresa

Ogni nuova funzionalità include test prima dell'integrazione.

## Compilazione

Prerequisiti iniziali:

- Go
- Git
- Windows 10 o superiore
- le CLI degli agenti desiderati

Comandi:

```powershell
go build -o AgentMesh.exe ./cmd/agentmesh
go test ./...
go run ./cmd/agentmesh
```

## Fasi

### Fase 1: Core locale

- processo `AgentMesh.exe`
- CLI base
- configurazione YAML
- registrazione degli agenti
- output terminale
- log append-only

### Fase 2: Task e IPC

- protocollo locale
- task DAG
- assegnazione peer
- stato e messaggi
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

- linguaggio: Go
- modalità repository: Git worktree
- comunicazione: named pipe o socket locale con JSONL
- persistenza: file locali e JSONL
- orchestrazione: peer-to-peer con coordinamento locale di task e ruoli
- merge: ruolo temporaneo assegnabile
- interfaccia: TUI leggera con comandi one-shot
- criticità: approvazione esplicita per commit, push e merge nel branch principale
- parallelismo: massimo tre agenti nella prima versione

## Risultato atteso

L'utente avvia `AgentMesh.exe`, registra gli agenti disponibili e assegna un obiettivo.

Il sistema divide il lavoro in task indipendenti, crea workspace separati, avvia gli agenti in parallelo e registra ogni decisione.

Gli agenti comunicano, si revisionano e passano il lavoro a un integratore temporaneo scelto per il task. Il sistema mostra il risultato in modo leggibile nel terminale e chiede conferma soltanto per azioni irreversibili o non risolvibili automaticamente.
