//! Ruoli degli agenti: un tag per agente e un file `.agentmesh/roles/<nome>.md` facoltativo
//! con regole e memoria. Il broker tiene solo il nome; i file si leggono a richiesta, fuori dal lock.

use super::{ApiError, Res, Shared, State, Who, err, io_err};
use crate::model::{self, GENERAL, MAX_TEXT, USER};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Limite di una riga di memoria.
const MAX_NOTE: usize = 2000;
/// Quanto si legge di ogni file per la descrizione in `list`.
const HEAD: u64 = 4096;

pub(super) fn handle(shared: &Shared, who: &Who, req: &Value) -> Res {
    match req["action"].as_str().unwrap_or("") {
        "list" => list(shared),
        "show" => show(shared, who, req),
        "set" => set(shared, who, req),
        "note" => note(shared, who, req),
        "add" | "rm" if !matches!(who, Who::User) => Err(err("forbidden", "creare e togliere ruoli è dell'utente")),
        "add" => add(shared, req),
        "rm" => rm(shared, req),
        a => Err(err("bad_action", format!("azione sconosciuta: '{a}' (list, show, set, note, add, rm)"))),
    }
}

fn dir(shared: &Shared) -> PathBuf {
    shared.repo.dir.join("roles")
}

fn path(shared: &Shared, name: &str) -> PathBuf {
    dir(shared).join(format!("{name}.md"))
}

/// Esiste un ruolo con questo nome? (per la registrazione degli agenti)
pub(super) fn exists(shared: &Shared, name: &str) -> bool {
    model::validate_agent_id(name).is_ok() && path(shared, name).is_file()
}

/// Il nome passato deve essere un nome di ruolo valido: niente path traversal nel file.
fn named<'a>(req: &'a Value, field: &str) -> Result<Option<&'a str>, ApiError> {
    match req[field].as_str().filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(n) => model::validate_agent_id(n)
            .map(|_| Some(n))
            .map_err(|_| err("bad_role", format!("ruolo non valido: '{n}'"))),
    }
}

/// Il ruolo richiesto, o quello di chi chiama.
fn target(shared: &Shared, who: &Who, req: &Value) -> Result<String, ApiError> {
    if let Some(n) = named(req, "name")? {
        return Ok(n.to_string());
    }
    let own = match who {
        Who::Agent(a) => State::lock(shared).agents.get(a).and_then(|x| x.role.clone()),
        Who::User => None,
    };
    own.ok_or_else(|| err("no_role", "nessun ruolo indicato e chi chiama non ne ha uno"))
}

pub(super) fn holders(st: &State, name: &str) -> Vec<String> {
    st.roles().into_iter().filter(|(_, r)| r == name).map(|(a, _)| a).collect()
}

fn list(shared: &Shared) -> Res {
    let assigned = State::lock(shared).roles();
    let mut roles: Vec<(String, Value)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir(shared)) {
        for e in entries.flatten() {
            let p = e.path();
            let Some(name) =
                p.file_stem().and_then(|s| s.to_str()).filter(|_| p.extension().is_some_and(|x| x == "md"))
            else {
                continue;
            };
            if model::validate_agent_id(name).is_ok() {
                roles.push((name.to_string(), json!({"name": name, "description": description(&p)})));
            }
        }
    }
    // Ruoli assegnati il cui file non c'è più (cancellato a mano).
    for (_, r) in &assigned {
        if !roles.iter().any(|(n, _)| n == r) {
            roles.push((r.clone(), json!({"name": r, "description": "", "missing": true})));
        }
    }
    roles.sort_by(|a, b| a.0.cmp(&b.0));
    let roles: Vec<Value> = roles
        .into_iter()
        .map(|(name, mut v)| {
            v["agents"] = json!(assigned.iter().filter(|(_, r)| *r == name).map(|(a, _)| a).collect::<Vec<_>>());
            v
        })
        .collect();
    Ok(json!({"roles": roles}))
}

