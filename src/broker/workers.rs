//! Worker gestiti: avvio quando un task passa a running, supervisione (stdin, stdout, timeout)
//! ed esito; terminazione dell'intero albero di processi tramite il Job Object.

use super::{ApiError, Res, Shared, State, Who, admin, err, messages, roles, tasks};
use crate::model::MAX_TEXT;
use crate::task::{self, LEASED, OPEN, RUNNING, Task};
use crate::win::{self, Job};
use crate::worker::{self, AgentConfig};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Child;
use std::sync::Arc;
use std::time::Duration;

/// Coda dell'output del worker che si conserva (il resto è nel log del provider, se c'è).
const OUTPUT_TAIL: usize = 64 * 1024;
/// Log dei worker conservati in .agentmesh/logs.
const MAX_LOGS: usize = 100;

pub(super) struct Worker {
    job: Arc<Job>,
    pid: u32,
    pub(super) agent: String,
}

/// Config del worker dell'agente: la sua voce in agentmesh.toml oppure, per un aiutante creato
/// con `task spawn`, quella della sua CLI. None per un agente MCP.
fn config_for(shared: &Shared, agent: &str) -> Result<Option<AgentConfig>, String> {
    if let Some(c) = worker::agent_config(&shared.repo, agent)? {
        return Ok(Some(c));
    }
    let provider = {
        let st = State::lock(shared);
        if !st.spawned.contains(agent) {
            return Ok(None);
        }
        admin::provider_of(&st, agent).unwrap_or_default()
    };
    worker::provider_config(&shared.repo, &provider).map(Some)
}

/// Avvia il worker dell'agente, se ne ha uno. Restituisce una nota per chi ha fatto la
/// richiesta; un avvio fallito blocca il task con il motivo.
pub(super) fn start(shared: &Arc<Shared>, t: &Task, agent: &str) -> Option<String> {
    let launched = match config_for(shared, agent) {
        Ok(None) => return None,
        Ok(Some(cfg)) => launch(shared, t, agent, &cfg).map(|pid| (pid, cfg.timeout_s())),
        Err(m) => Err(m),
    };
    match launched {
        Ok((pid, timeout)) => Some(format!("worker di {agent} avviato (pid {pid}, timeout {timeout}s)")),
        Err(m) => {
            let reason = format!("worker non avviato: {m}");
            tasks::block_by_system(shared, &t.id, agent, &reason);
            Some(reason)
        }
    }
}

fn launch(shared: &Arc<Shared>, t: &Task, agent: &str, cfg: &AgentConfig) -> Result<u32, String> {
    let wt = task::worktree_path(&shared.repo, &t.id);
    // I messaggi non letti entrano nel prompt e risultano presented, come con mesh_inbox.
    let unread = messages::inbox(shared, &Who::Agent(agent.into()), &json!({"limit": 50}), None)
        .ok()
        .filter(|v| v["messages"].as_array().is_some_and(|m| !m.is_empty()))
        .map(|v| crate::mcp::format_messages(&v, agent))
        .unwrap_or_default();
    let role = State::lock(shared).agents.get(agent).and_then(|a| a.role.clone());
    let role_file = role.as_ref().map(|r| shared.repo.dir.join("roles").join(format!("{r}.md")));
    let role = role.as_deref().zip(role_file.as_deref());
    let prompt = worker::prompt(t, agent, role, &wt, &unread, &worker::deny_paths(&shared.repo));
    let logs = shared.repo.dir.join("logs");
    std::fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
    prune_logs(&logs, MAX_LOGS);
    let log_path = logs.join(format!("{}-{}.log", t.id, State::lock(shared).log.last_seq()));
    let log = std::fs::File::create(&log_path).map_err(|e| format!("{}: {e}", log_path.display()))?;
    let argv = worker::expand(&cfg.worker, &wt, &t.id, agent);
    let (child, job) = worker::spawn(&argv, &wt, log, agent)?;
    let (pid, job) = (child.id(), Arc::new(job));
    State::lock(shared).workers.insert(t.id.clone(), Worker { job: Arc::clone(&job), pid, agent: agent.to_string() });
    let sh = Arc::clone(shared);
    let (id, a, timeout) = (t.id.clone(), agent.to_string(), Duration::from_secs(cfg.timeout_s()));
    std::thread::spawn(move || supervise(sh, id, a, child, job, prompt, timeout, log_path));
    Ok(pid)
}

