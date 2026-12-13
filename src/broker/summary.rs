//! Riassunto del progetto in `.agentmesh/AgentMesh-summary.md`, riscritto a ogni evento utile.
//!
//! Due parti: la situazione scritta da un agente (cosa succede e perché, con `mesh_summary`) e
//! lo stato generato dal broker (task, agenti, ultimi messaggi), sempre esatto. Ogni
//! `summary_every` eventi il broker chiede a un agente connesso e libero, a rotazione, di
//! aggiornare la situazione: niente agenti avviati apposta, quindi nessun credito speso da solo.

use super::{Res, Shared, State, Who, err, io_err};
use crate::model::{Envelope, GENERAL, MAX_TEXT, SYSTEM};
use crate::task::{self, Task};
use crate::win;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};

pub(super) const FILE: &str = "AgentMesh-summary.md";
/// Come si lavora con AgentMesh, per ogni CLI: la skill senza frontmatter.
pub(super) const GUIDE: &str = "AgentMesh-guide.md";
const RECENT_MESSAGES: usize = 15;
const LINE_MAX: usize = 240;

/// Ciò che serve al riassunto e che il broker non tiene già: ultimi messaggi, ultimo
/// aggiornamento di ogni task, la situazione scritta dall'ultimo agente.
#[derive(Default)]
pub(super) struct Recent {
    messages: VecDeque<String>,
    last: HashMap<String, String>,
    narrative: Option<(String, String, String)>,
    /// Eventi da quando la situazione è stata scritta, e richieste fatte nel frattempo.
    since: u32,
    asks: u32,
    turn: usize,
}

fn one_line(s: &str) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(LINE_MAX) {
        Some((i, _)) => format!("{}…", &flat[..i]),
        None => flat,
    }
}

impl Recent {
    /// Chiamata per ogni evento, nel replay all'avvio e dopo ogni append.
    pub(super) fn note(&mut self, e: &Envelope) {
        if !matches!(e.kind.as_str(), "summary" | "chat" | "task" | "agent") {
            return;
        }
        let text = e.body["text"].as_str().unwrap_or("");
        let at = win::local_hms(&e.ts);
        match e.kind.as_str() {
            "summary" => {
                self.narrative = Some((at, e.from.clone(), text.to_string()));
                (self.since, self.asks) = (0, 0);
                return;
            }
            "chat" => {
                let room = e.room.as_deref().unwrap_or(GENERAL);
                self.messages.push_back(format!("{at} #{room} {}: {}", e.from, one_line(text)));
                if self.messages.len() > RECENT_MESSAGES {
                    self.messages.pop_front();
                }
                if room.starts_with("task-") {
                    self.last.insert(room.to_string(), format!("{at} {}: {}", e.from, one_line(text)));
                }
            }
            "task" => {
                if let Some(id) = e.body["task"]["id"].as_str() {
                    self.last.insert(id.to_string(), format!("{at} {}", one_line(text)));
                }
            }
            _ => {}
        }
        self.since += 1;
    }
}

/// Il testo completo del riassunto.
pub(super) fn render(st: &State) -> String {
    let r = &st.recent;
    let mut s = String::from("# AgentMesh: riassunto del progetto\n\n");
    s += &format!(
        "Branch base: {} · aggiornato alle {}\n\n",
        st.persisted.base.as_deref().unwrap_or("?"),
        win::local_hms(&crate::model::now_rfc3339())
    );
    s += &format!("Come si lavora con AgentMesh: `.agentmesh/{GUIDE}` (o la skill `agentmesh`).\n\n");
    s += "## Situazione\n\n";
    match &r.narrative {
        Some((at, who, text)) => s += &format!("_Scritta da {who} alle {at}._\n\n{}\n\n", text.trim()),
        None => s += "Nessun agente l'ha ancora scritta: chi può, la scriva con `mesh_summary`.\n\n",
    }

    s += "## Task\n\n";
    let groups: [(&str, &[&str]); 6] = [
        ("In corso", &[task::CLAIMED, task::RUNNING]),
        ("Bloccati", &[task::BLOCKED]),
        ("In attesa di review", &[task::WAITING_REVIEW]),
        ("Approvati, da integrare", &[task::APPROVED]),
        ("Da prendere", &[task::OPEN]),
        ("Integrati", &[task::MERGED]),
    ];
    let mut any = false;
    for (title, states) in groups {
        let mut list: Vec<&Task> = st.tasks.values().filter(|t| states.contains(&t.state.as_str())).collect();
        if list.is_empty() {
            continue;
        }
        any = true;
        let hidden = if *states == [task::MERGED] && list.len() > 5 { list.len() - 5 } else { 0 };
        list.drain(..hidden);
        s += &format!("### {title}\n\n");
        for t in list {
            s += &format!("- **{}** {} (file: {})", t.id, one_line(&t.title), t.paths.join(", "));
            if let Some(r) = &t.role {
                s += &format!(" · ruolo {r}");
            }
            if let Some(a) = &t.assignee {
                s += &format!(" · {a}");
            }
            if let Some(why) = &t.reason {
                s += &format!(" · motivo: {}", one_line(why));
            }
            if let Some(last) = r.last.get(&t.id) {
                s += &format!("\n  - ultimo: {last}");
            }
            s += "\n";
        }
        if hidden > 0 {
            s += &format!("- …e altri {hidden} integrati prima\n");
        }
        s += "\n";
    }
    if !any {
        s += "Nessun task.\n\n";
    }

    s += "## Agenti\n\n";
    if st.agents.is_empty() {
        s += "Nessun agente registrato.\n";
    }
    for (id, a) in &st.agents {
        let online = if st.sessions.contains_key(id) { "connesso" } else { "non connesso" };
        let busy = st
            .tasks
            .values()
            .find(|t| t.assignee.as_deref() == Some(id) && task::LEASED.contains(&t.state.as_str()))
            .map(|t| format!(", su {}", t.id))
            .unwrap_or_default();
        let role = a.role.as_deref().map(|r| format!(", ruolo {r}")).unwrap_or_default();
        s += &format!("- {id} ({}){role}, {online}{busy}\n", a.provider);
    }

    s += "\n## Ultimi messaggi\n\n";
    if r.messages.is_empty() {
        s += "Nessun messaggio.\n";
    }
    for m in &r.messages {
        s += &format!("- {m}\n");
    }

    s += "\n## Cosa fare adesso\n\n";
    let count = |state: &str| st.tasks.values().filter(|t| t.state == state).count();
    let mut todo = Vec::new();
    if count(task::APPROVED) > 0 {
        todo.push("utente: `agentmesh merge preview`, poi `agentmesh merge apply`".to_string());
    }
    if count(task::WAITING_REVIEW) > 0 {
        todo.push("serve una review: la fa un agente diverso da chi ha fatto il task (`mesh_review`)".into());
    }
    if count(task::BLOCKED) > 0 {
        todo.push("task bloccati: leggi il motivo; `retry` per chi li aveva, oppure `spawn` a un altro agente".into());
    }
    if count(task::OPEN) > 0 {
        todo.push("ci sono task da prendere: un agente libero li prende con `claim`".into());
    }
    if todo.is_empty() {
        todo.push("nessun lavoro in sospeso: l'utente può creare nuovi task".into());
    }
    for t in todo {
        s += &format!("- {t}\n");
    }
    s
}

