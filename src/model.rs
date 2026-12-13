//! Logica pura di AgentMesh: niente I/O, solo dati e regole. Qui vivono i test principali.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

pub const PROTOCOL_VERSION: u32 = 1;
/// Limite di un frame (una riga NDJSON) su pipe e su disco.
pub const MAX_FRAME: usize = 64 * 1024;
/// Limite del testo di un messaggio di chat.
pub const MAX_TEXT: usize = 32 * 1024;
/// Limite complessivo di una risposta di inbox.
pub const MAX_RESPONSE: usize = 256 * 1024;
pub const MAX_HOPS: u32 = 6;
pub const MAX_FANOUT: usize = 5;
pub const USER: &str = "user";
pub const SYSTEM: &str = "system";
pub const GENERAL: &str = "general";

/// L'unico envelope: chat, task, receipt ed eventi di sistema hanno questa forma.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Envelope {
    pub v: u32,
    pub seq: u64,
    pub id: String,
    pub ts: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<String>,
    pub from: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub hop: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_ref: Option<String>,
    #[serde(default)]
    pub body: Value,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

pub fn msg_id(seq: u64) -> String {
    format!("msg-{seq}")
}

/// `msg-42` -> 42
pub fn parse_msg_id(id: &str) -> Option<u64> {
    id.strip_prefix("msg-")?.parse().ok()
}

/// ID agente: minuscole, cifre e trattini, 1-32 caratteri, non riservato.
pub fn validate_agent_id(id: &str) -> Result<(), String> {
    let ok_chars = id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let starts_ok = id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
    if id.is_empty() || id.len() > 32 || !ok_chars || !starts_ok || id.ends_with('-') {
        return Err(format!("agent_id non valido: '{id}' (usa minuscole, cifre e '-', per esempio claude-1)"));
    }
    if matches!(id, "user" | "system" | "all") {
        return Err(format!("agent_id riservato: '{id}'"));
    }
    Ok(())
}

/// Nome di un ruolo: stesse regole dell'id agente e diverso da id e alias degli agenti,
/// così `@nome` resta non ambiguo.
pub fn validate_role(name: &str, agents: &[String]) -> Result<(), String> {
    validate_agent_id(name)
        .map_err(|_| format!("ruolo non valido: '{name}' (usa minuscole, cifre e '-', per esempio tester)"))?;
    if agents.iter().any(|a| a == name || alias_of(a) == name) {
        return Err(format!("'{name}' è già l'id o l'alias di un agente: scegli un altro nome"));
    }
    Ok(())
}

/// Alias di un agente: l'id senza il suffisso numerico finale (`claude-1` -> `claude`).
pub fn alias_of(id: &str) -> &str {
    match id.rsplit_once('-') {
        Some((head, tail)) if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) => head,
        _ => id,
    }
}

/// Estrae le menzioni `@nome` dal testo, ignorando gli span di codice tra backtick
/// (decoratori Python, scope npm come `@types/node`) e gli indirizzi email.
pub fn parse_mentions(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut in_code = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '`' {
            in_code = !in_code;
            i += 1;
            continue;
        }
        let prev_is_word = i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_');
        if c == '@' && !in_code && !prev_is_word {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '-' || chars[j] == '_') {
                j += 1;
            }
            let token: String = chars[i + 1..j].iter().collect();
            let token = token.trim_end_matches('-').to_ascii_lowercase();
            if token.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) && !out.contains(&token) {
                out.push(token);
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out
}

#[derive(Debug, PartialEq)]
pub enum MentionError {
    Unknown(String),
    Ambiguous(String, Vec<String>),
    FanoutExceeded(usize),
}

impl std::fmt::Display for MentionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MentionError::Unknown(t) => {
                write!(
                    f,
                    "@{t}: agente o ruolo inesistente o senza agenti (vedi `agents`; per scrivere una @ letterale usa i backtick)"
                )
            }
            MentionError::Ambiguous(t, opts) => {
                write!(f, "@{t} è ambiguo, scegli uno di: {}", opts.join(", "))
            }
            MentionError::FanoutExceeded(n) => {
                write!(f, "troppi destinatari ({n}): il limite è {MAX_FANOUT}")
            }
        }
    }
}