/// Rotazione: restano solo i `keep` log più recenti (la cartella contiene solo log dei worker).
fn prune_logs(dir: &std::path::Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut logs: Vec<_> = rd
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .filter(|(_, p)| p.extension().is_some_and(|x| x == "log"))
        .collect();
    if logs.len() < keep {
        return;
    }
    logs.sort();
    // Si fa posto anche per il log che sta per nascere.
    for (_, p) in &logs[..=logs.len() - keep] {
        let _ = std::fs::remove_file(p);
    }
}

/// Legge tutto lo stdout (così il worker non si blocca mai su una pipe piena) e ne tiene la coda.
fn read_tail(mut r: impl Read) -> String {
    let (mut buf, mut chunk) = (Vec::new(), [0u8; 8192]);
    while let Ok(n) = r.read(&mut chunk) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 2 * OUTPUT_TAIL {
            buf.drain(..buf.len() - OUTPUT_TAIL);
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

#[allow(clippy::too_many_arguments)]
fn supervise(
    shared: Arc<Shared>,
    id: String,
    agent: String,
    mut child: Child,
    job: Arc<Job>,
    prompt: String,
    timeout: Duration,
    log: PathBuf,
) {
    if let Some(mut stdin) = child.stdin.take() {
        // In un thread: un prompt grande non deve bloccare la lettura dello stdout.
        std::thread::spawn(move || {
            let _ = stdin.write_all(prompt.as_bytes());
        });
    }
    let pid = child.id();
    let reader = child.stdout.take().map(|out| std::thread::spawn(move || read_tail(out)));
    let finished = win::wait_process(&child, timeout);
    // Finito o scaduto: nessun processo del worker resta vivo a scrivere nel worktree.
    job.terminate();
    let code = child.wait().ok().and_then(|s| s.code());
    let output = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    {
        let mut st = State::lock(&shared);
        // Un retry può aver già registrato un worker nuovo per lo stesso task.
        if st.workers.get(&id).is_some_and(|w| w.pid == pid) {
            st.workers.remove(&id);
        }
    }
    // Limiti o crediti esauriti: lo dicono l'output o lo stderr (nel log).
    let limited = (!finished || code != Some(0)) && {
        let log_text = std::fs::read(&log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        worker::looks_like_limit(&tail_chars(&output, 8192)) || worker::looks_like_limit(&tail_chars(&log_text, 8192))
    };
    let outcome = if limited {
        Err(format!("limite di uso o crediti esauriti; log: {}", log.display()))
    } else if !finished {
        Err(format!("worker interrotto dopo il timeout di {}s; log: {}", timeout.as_secs(), log.display()))
    } else if code != Some(0) {
        let code = code.map_or("sconosciuto".to_string(), |c| c.to_string());
        Err(format!("worker uscito con codice {code}; log: {}", log.display()))
    } else {
        Ok(())
    };
    finish(&shared, &id, &agent, output.trim(), outcome);
    if limited {
        failover(&shared, &id, &agent);
    }
}

/// Pubblica l'output nel thread del task e porta il task in review (con gli stessi controlli di
/// `task done`) oppure a blocked con il motivo.
fn finish(shared: &Arc<Shared>, id: &str, agent: &str, output: &str, outcome: Result<(), String>) {
    let still_running = {
        let mut st = State::lock(shared);
        if !output.is_empty() {
            let text = tail_chars(output, MAX_TEXT - 64);
            let _ = st.append(shared, "chat", agent, |e| {
                e.room = Some(id.to_string());
                e.body = json!({"text": text});
            });
        }
        let n = task::parse_task_id(id).unwrap_or(0);
        st.tasks.get(&n).is_some_and(|t| t.state == RUNNING && t.assignee.as_deref() == Some(agent))
    };
    // Se nel frattempo il task è stato bloccato, liberato o annullato, l'esito non lo tocca.
    if !still_running {
        return;
    }
    let result = outcome.and_then(|()| {
        tasks::handle(shared, &Who::Agent(agent.into()), &json!({"action": "done", "task": id}))
            .map(|_| ())
            .map_err(|e| e.message)
    });
    if let Err(reason) = result {
        tasks::block_by_system(shared, id, agent, &reason);
    }
}

/// Gli ultimi `max` byte del testo, tagliati su un confine di carattere.
fn tail_chars(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("[...] {}", &s[start..])
}

/// `task spawn`: affida il task a un nuovo agente headless (aiutante o sostituto) della CLI
/// scelta, con un id nuovo; entra in chat con quell'id e riparte dal worktree del task.
/// Un agente può farlo per un task open o per il proprio; l'utente per qualsiasi task attivo.
pub(super) fn spawn(shared: &Arc<Shared>, who: &Who, req: &Value) -> Res {
    let t = {
        let st = State::lock(shared);
        tasks::get(&st, req)?
    };
    if t.state != OPEN {
        tasks_require_leased(&t)?;
        let holder = t.assignee.clone().unwrap_or_default();
        match who {
            Who::Agent(a) if *a != holder => {
                return Err(err("forbidden", format!("{} è di {holder}: puoi affidare solo task open o tuoi", t.id)));
            }
            Who::User if req["confirm"] != Value::Bool(true) && State::lock(shared).sessions.contains_key(&holder) => {
                return Err(err(
                    "needs_confirmation",
                    format!("{holder} è ancora connesso: confermi che si è fermato? Ripeti con --yes"),
                ));
            }
            _ => {}
        }
    }
    let provider = match req["provider"].as_str().filter(|p| !p.is_empty()) {
        Some(p) => p.to_string(),
        // Un agente chiama di default un'altra istanza della propria CLI.
        None => match who {
            Who::Agent(a) => admin::provider_of(&State::lock(shared), a).unwrap_or_default(),
            Who::User => worker::failover_order(&shared.repo).into_iter().next().unwrap_or_default(),
        },
    };
    let note = req["note"].as_str().unwrap_or("").trim().to_string();
    let from = match who {
        Who::Agent(a) => a.clone(),
        Who::User => "l'utente".into(),
    };
    hand_to_helper(shared, &t, &provider, &format!("chiesto da {from}"), &note)
}

fn tasks_require_leased(t: &Task) -> Result<(), ApiError> {
    if LEASED.contains(&t.state.as_str()) {
        Ok(())
    } else {
        Err(err("bad_state", format!("{} è {}: si affidano solo task open, claimed, running o blocked", t.id, t.state)))
    }
}

/// Crea l'aiutante della CLI `provider` e gli passa il task.
fn hand_to_helper(shared: &Arc<Shared>, t: &Task, provider: &str, why: &str, note: &str) -> Res {
    worker::available(&shared.repo, provider).map_err(|m| err("no_worker", m))?;
    let helper = {
        let mut st = State::lock(shared);
        if st.draining {
            return Err(err("draining", "arresto in corso (stop --drain): niente nuovi agenti"));
        }
        let (id, _, _) = admin::auto_id(&mut st, shared, provider)?;
        st.spawned.insert(id.clone());
        // L'aiutante nasce con il ruolo del task: il claim lo richiede e il prompt ne cita le regole.
        if let Some(r) = t.role.as_deref().filter(|r| roles::exists(shared, r)) {
            roles::record(&mut st, shared, crate::model::SYSTEM, &id, Some(r))?;
        }
        id
    };
    let mut text = match &t.assignee {
        Some(prev) => format!("{} passa da {prev} a {helper} ({why}).", t.id),
        None => format!("{} affidato al nuovo agente {helper} ({why}).", t.id),
    };
    if !note.is_empty() {
        text += &format!(" Nota: {note}");
    }
    if t.assignee.is_some() {
        text += " Il lavoro già fatto è nel worktree e nel branch del task: riparti da lì.";
    }
    let mut v = tasks::hand_over(shared, t, &helper, text)?;
    v["agent"] = json!(helper);
    Ok(v)
}

/// Dopo un worker fermato da limiti o crediti: il task passa alla prossima CLI di `failover`
/// che non li ha già esauriti su questo task e che è installata.
fn failover(shared: &Arc<Shared>, id: &str, agent: &str) {
    let (t, tried) = {
        let mut st = State::lock(shared);
        let Ok(t) = tasks::get(&st, &json!({"task": id})) else { return };
        let provider = admin::provider_of(&st, agent).unwrap_or_default();
        let tried = st.exhausted.entry(id.to_string()).or_default();
        if !tried.contains(&provider) {
            tried.push(provider);
        }
        (t, tried.clone())
    };
    // Solo se il task è ancora fermo per questo motivo e di questo agente.
    if t.state != task::BLOCKED || t.assignee.as_deref() != Some(agent) {
        return;
    }
    let next = worker::failover_order(&shared.repo)
        .into_iter()
        .filter(|p| !tried.contains(p))
        .find(|p| worker::available(&shared.repo, p).is_ok());
    let outcome = match &next {
        Some(p) => hand_to_helper(shared, &t, p, &format!("{agent} ha esaurito limiti o crediti"), "")
            .map(|v| {
                format!("{id}: {agent} ha esaurito limiti o crediti, continua {}", v["agent"].as_str().unwrap_or("?"))
            })
            .unwrap_or_else(|e| format!("{id}: passaggio a {p} non riuscito: {}", e.message)),
        None => format!(
            "{id}: {agent} ha esaurito limiti o crediti e nessun'altra CLI di failover è disponibile; \
il task resta bloccato (task spawn {id} --to <cli> quando torna disponibile)"
        ),
    };
    let mut st = State::lock(shared);
    let _ = st.append(shared, "chat", crate::model::SYSTEM, |e| {
        e.room = Some(id.to_string());
        e.to = vec![crate::model::USER.to_string()];
        e.body = json!({"text": outcome});
    });
}

/// Assegna i task open agli agenti `auto_start` liberi, in un thread per non rallentare chi
/// ha causato il cambiamento. Il claim fa gli stessi controlli di un claim manuale.
pub(super) fn auto_claim(shared: &Arc<Shared>) {
    let shared = Arc::clone(shared);
    std::thread::spawn(move || {
        let (agents, open): (Vec<String>, Vec<String>) = {
            let st = State::lock(&shared);
            let open = st.tasks.values().filter(|t| t.state == task::OPEN).map(|t| t.id.clone()).collect();
            (st.agents.keys().cloned().collect(), open)
        };
        if open.is_empty() {
            return;
        }
        let auto =
            agents.into_iter().filter(|a| matches!(worker::agent_config(&shared.repo, a), Ok(Some(c)) if c.auto_start));
        let mut taken = Vec::new();
        for agent in auto {
            for id in open.iter().filter(|id| !taken.contains(*id)) {
                let req = json!({"action": "claim", "task": id});
                match tasks::handle(&shared, &Who::Agent(agent.clone()), &req) {
                    Ok(_) => {
                        taken.push(id.clone());
                        break;
                    }
                    // Agente occupato o broker in arresto: inutile provare altri task.
                    Err(e) if matches!(e.code, "agent_busy" | "draining") => break,
                    Err(_) => {}
                }
            }
        }
    });
}

/// Termina l'albero del worker del task (se c'è) e verifica che il job sia vuoto.
pub(super) fn terminate(st: &State, id: &str) -> Result<(), String> {
    let Some(w) = st.workers.get(id) else { return Ok(()) };
    w.job.terminate();
    for _ in 0..20 {
        if w.job.active_processes() == 0 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("il worker di {id} ha ancora {} processi vivi", w.job.active_processes()))
}

/// Per `agents`: modalità dell'agente e flag pericolosi del suo worker.
/// Chiamata con lo stato bloccato: chi è un aiutante lo dice `helper`.
pub(super) fn describe(shared: &Shared, agent: &str, helper: bool) -> Value {
    match worker::agent_config(&shared.repo, agent) {
        Ok(None) if helper => json!({"mode": "helper"}),
        Ok(Some(cfg)) => json!({"mode": "worker", "allow_all": cfg.allow_all_flags(), "auto_start": cfg.auto_start}),
        Ok(None) => json!({"mode": "mcp"}),
        Err(m) => json!({"mode": "config_error", "error": m}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_keeps_the_newest_logs() {
        let dir = std::env::temp_dir().join(format!("agentmesh-logs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5 {
            std::fs::write(dir.join(format!("task-{i}.log")), "x").unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        prune_logs(&dir, 3);
        let mut left: Vec<String> =
            std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["task-3.log", "task-4.log"], "2 vecchi + il nuovo in arrivo = 3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tail_keeps_the_end_on_a_char_boundary() {
        assert_eq!(tail_chars("abc", 10), "abc");
        assert_eq!(tail_chars("aàb", 2), "[...] b");
        let kept = read_tail("x".repeat(3 * OUTPUT_TAIL).as_bytes()).len();
        assert!((OUTPUT_TAIL..=2 * OUTPUT_TAIL).contains(&kept), "{kept}");
    }
}
