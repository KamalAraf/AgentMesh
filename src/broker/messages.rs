//! Messaggi: pubblicazione (`say`) e lettura dello stream (`inbox`, anche in long-poll).

use super::{KEEPALIVE, MAX_WAIT_S, Res, Shared, State, Who, err, io_err};
use crate::log::LogView;
use crate::model::{self, Envelope, GENERAL, MAX_HOPS, MAX_RESPONSE, MAX_TEXT, SYSTEM, Subscription, USER};
use serde_json::{Value, json};
use std::fs::File;
use std::io::Write;
use std::time::{Duration, Instant};

fn valid_room(room: &str) -> bool {
    !room.is_empty()
        && room.len() <= 40
        && room.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Legge un evento dal log per seq (fuori dal lock).
fn read_event(view: &LogView, seq: u64) -> Option<Envelope> {
    let mut found = None;
    let _ = view.forward(seq, |e| {
        if e.seq == seq {
            found = Some(e);
        }
        false
    });
    found
}

pub(super) fn say(shared: &Shared, who: &Who, req: &Value) -> Res {
    let text = req["text"].as_str().unwrap_or("").trim_end();
    if text.trim().is_empty() {
        return Err(err("empty_text", "messaggio vuoto"));
    }
    if text.len() > MAX_TEXT {
        return Err(err(
            "too_large",
            format!("messaggio di {} byte, il limite è {MAX_TEXT}: per contenuti grandi passa un path", text.len()),
        ));
    }
    let room = req["room"].as_str().unwrap_or(GENERAL).to_string();
    if !valid_room(&room) {
        return Err(err("bad_room", format!("stanza non valida: '{room}'")));
    }
    let client_ref = req["client_ref"].as_str().map(String::from);
    let from = who.name().to_string();

    // Il messaggio a cui si risponde si legge fuori dal lock: è immutabile.
    let parent = match req["reply_to"].as_str() {
        None => None,
        Some(id) => {
            let seq = model::parse_msg_id(id).ok_or_else(|| err("bad_reply_to", format!("id non valido: '{id}'")))?;
            let view = State::lock(shared).log.view();
            let p =
                read_event(&view, seq).ok_or_else(|| err("unknown_message", format!("messaggio {id} inesistente")))?;
            Some(p)
        }
    };

    let mut st = State::lock(shared);
    if let Some(r) = &client_ref
        && let Some(seq) = st.dedup.get(&(from.clone(), r.clone()))
    {
        return Ok(json!({"id": model::msg_id(*seq), "seq": seq, "duplicate": true}));
    }
    let mentions = model::parse_mentions(text);
    let to = model::resolve_mentions(&mentions, &st.agent_ids(), &st.roles(), &from)
        .map_err(|e| err("bad_mention", e.to_string()))?;
    let hop = model::hop_for(&from, parent.as_ref().map(|p| p.hop));
    let suppressed = from != USER && hop > MAX_HOPS && to.iter().any(|t| t != USER);
    let (to_final, suppressed_to) = if suppressed {
        let (users, agents): (Vec<String>, Vec<String>) = to.into_iter().partition(|t| t == USER);
        (users, agents)
    } else {
        (to, vec![])
    };
    let text = text.to_string();
    let env = st
        .append(shared, "chat", &from, |e| {
            e.room = Some(room);
            e.to = to_final;
            e.reply_to = parent.as_ref().map(|p| p.id.clone());
            e.hop = hop;
            e.client_ref = client_ref;
            e.body = if suppressed_to.is_empty() {
                json!({"text": text})
            } else {
                json!({"text": text, "suppressed_to": suppressed_to})
            };
        })
        .map_err(io_err)?;
    if suppressed {
        let (id, f) = (env.id.clone(), env.from.clone());
        st.append(shared, "system", SYSTEM, |e| {
            e.room = env.room.clone();
            e.to = vec![USER.into()];
            e.body = json!({"text": format!(
                "catena di risposte troppo lunga (hop {hop} > {MAX_HOPS}): {id} di {f} è pubblicato ma non consegnato agli agenti"
            )});
        })
        .map_err(io_err)?;
    }
    Ok(json!({"id": env.id, "seq": env.seq, "to": env.to, "hop": env.hop, "suppressed": suppressed}))
}

/// Cosa vede un lettore: l'agente il proprio stream, l'utente tutto.
fn visible(who: &Who, subs: &[Subscription], e: &Envelope) -> bool {
    match who {
        Who::User => true,
        Who::Agent(a) => model::in_agent_stream(e, a, subs),
    }
}

fn with_to_me(e: &Envelope, me: &str) -> Value {
    let mut v = serde_json::to_value(e).unwrap_or(Value::Null);
    v["to_me"] = Value::Bool(e.to.iter().any(|t| t == me));
    v
}

/// `pipe` serve solo al keepalive durante un'attesa: chi legge senza attendere passa None.
pub(super) fn inbox(shared: &Shared, who: &Who, req: &Value, pipe: Option<&File>) -> Res {
    let limit = req["limit"].as_u64().unwrap_or(50).clamp(1, 500) as usize;
    let me = who.name().to_string();

    // Storico: messaggi precedenti a before_seq, senza toccare il cursore.
    if let Some(before) = req["before_seq"].as_u64() {
        let room = req["room"].as_str().map(String::from);
        let view = State::lock(shared).log.view();
        let msgs = view
            .backward(before, limit, |e| {
                let is_msg = matches!(e.kind.as_str(), "chat" | "system");
                match &room {
                    // Una stanza precisa: solo i suoi messaggi.
                    Some(r) => is_msg && e.room.as_ref() == Some(r),
                    // Senza stanza: l'utente vede tutto, un agente i messaggi di tutte le stanze.
                    None => matches!(who, Who::User) || is_msg,
                }
            })
            .map_err(|e| err("io_error", e.to_string()))?;
        let more = msgs.len() == limit;
        let msgs: Vec<Value> = msgs.iter().map(|e| with_to_me(e, &me)).collect();
        return Ok(json!({"messages": msgs, "more": more}));
    }

    let peek = req["peek"] == Value::Bool(true);
    let wait = Duration::from_secs(req["wait_s"].as_u64().unwrap_or(0).min(MAX_WAIT_S));
    let deadline = Instant::now() + wait;

    let (subs, start_after) = {
        let st = State::lock(shared);
        match who {
            Who::User => (vec![], req["after_seq"].as_u64().unwrap_or(st.log.last_seq())),
            Who::Agent(a) => (
                st.agents.get(a).map(|x| x.subs.clone()).unwrap_or_default(),
                st.persisted.cursors.get(a).copied().unwrap_or(0),
            ),
        }
    };

    let mut scanned = start_after;
    let mut msgs: Vec<Envelope> = Vec::new();
    let mut bytes = 0usize;
    let mut more = false;
    loop {
        let view = State::lock(shared).log.view();
        let upto = view.last_seq();
        view.forward(scanned + 1, |e| {
            if visible(who, &subs, &e) {
                let size = serde_json::to_vec(&e).map(|v| v.len()).unwrap_or(0) + 16;
                if msgs.len() >= limit || (!msgs.is_empty() && bytes + size > MAX_RESPONSE) {
                    more = true;
                    return false;
                }
                bytes += size;
                msgs.push(e);
            }
            true
        })
        .map_err(|e| err("io_error", e.to_string()))?;
        if !more {
            scanned = upto;
        }
        if !msgs.is_empty() || Instant::now() >= deadline {
            break;
        }
        // Niente di nuovo: si dorme finché arriva un evento o scade l'attesa.
        let mut st = State::lock(shared);
        while st.log.last_seq() <= scanned && !st.stopping {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let slice = (deadline - now).min(KEEPALIVE);
            let (g, t) = shared.cv.wait_timeout(st, slice).unwrap_or_else(|p| p.into_inner());
            st = g;
            if t.timed_out() && st.log.last_seq() <= scanned && Instant::now() < deadline {
                drop(st);
                // Keepalive: se il client è sparito la scrittura fallisce e si chiude.
                if let Some(mut w) = pipe {
                    w.write_all(b"\n").map_err(|e| err("io_error", e.to_string()))?;
                }
                st = State::lock(shared);
            }
        }
        if st.stopping || st.log.last_seq() <= scanned {
            break;
        }
    }

    let last_returned = msgs.last().map(|e| e.seq);
    if let (Who::Agent(a), false) = (who, peek) {
        let mut st = State::lock(shared);
        let new_cursor = if more { last_returned.unwrap_or(start_after) } else { scanned };
        let cur = st.persisted.cursors.entry(a.clone()).or_insert(0);
        if new_cursor > *cur {
            *cur = new_cursor;
        }
        for m in msgs.iter().filter(|m| m.to.iter().any(|t| t == a)) {
            let (id, a2) = (m.id.clone(), a.clone());
            st.append(shared, "receipt", &a2, |e| {
                e.room = m.room.clone();
                e.body = json!({"msg": id, "state": "presented"});
            })
            .map_err(io_err)?;
        }
    }
    let cursor = match who {
        Who::Agent(a) => State::lock(shared).persisted.cursors.get(a).copied(),
        Who::User => last_returned.or(Some(scanned)),
    };
    let out: Vec<Value> = msgs.iter().map(|e| with_to_me(e, &me)).collect();
    Ok(json!({"messages": out, "more": more, "cursor": cursor}))
}