/// Trasforma le menzioni in destinatari. `@all` = tutti gli agenti tranne il mittente;
/// `@ruolo` = gli agenti con quel ruolo (`roles`: coppie agente, ruolo), dopo id e alias.
pub fn resolve_mentions(
    tokens: &[String],
    agents: &[String],
    roles: &[(String, String)],
    sender: &str,
) -> Result<Vec<String>, MentionError> {
    let mut to: Vec<String> = Vec::new();
    let push = |id: &str, to: &mut Vec<String>| {
        if id != sender && !to.iter().any(|x| x == id) {
            to.push(id.to_string());
        }
    };
    for t in tokens {
        if t == "all" {
            for a in agents {
                push(a, &mut to);
            }
        } else if t == USER {
            push(USER, &mut to);
        } else if agents.iter().any(|a| a == t) {
            push(t, &mut to);
        } else {
            let cands: Vec<String> = agents.iter().filter(|a| alias_of(a) == t).cloned().collect();
            match cands.len() {
                0 => {
                    let mut holders = roles.iter().filter(|(_, r)| r == t).peekable();
                    if holders.peek().is_none() {
                        return Err(MentionError::Unknown(t.clone()));
                    }
                    for (a, _) in holders {
                        push(a, &mut to);
                    }
                }
                1 => push(&cands[0], &mut to),
                _ => return Err(MentionError::Ambiguous(t.clone(), cands)),
            }
        }
    }
    let agent_count = to.iter().filter(|x| *x != USER).count();
    if agent_count > MAX_FANOUT {
        return Err(MentionError::FanoutExceeded(agent_count));
    }
    Ok(to)
}

/// Hop di un nuovo messaggio: 0 se lo scrive l'utente o non risponde a nulla,
/// altrimenti hop del messaggio a cui risponde + 1 (anti ping-pong tra agenti).
pub fn hop_for(from: &str, parent_hop: Option<u32>) -> u32 {
    if from == USER {
        return 0;
    }
    parent_hop.map_or(0, |h| h + 1)
}

/// Iscrizione di un agente a una stanza: riceve i messaggi della stanza con seq > joined_seq.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Subscription {
    pub room: String,
    pub joined_seq: u64,
}

/// Lo stream di un agente: la chat delle sue stanze (dopo l'iscrizione) più i messaggi, gli
/// avvisi di sistema e gli eventi dei task indirizzati a lui, mai i suoi stessi messaggi.
pub fn in_agent_stream(env: &Envelope, agent: &str, subs: &[Subscription]) -> bool {
    if env.from == agent || !matches!(env.kind.as_str(), "chat" | "system" | "task") {
        return false;
    }
    // Messaggio fermato dal limite di hop: resta nel log per l'utente, mai agli agenti.
    if env.body["suppressed_to"].as_array().is_some_and(|a| !a.is_empty()) {
        return false;
    }
    if env.to.iter().any(|t| t == agent) {
        return true;
    }
    // Eventi di sistema e dei task pubblici (avvio del broker, task altrui) sono rumore per un
    // modello: a un agente arrivano solo quelli indirizzati a lui.
    if env.kind != "chat" {
        return false;
    }
    match &env.room {
        Some(room) => subs.iter().any(|s| &s.room == room && env.seq > s.joined_seq),
        None => false,
    }
}

/// Durata come `90`, `90s`, `10m`, `1h` (secondi se senza unità).
pub fn parse_duration_s(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mult) = match s.char_indices().last()? {
        (i, 's') => (&s[..i], 1),
        (i, 'm') => (&s[..i], 60),
        (i, 'h') => (&s[..i], 3600),
        _ => (s, 1),
    };
    num.parse::<u64>().ok().filter(|n| *n > 0).and_then(|n| n.checked_mul(mult))
}

/// Fnv-1a a 64 bit: stabile tra versioni di Rust (a differenza di DefaultHasher).
pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn now_rfc3339() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format_rfc3339(secs)
}

