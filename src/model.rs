//! Pure AgentMesh logic: no I/O, only data and rules. The main tests live here.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

pub const PROTOCOL_VERSION: u32 = 1;
/// Limit of one frame (one NDJSON line) on pipes and on disk.
pub const MAX_FRAME: usize = 64 * 1024;
/// Limit of the text of a chat message.
pub const MAX_TEXT: usize = 32 * 1024;
/// Overall limit of an inbox response.
pub const MAX_RESPONSE: usize = 256 * 1024;
pub const MAX_HOPS: u32 = 6;
pub const MAX_FANOUT: usize = 5;
pub const USER: &str = "user";
pub const SYSTEM: &str = "system";
pub const GENERAL: &str = "general";

/// The only envelope: chat, task, receipt and system events all have this shape.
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

/// Agent ID: lowercase letters, digits and hyphens, 1-32 characters, not reserved.
pub fn validate_agent_id(id: &str) -> Result<(), String> {
    let ok_chars = id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let starts_ok = id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
    if id.is_empty() || id.len() > 32 || !ok_chars || !starts_ok || id.ends_with('-') {
        return Err(format!("invalid agent_id: '{id}' (use lowercase letters, digits and '-', for example claude-1)"));
    }
    if matches!(id, "user" | "system" | "all") {
        return Err(format!("reserved agent_id: '{id}'"));
    }
    Ok(())
}

/// Name of a role: same rules as the agent id, and different from agent ids and aliases,
/// so `@name` stays unambiguous.
pub fn validate_role(name: &str, agents: &[String]) -> Result<(), String> {
    validate_agent_id(name)
        .map_err(|_| format!("invalid role: '{name}' (use lowercase letters, digits and '-', for example tester)"))?;
    if agents.iter().any(|a| a == name || alias_of(a) == name) {
        return Err(format!("'{name}' is already an agent's id or alias: choose another name"));
    }
    Ok(())
}

/// Alias of an agent: the id without the trailing numeric suffix (`claude-1` -> `claude`).
pub fn alias_of(id: &str) -> &str {
    match id.rsplit_once('-') {
        Some((head, tail)) if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) => head,
        _ => id,
    }
}

/// Extracts `@name` mentions from the text, ignoring code spans between backticks
/// (Python decorators, npm scopes like `@types/node`) and email addresses.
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
                    "@{t}: unknown agent or role, or a role with no agents (see `agents`; to write a literal @ use backticks)"
                )
            }
            MentionError::Ambiguous(t, opts) => {
                write!(f, "@{t} is ambiguous, choose one of: {}", opts.join(", "))
            }
            MentionError::FanoutExceeded(n) => {
                write!(f, "too many recipients ({n}): the limit is {MAX_FANOUT}, mention agents by id instead")
            }
        }
    }
}