/// Prima riga di testo del file che non sia un titolo o un commento.
fn description(p: &Path) -> String {
    let mut raw = Vec::new();
    if let Ok(f) = std::fs::File::open(p) {
        let _ = f.take(HEAD + 1).read_to_end(&mut raw);
    }
    let cut = raw.len() > HEAD as usize;
    raw.truncate(HEAD as usize);
    // Se il limite ha tagliato il file, l'ultimo carattere può essere a metà: quei byte si scartano.
    // Ogni altro byte invalido (file non UTF-8) diventa U+FFFD.
    let mut head = String::new();
    let mut chunks = raw.utf8_chunks().peekable();
    while let Some(c) = chunks.next() {
        head.push_str(c.valid());
        if !c.invalid().is_empty() && (chunks.peek().is_some() || !cut) {
            head.push(char::REPLACEMENT_CHARACTER);
        }
    }
    let line = head.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("<!--"));
    line.unwrap_or("").chars().take(120).collect()
}

/// Taglia a `max` byte senza spezzare un carattere UTF-8.
fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn add(shared: &Shared, req: &Value) -> Res {
    let name = req["name"].as_str().unwrap_or("");
    let desc = req["description"]
        .as_str()
        .map(|d| clean(d, MAX_NOTE).chars().take(200).collect::<String>())
        .filter(|d| !d.is_empty());
    let p = path(shared, name);
    let text = format!(
        "# Ruolo: {name}\n\n{}\n\n## Regole\n<!-- Facoltativo: come lavora chi ha questo ruolo. -->\n\n\
## Memoria\n<!-- Facoltativo: note aggiunte con `mesh_role note` / `agentmesh role note`. -->\n",
        desc.as_deref().unwrap_or("(nessuna descrizione)")
    );
    {
        // Validazione e creazione sotto il lock con cui `register` controlla i ruoli: un agente
        // non può nascere con lo stesso nome nel mezzo. Sono pochi syscall su un file piccolo.
        let st = State::lock(shared);
        model::validate_role(name, &st.agent_ids()).map_err(|m| err("bad_role", m))?;
        std::fs::create_dir_all(dir(shared)).map_err(|e| fs_err(&dir(shared), e))?;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                err("role_exists", format!("il ruolo '{name}' esiste già ({})", p.display()))
            } else {
                fs_err(&p, e)
            }
        })?;
        f.write_all(text.as_bytes()).map_err(|e| fs_err(&p, e))?;
        drop(st);
    }
    // Il primo ruolo di un progetto con il vecchio blocco: i ruoli vanno condivisi con git.
    let gitignore = crate::repo::version_roles(&shared.repo).map_err(|m| err("io_error", m))?;
    Ok(json!({"name": name, "path": p.display().to_string(), "gitignore_updated": gitignore}))
}

fn show(shared: &Shared, who: &Who, req: &Value) -> Res {
    let name = target(shared, who, req)?;
    let p = path(shared, &name);
    let mut raw = Vec::new();
    match std::fs::File::open(&p).and_then(|f| f.take(MAX_TEXT as u64 + 1).read_to_end(&mut raw)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(err(
                "unknown_role",
                format!("il ruolo '{name}' non esiste (crealo con `agentmesh role add {name}`)"),
            ));
        }
        Err(e) => return Err(fs_err(&p, e)),
        Ok(_) => {}
    }
    let truncated = raw.len() > MAX_TEXT;
    let text = String::from_utf8_lossy(&raw);
    let text = truncate(&text, MAX_TEXT).to_string();
    let agents = holders(&State::lock(shared), &name);
    Ok(json!({"name": name, "path": p.display().to_string(), "text": text, "agents": agents, "truncated": truncated}))
}