/// Secondi dall'epoch -> `YYYY-MM-DDTHH:MM:SSZ` (algoritmo civil_from_days di H. Hinnant).
pub fn format_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, (rem % 3600) / 60, rem % 60)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `YYYY-MM-DDTHH:MM:SSZ` -> (anno, mese, giorno, ora, minuti, secondi)
pub fn parse_rfc3339(ts: &str) -> Option<(u16, u16, u16, u16, u16, u16)> {
    let b = ts.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| ts.get(r)?.parse::<u16>().ok();
    Some((n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agents() -> Vec<String> {
        ["claude-1", "claude-2", "copilot-1", "opencode-1"].iter().map(|s| s.to_string()).collect()
    }

    fn env(seq: u64, kind: &str, room: Option<&str>, from: &str, to: &[&str]) -> Envelope {
        Envelope {
            v: 1,
            seq,
            id: msg_id(seq),
            ts: "2026-12-09T08:00:00Z".into(),
            kind: kind.into(),
            room: room.map(String::from),
            from: from.into(),
            to: to.iter().map(|s| s.to_string()).collect(),
            reply_to: None,
            task: None,
            hop: 0,
            client_ref: None,
            body: Value::Null,
        }
    }

    #[test]
    fn mentions_basic_and_punctuation() {
        assert_eq!(parse_mentions("@claude-1, guarda. @copilot-1: ok @claude-1"), vec!["claude-1", "copilot-1"]);
        assert_eq!(parse_mentions("ciao @Copilot-1."), vec!["copilot-1"]);
    }

    #[test]
    fn mentions_ignore_code_and_email() {
        assert!(parse_mentions("scrivi a mario@example.com").is_empty());
        assert!(parse_mentions("usa `@types/node` e `@decorator`").is_empty());
        assert_eq!(parse_mentions("`@x` poi @opencode-1"), vec!["opencode-1"]);
        assert!(parse_mentions("@ da solo e @- e @_x").is_empty());
    }

    #[test]
    fn resolve_exact_alias_ambiguous_unknown() {
        let a = agents();
        let t = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(resolve_mentions(&t(&["claude-2"]), &a, &[], "user").unwrap(), vec!["claude-2"]);
        assert_eq!(resolve_mentions(&t(&["copilot"]), &a, &[], "user").unwrap(), vec!["copilot-1"]);
        assert_eq!(
            resolve_mentions(&t(&["claude"]), &a, &[], "user"),
            Err(MentionError::Ambiguous("claude".into(), t(&["claude-1", "claude-2"])))
        );
        assert_eq!(resolve_mentions(&t(&["nessuno"]), &a, &[], "user"), Err(MentionError::Unknown("nessuno".into())));
    }

    #[test]
    fn resolve_all_excludes_sender_and_respects_fanout() {
        let a = agents();
        let to = resolve_mentions(&["all".to_string()], &a, &[], "claude-1").unwrap();
        assert_eq!(to, vec!["claude-2", "copilot-1", "opencode-1"]);
        let many: Vec<String> = (1..=7).map(|i| format!("bot-{i}")).collect();
        assert_eq!(resolve_mentions(&["all".to_string()], &many, &[], "user"), Err(MentionError::FanoutExceeded(7)));
    }

    #[test]
    fn resolve_role_mentions_after_ids_and_aliases() {
        let a = agents();
        let r = |p: &[(&str, &str)]| p.iter().map(|(x, y)| (x.to_string(), y.to_string())).collect::<Vec<_>>();
        let roles = r(&[("claude-1", "tester"), ("copilot-1", "tester"), ("claude-2", "review")]);
        let t = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(resolve_mentions(&t(&["tester"]), &a, &roles, "claude-1").unwrap(), vec!["copilot-1"]);
        assert_eq!(
            resolve_mentions(&t(&["tester", "claude-2"]), &a, &roles, "user").unwrap(),
            t(&["claude-1", "copilot-1", "claude-2"])
        );
        // Un ruolo che nessuno ha non è un destinatario.
        assert_eq!(resolve_mentions(&t(&["vuoto"]), &a, &roles, "user"), Err(MentionError::Unknown("vuoto".into())));
        // Solo il mittente ha il ruolo: nessun destinatario, nessun errore.
        assert!(resolve_mentions(&t(&["review"]), &a, &roles, "claude-2").unwrap().is_empty());
    }

    #[test]
    fn role_names_never_shadow_agents() {
        let a = agents();
        assert!(validate_role("tester", &a).is_ok());
        assert!(validate_role("claude", &a).is_err());
        assert!(validate_role("copilot-1", &a).is_err());
        assert!(validate_role("all", &a).is_err());
        assert!(validate_role("Tester", &a).is_err());
    }

    #[test]
    fn resolve_user_mention() {
        let to = resolve_mentions(&["user".to_string()], &agents(), &[], "claude-1").unwrap();
        assert_eq!(to, vec!["user"]);
    }

    #[test]
    fn agent_id_validation() {
        assert!(validate_agent_id("claude-1").is_ok());
        assert!(validate_agent_id("Claude").is_err());
        assert!(validate_agent_id("all").is_err());
        assert!(validate_agent_id("-x").is_err());
        assert!(validate_agent_id("x-").is_err());
        assert!(validate_agent_id("").is_err());
    }

    #[test]
    fn alias_strips_numeric_suffix_only() {
        assert_eq!(alias_of("claude-1"), "claude");
        assert_eq!(alias_of("my-bot"), "my-bot");
        assert_eq!(alias_of("bot"), "bot");
    }

    #[test]
    fn hop_rules() {
        assert_eq!(hop_for("user", Some(5)), 0);
        assert_eq!(hop_for("claude-1", None), 0);
        assert_eq!(hop_for("claude-1", Some(2)), 3);
    }

    #[test]
    fn stream_rules() {
        let subs = vec![Subscription { room: GENERAL.into(), joined_seq: 10 }];
        // prima dell'iscrizione: escluso
        assert!(!in_agent_stream(&env(5, "chat", Some(GENERAL), "user", &[]), "claude-1", &subs));
        // dopo: incluso anche se non indirizzato
        assert!(in_agent_stream(&env(11, "chat", Some(GENERAL), "user", &[]), "claude-1", &subs));
        // i propri messaggi mai
        assert!(!in_agent_stream(&env(12, "chat", Some(GENERAL), "claude-1", &[]), "claude-1", &subs));
        // menzione da una stanza non iscritta: inclusa
        assert!(in_agent_stream(&env(13, "chat", Some("task-7"), "copilot-1", &["claude-1"]), "claude-1", &subs));
        // stanza non iscritta senza menzione: esclusa
        assert!(!in_agent_stream(&env(14, "chat", Some("task-7"), "user", &[]), "claude-1", &subs));
        // fermato dal limite di hop: escluso anche se pubblico nella stanza
        let mut sup = env(16, "chat", Some(GENERAL), "copilot-1", &[]);
        sup.body = serde_json::json!({"text": "x", "suppressed_to": ["claude-1"]});
        assert!(!in_agent_stream(&sup, "claude-1", &subs));
        // sistema pubblico escluso, sistema indirizzato incluso
        assert!(!in_agent_stream(&env(17, "system", Some(GENERAL), "system", &[]), "claude-1", &subs));
        assert!(in_agent_stream(&env(18, "system", Some(GENERAL), "system", &["claude-1"]), "claude-1", &subs));
        // eventi dei task: solo se indirizzati
        assert!(!in_agent_stream(&env(19, "task", Some("task-1"), "user", &[]), "claude-1", &subs));
        assert!(in_agent_stream(&env(20, "task", Some("task-1"), "user", &["claude-1"]), "claude-1", &subs));
        // receipt e altri kind: esclusi
        assert!(!in_agent_stream(&env(15, "receipt", None, "copilot-1", &["claude-1"]), "claude-1", &subs));
    }

    #[test]
    fn time_roundtrip() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(1_796_809_599), "2026-12-09T09:46:39Z");
        assert_eq!(parse_rfc3339("2026-12-09T09:46:39Z"), Some((2026, 12, 9, 9, 46, 39)));
        assert_eq!(parse_rfc3339("garbage"), None);
    }

    #[test]
    fn envelope_compact_serialization() {
        let e = env(1, "chat", Some(GENERAL), "user", &[]);
        let s = serde_json::to_string(&e).unwrap();
        assert!(!s.contains("\"to\"") && !s.contains("\"hop\"") && !s.contains("reply_to"));
        let back: Envelope = serde_json::from_str(&s).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration_s("90"), Some(90));
        assert_eq!(parse_duration_s("90s"), Some(90));
        assert_eq!(parse_duration_s("10m"), Some(600));
        assert_eq!(parse_duration_s("2h"), Some(7200));
        assert_eq!(parse_duration_s("0m"), None);
        assert_eq!(parse_duration_s("m"), None);
        assert_eq!(parse_duration_s("10x"), None);
    }

    #[test]
    fn fnv_is_stable() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn msg_id_roundtrip() {
        assert_eq!(parse_msg_id(&msg_id(42)), Some(42));
        assert_eq!(parse_msg_id("task-1"), None);
    }
}
