//! Messages: publishing (`say`) and reading the stream (`inbox`, also as long-poll).

use super::{KEEPALIVE, MAX_WAIT_S, Out, Res, Shared, State, Who, err, io_err};
use crate::log::LogView;
use crate::model::{self, Envelope, GENERAL, MAX_HOPS, MAX_RESPONSE, MAX_TEXT, SYSTEM, Subscription, USER};

use serde_json::{Value, json};

use std::time::{Duration, Instant};

fn valid_room(room: &str) -> bool {
    !room.is_empty()
        && room.len() <= 40
        && room.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Read an event from the log by seq (outside the lock).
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
        return Err(err("empty_text", "empty message"));
    }
    if text.len() > MAX_TEXT {
        return Err(err(
            "too_large",
            format!("message of {} bytes, the limit is {MAX_TEXT}: for large content pass a path", text.len()),
        ));
    }
    let room = req["room"].as_str().unwrap_or(GENERAL).to_string();
    if !valid_room(&room) {
        return Err(err("bad_room", format!("invalid room: '{room}'")));
    }
    let client_ref = req["client_ref"].as_str().map(String::from);
    let from = who.name().to_string();

    // The message being replied to is read outside the lock: it is immutable.
    let parent = match req["reply_to"].as_str() {
        None => None,
        Some(id) => {
            let seq = model::parse_msg_id(id).ok_or_else(|| err("bad_reply_to", format!("invalid id: '{id}'")))?;
            let view = State::lock(shared).log.view();
            let p =
                read_event(&view, seq).ok_or_else(|| err("unknown_message", format!("message {id} does not exist")))?;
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
    let online: Vec<String> = st.sessions.keys().cloned().collect();
    let to = model::resolve_mentions(&mentions, &st.agent_ids(), &online, &st.roles(), &from)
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
                "reply chain too long (hop {hop} > {MAX_HOPS}): {id} from {f} is published but not delivered to agents"
            )});
        })
        .map_err(io_err)?;
    }
    Ok(json!({"id": env.id, "seq": env.seq, "to": env.to, "hop": env.hop, "suppressed": suppressed}))
}

/// What a reader sees: an agent its own stream, the user everything.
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

/// `pipe` is only for the keepalive while waiting: whoever reads without waiting passes None.
/// With `peek` an agent's cursor stays put and `cursor` is the value to ack once delivered;
/// `ack: N` in the request only acks (until mod.rs routes a standalone `op: ack` to `ack`).
pub(super) fn inbox(shared: &Shared, who: &Who, req: &Value, pipe: Option<&dyn Out>) -> Res {
    if let Some(up_to) = req.get("ack") {
        return ack(shared, who, &json!({"up_to": up_to}));
    }
    let limit = req["limit"].as_u64().unwrap_or(50).clamp(1, 500) as usize;
    let me = who.name().to_string();
    let subs_of = |st: &State| match who {
        Who::User => vec![],
        Who::Agent(a) => st.agents.get(a).map(|x| x.subs.clone()).unwrap_or_default(),
    };
    let subs = subs_of(&State::lock(shared));

    // History: messages before before_seq, without touching the cursor, with the stream's visibility.
    if let Some(before) = req["before_seq"].as_u64() {
        let room = req["room"].as_str().map(String::from);
        let view = State::lock(shared).log.view();
        let msgs = view
            .backward(before, limit, |e| {
                let is_msg = matches!(e.kind.as_str(), "chat" | "system");
                let shown = match &room {
                    Some(r) => is_msg && e.room.as_ref() == Some(r),
                    // No room: the user sees every event, an agent the messages of all rooms.
                    None => matches!(who, Who::User) || is_msg,
                };
                shown && visible(who, &subs, e)
            })
            .map_err(|e| err("io_error", e.to_string()))?;
        let more = msgs.len() == limit;
        let oldest = msgs.iter().map(|e| e.seq).min();
        let msgs: Vec<Value> = msgs.iter().map(|e| with_to_me(e, &me)).collect();
        return Ok(json!({"messages": msgs, "more": more, "oldest": oldest}));
    }

    let peek = req["peek"] == Value::Bool(true);
    let wait = Duration::from_secs(req["wait_s"].as_u64().unwrap_or(0).min(MAX_WAIT_S));
    let deadline = Instant::now() + wait;

    let start_after = {
        let st = State::lock(shared);
        match who {
            Who::User => req["after_seq"].as_u64().unwrap_or(st.log.last_seq()),
            Who::Agent(a) => st.persisted.cursors.get(a).copied().unwrap_or(0),
        }
    };

    let mut scanned = start_after;
    let mut msgs: Vec<Envelope> = Vec::new();
    let mut bytes = 0usize;
    let mut more = false;
    loop {
        // Rooms joined during a wait count from this pass on.
        let (view, subs) = {
            let st = State::lock(shared);
            (st.log.view(), subs_of(&st))
        };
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
        // Nothing new: sleep until an event arrives or the wait expires.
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
                // Keepalive: if the client is gone the write fails and we stop.
                if let Some(w) = pipe {
                    w.send(b"\n").map_err(|e| err("io_error", e.to_string()))?;
                }
                st = State::lock(shared);
            }
        }
        if st.stopping || st.log.last_seq() <= scanned {
            break;
        }
    }

    let last_returned = msgs.last().map(|e| e.seq);
    // Where the next read starts once these messages are acked.
    let next = if more { last_returned.unwrap_or(start_after) } else { scanned };
    let cursor = match (who, peek) {
        (Who::Agent(_), false) => ack(shared, who, &json!({"up_to": next}))?["cursor"].as_u64(),
        (Who::Agent(_), true) => Some(next),
        (Who::User, _) => last_returned.or(Some(scanned)),
    };
    let out: Vec<Value> = msgs.iter().map(|e| with_to_me(e, &me)).collect();
    Ok(json!({"messages": out, "more": more, "cursor": cursor}))
}

/// Moves an agent's cursor forward to `up_to` (never back, so repeating it is harmless) and records
/// "presented" receipts for the messages addressed to it in the newly covered range.
pub(super) fn ack(shared: &Shared, who: &Who, req: &Value) -> Res {
    let Who::Agent(a) = who else {
        return Err(err("forbidden", "only agents have a cursor"));
    };
    let up_to = req["up_to"].as_u64().ok_or_else(|| err("bad_request", "up_to missing"))?;
    // The range is claimed under the lock: concurrent acks never record a receipt twice.
    let (from, to, subs, view) = {
        let mut st = State::lock(shared);
        let to = up_to.min(st.log.last_seq());
        let subs = st.agents.get(a).map(|x| x.subs.clone()).unwrap_or_default();
        let view = st.log.view();
        let cur = st.persisted.cursors.entry(a.clone()).or_insert(0);
        let from = *cur;
        if to <= from {
            return Ok(json!({"cursor": from}));
        }
        *cur = to;
        (from, to, subs, view)
    };
    let mut mine = Vec::new();
    view.forward(from + 1, |e| {
        if e.seq > to {
            return false;
        }
        if e.to.iter().any(|t| t == a) && visible(who, &subs, &e) {
            mine.push(e);
        }
        true
    })
    .map_err(|e| err("io_error", e.to_string()))?;
    let mut st = State::lock(shared);
    for m in &mine {
        st.append(shared, "receipt", a, |e| {
            e.room = m.room.clone();
            e.body = json!({"msg": m.id, "state": "presented"});
        })
        .map_err(io_err)?;
    }
    Ok(json!({"cursor": to}))
}