fn set(shared: &Shared, who: &Who, req: &Value) -> Res {
    let agent = match (who, req["agent"].as_str().filter(|s| !s.is_empty())) {
        (Who::Agent(me), Some(a)) if a != me => {
            return Err(err("forbidden", "un agente può cambiare solo il proprio ruolo"));
        }
        (Who::Agent(me), _) => me.clone(),
        (Who::User, Some(a)) => a.to_string(),
        (Who::User, None) => return Err(err("bad_request", "indica l'agente")),
    };
    let role = named(req, "name")?.map(String::from);
    // Controllo del file sotto il lock: `rm` cancella sotto lo stesso lock, quindi un set
    // concorrente non può assegnare un ruolo appena tolto. È una sola stat.
    let mut st = State::lock(shared);
    if let Some(r) = &role
        && !path(shared, r).is_file()
    {
        return Err(err("unknown_role", format!("il ruolo '{r}' non esiste (crealo con `agentmesh role add {r}`)")));
    }
    let current =
        st.agents.get(&agent).ok_or_else(|| err("unknown_agent", format!("agente '{agent}' non registrato")))?;
    if current.role == role {
        return Ok(json!({"agent": agent, "role": role}));
    }
    record(&mut st, shared, who.name(), &agent, role.as_deref())?;
    Ok(json!({"agent": agent, "role": role}))
}

pub(super) fn record(
    st: &mut State,
    shared: &Shared,
    from: &str,
    agent: &str,
    role: Option<&str>,
) -> Result<(), ApiError> {
    st.append(shared, "agent", from, |e| {
        e.room = Some(GENERAL.into());
        e.body = json!({"action": "role", "agent": agent, "role": role});
    })
    .map_err(io_err)?;
    Ok(())
}

fn note(shared: &Shared, who: &Who, req: &Value) -> Res {
    let name = target(shared, who, req)?;
    if let Who::Agent(a) = who
        && !holders(&State::lock(shared), &name).iter().any(|h| h == a)
    {
        return Err(err("forbidden", format!("puoi scrivere solo nella memoria del tuo ruolo, non di '{name}'")));
    }
    let text = clean(req["text"].as_str().unwrap_or(""), MAX_NOTE);
    if text.is_empty() {
        return Err(err("empty_text", "nota vuota"));
    }
    let p = path(shared, &name);
    let mut f = std::fs::OpenOptions::new().read(true).append(true).open(&p).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            err("unknown_role", format!("il ruolo '{name}' non esiste"))
        } else {
            fs_err(&p, e)
        }
    })?;
    // Un file modificato a mano può non finire con un a capo: la nota resta una riga sua.
    let sep = if ends_with_newline(&mut f).map_err(|e| fs_err(&p, e))? { "" } else { "\n" };
    let date = &model::now_rfc3339()[..10];
    f.write_all(format!("{sep}- {date} {}: {text}\n", who.name()).as_bytes()).map_err(|e| fs_err(&p, e))?;
    Ok(json!({"name": name, "path": p.display().to_string()}))
}

fn rm(shared: &Shared, req: &Value) -> Res {
    let name = named(req, "name")?.ok_or_else(|| err("bad_request", "indica il ruolo"))?.to_string();
    let p = path(shared, &name);
    let mut st = State::lock(shared);
    let cleared = holders(&st, &name);
    if cleared.is_empty() && !p.exists() {
        return Err(err("unknown_role", format!("il ruolo '{name}' non esiste")));
    }
    for a in &cleared {
        record(&mut st, shared, USER, a, None)?;
    }
    match std::fs::remove_file(&p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(fs_err(&p, e)),
        _ => {}
    }
    Ok(json!({"name": name, "cleared": cleared}))
}

/// Il file è vuoto o finisce con `\n`? Legge solo l'ultimo byte.
fn ends_with_newline(f: &mut std::fs::File) -> std::io::Result<bool> {
    use std::io::{Seek, SeekFrom};
    if f.metadata()?.len() == 0 {
        return Ok(true);
    }
    f.seek(SeekFrom::End(-1))?;
    let mut last = [0u8];
    f.read_exact(&mut last)?;
    Ok(last[0] == b'\n')
}

fn fs_err(p: &Path, e: std::io::Error) -> ApiError {
    err("io_error", format!("{}: {e}", p.display()))
}

/// Una riga sola: newline e caratteri di controllo diventano spazi, al massimo `max` byte.
fn clean(s: &str, max: usize) -> String {
    let one: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    truncate(one.trim(), max).trim_end().to_string()
}