/// Turns mentions into recipients. `@all` = all `online` agents except the sender;
/// `@role` = the agents with that role (`roles`: agent, role pairs), after id and alias.
pub fn resolve_mentions(
    tokens: &[String],
    agents: &[String],
    online: &[String],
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
            for a in agents.iter().filter(|a| online.contains(a)) {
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

/// Hop of a new message: 0 if the user writes it or it replies to nothing,
/// otherwise the hop of the message it replies to + 1 (anti ping-pong between agents).
pub fn hop_for(from: &str, parent_hop: Option<u32>) -> u32 {
    if from == USER {
        return 0;
    }
    parent_hop.map_or(0, |h| h + 1)
}

/// An agent's subscription to a room: it receives the room's messages with seq > joined_seq.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Subscription {
    pub room: String,
    pub joined_seq: u64,
}

/// An agent's stream: the chat of its rooms (after the subscription) plus the messages,
/// system notices and task events addressed to it, never its own messages.
pub fn in_agent_stream(env: &Envelope, agent: &str, subs: &[Subscription]) -> bool {
    if env.from == agent || !matches!(env.kind.as_str(), "chat" | "system" | "task") {
        return false;
    }
    // Message stopped by the hop limit: it stays in the log for the user, never reaches agents.
    if env.body["suppressed_to"].as_array().is_some_and(|a| !a.is_empty()) {
        return false;
    }
    if env.to.iter().any(|t| t == agent) {
        return true;
    }
    // Public system and task events (broker start, other agents' tasks) are noise for a
    // model: an agent only gets the ones addressed to it.
    if env.kind != "chat" {
        return false;
    }
    match &env.room {
        Some(room) => subs.iter().any(|s| &s.room == room && env.seq > s.joined_seq),
        None => false,
    }
}

/// Duration such as `90`, `90s`, `10m`, `1h` (seconds if no unit).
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

/// 64-bit Fnv-1a: stable across Rust versions (unlike DefaultHasher).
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

/// Seconds since the epoch -> `YYYY-MM-DDTHH:MM:SSZ` (H. Hinnant's civil_from_days algorithm).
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

/// Days since 1970-01-01 of a civil date (inverse of `civil_from_days`).
#[cfg(any(unix, test))]
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// `YYYY-MM-DDTHH:MM:SSZ` -> (year, month, day, hour, minutes, seconds)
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
        assert_eq!(parse_mentions("@claude-1, look. @copilot-1: ok @claude-1"), vec!["claude-1", "copilot-1"]);
        assert_eq!(parse_mentions("hello @Copilot-1."), vec!["copilot-1"]);
    }

    #[test]
    fn mentions_ignore_code_and_email() {
        assert!(parse_mentions("write to mario@example.com").is_empty());
        assert!(parse_mentions("use `@types/node` and `@decorator`").is_empty());
        assert_eq!(parse_mentions("`@x` then @opencode-1"), vec!["opencode-1"]);
        assert!(parse_mentions("@ alone and @- and @_x").is_empty());
    }

    #[test]
    fn resolve_exact_alias_ambiguous_unknown() {
        let a = agents();
        let t = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(resolve_mentions(&t(&["claude-2"]), &a, &[], &[], "user").unwrap(), vec!["claude-2"]);
        assert_eq!(resolve_mentions(&t(&["copilot"]), &a, &[], &[], "user").unwrap(), vec!["copilot-1"]);
        assert_eq!(
            resolve_mentions(&t(&["claude"]), &a, &[], &[], "user"),
            Err(MentionError::Ambiguous("claude".into(), t(&["claude-1", "claude-2"])))
        );
        assert_eq!(
            resolve_mentions(&t(&["nobody"]), &a, &[], &[], "user"),
            Err(MentionError::Unknown("nobody".into()))
        );
    }

    #[test]
    fn resolve_all_excludes_sender_and_respects_fanout() {
        let a = agents();
        let to = resolve_mentions(&["all".to_string()], &a, &a, &[], "claude-1").unwrap();
        assert_eq!(to, vec!["claude-2", "copilot-1", "opencode-1"]);
        let many: Vec<String> = (1..=7).map(|i| format!("bot-{i}")).collect();
        let all = ["all".to_string()];
        assert_eq!(resolve_mentions(&all, &many, &many, &[], "user"), Err(MentionError::FanoutExceeded(7)));
    }

    #[test]
    fn resolve_all_only_online_agents() {
        let many: Vec<String> = (1..=7).map(|i| format!("bot-{i}")).collect();
        let online = vec!["bot-2".to_string(), "bot-5".to_string(), "user".to_string()];
        let to = resolve_mentions(&["all".to_string()], &many, &online, &[], "bot-5").unwrap();
        assert_eq!(to, vec!["bot-2"]);
        // Offline agents stay reachable by id.
        assert_eq!(resolve_mentions(&["bot-7".to_string()], &many, &online, &[], "user").unwrap(), vec!["bot-7"]);
    }

    #[test]
    fn resolve_role_mentions_after_ids_and_aliases() {
        let a = agents();
        let r = |p: &[(&str, &str)]| p.iter().map(|(x, y)| (x.to_string(), y.to_string())).collect::<Vec<_>>();
        let roles = r(&[("claude-1", "tester"), ("copilot-1", "tester"), ("claude-2", "review")]);
        let t = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(resolve_mentions(&t(&["tester"]), &a, &[], &roles, "claude-1").unwrap(), vec!["copilot-1"]);
        assert_eq!(
            resolve_mentions(&t(&["tester", "claude-2"]), &a, &[], &roles, "user").unwrap(),
            t(&["claude-1", "copilot-1", "claude-2"])
        );
        // A role nobody has is not a recipient.
        assert_eq!(
            resolve_mentions(&t(&["empty"]), &a, &[], &roles, "user"),
            Err(MentionError::Unknown("empty".into()))
        );
        // Only the sender has the role: no recipients, no error.
        assert!(resolve_mentions(&t(&["review"]), &a, &[], &roles, "claude-2").unwrap().is_empty());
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
        let to = resolve_mentions(&["user".to_string()], &agents(), &[], &[], "claude-1").unwrap();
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
        // before the subscription: excluded
        assert!(!in_agent_stream(&env(5, "chat", Some(GENERAL), "user", &[]), "claude-1", &subs));
        // after: included even if not addressed
        assert!(in_agent_stream(&env(11, "chat", Some(GENERAL), "user", &[]), "claude-1", &subs));
        // own messages never
        assert!(!in_agent_stream(&env(12, "chat", Some(GENERAL), "claude-1", &[]), "claude-1", &subs));
        // mention from a room not subscribed to: included
        assert!(in_agent_stream(&env(13, "chat", Some("task-7"), "copilot-1", &["claude-1"]), "claude-1", &subs));
        // room not subscribed to, no mention: excluded
        assert!(!in_agent_stream(&env(14, "chat", Some("task-7"), "user", &[]), "claude-1", &subs));
        // stopped by the hop limit: excluded even if public in the room
        let mut sup = env(16, "chat", Some(GENERAL), "copilot-1", &[]);
        sup.body = serde_json::json!({"text": "x", "suppressed_to": ["claude-1"]});
        assert!(!in_agent_stream(&sup, "claude-1", &subs));
        // public system excluded, addressed system included
        assert!(!in_agent_stream(&env(17, "system", Some(GENERAL), "system", &[]), "claude-1", &subs));
        assert!(in_agent_stream(&env(18, "system", Some(GENERAL), "system", &["claude-1"]), "claude-1", &subs));
        // task events: only if addressed
        assert!(!in_agent_stream(&env(19, "task", Some("task-1"), "user", &[]), "claude-1", &subs));
        assert!(in_agent_stream(&env(20, "task", Some("task-1"), "user", &["claude-1"]), "claude-1", &subs));
        // receipts and other kinds: excluded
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

    #[test]
    fn civil_days_roundtrip() {
        for days in [-1, 0, 59, 60, 11_016, 20_796, 29_220] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, i64::from(m), i64::from(d)), days);
        }
    }
}