/// Riscrive il file. Chiamata con lo stato bloccato, dopo gli eventi che cambiano il riassunto.
/// Scrive la guida se manca o è di un'altra versione di AgentMesh.
pub(super) fn write_guide(repo: &crate::repo::Repo) {
    let path = repo.dir.join(GUIDE);
    let guide = crate::mcp::guide();
    if std::fs::read(&path).ok().as_deref() != Some(guide.as_bytes()) {
        let _ = super::write_atomic(&path, guide.as_bytes());
    }
}

pub(super) fn write(st: &State, shared: &Shared) {
    let _ = super::write_atomic(&shared.repo.dir.join(FILE), render(st).as_bytes());
}

/// Ogni `every` eventi senza una situazione nuova, la chiede a un agente connesso e libero
/// (non a un aiutante headless), a rotazione; se non risponde, dopo altri `every` eventi a un altro.
pub(super) fn maybe_ask(st: &mut State, shared: &Shared) {
    let every = st.summary_every;
    if every == 0 || st.recent.since < every * (st.recent.asks + 1) {
        return;
    }
    let free = |st: &State, id: &str| {
        !st.tasks.values().any(|t| t.assignee.as_deref() == Some(id) && t.state == task::RUNNING)
    };
    let mut online: Vec<String> =
        st.sessions.keys().filter(|id| !st.spawned.contains(*id) && st.agents.contains_key(*id)).cloned().collect();
    online.sort();
    if online.is_empty() {
        return;
    }
    let pick = (0..online.len())
        .map(|i| &online[(st.recent.turn + i) % online.len()])
        .find(|id| free(st, id))
        .unwrap_or(&online[st.recent.turn % online.len()])
        .clone();
    st.recent.turn += 1;
    // Le soglie superate mentre nessuno era online valgono una sola richiesta; il +1 è l'evento
    // di questa richiesta, che rientra qui da `append`. La prossima resta alla soglia seguente.
    st.recent.asks = st.recent.since.saturating_add(1) / every;
    let text = format!(
        "@{pick} aggiorna il riassunto del progetto: chiama mesh_summary per leggere lo stato attuale, poi \
mesh_summary con text: cosa sta succedendo e perché, decisioni prese, problemi aperti, prossimi passi \
(al massimo una quarantina di righe, niente che sia già nello stato). Se nel repository c'è \
graphify-out/GRAPH_REPORT.md (o hai la skill graphify), usalo per dire quali parti del codice toccano i task."
    );
    let _ = st.append(shared, "chat", SYSTEM, |e| {
        e.room = Some(GENERAL.into());
        e.to = vec![pick.clone()];
        e.body = json!({"text": text});
    });
}

/// Op `summary`: legge il riassunto; con `text` un agente (o l'utente) scrive la situazione.
pub(super) fn handle(shared: &Shared, who: &Who, req: &Value) -> Res {
    let mut st = State::lock(shared);
    if let Some(text) = req["text"].as_str() {
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_TEXT {
            return Err(err("bad_request", format!("text vuoto o oltre {} KiB", MAX_TEXT / 1024)));
        }
        st.append(shared, "summary", who.name(), |e| {
            e.room = Some(GENERAL.into());
            e.body = json!({"text": text});
        })
        .map_err(io_err)?;
    }
    Ok(json!({"text": render(&st), "path": shared.repo.dir.join(FILE).display().to_string()}))
}
