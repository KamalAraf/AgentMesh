//! Client del broker: richiesta/risposta NDJSON sulla named pipe.

use crate::model::MAX_FRAME;
use crate::repo::Repo;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};

#[derive(Debug)]
pub enum ClientError {
    /// Nessun broker in ascolto per questo repository.
    Offline,
    Io(String),
    /// Errore restituito dal broker: codice e messaggio leggibile.
    Api {
        code: String,
        message: String,
    },
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Offline => write!(
                f,
                "server_offline: AgentMesh non è in esecuzione per questo repository (avvialo con `AgentMesh.exe start`)"
            ),
            ClientError::Io(e) => write!(f, "errore di comunicazione con il broker: {e}"),
            ClientError::Api { code, message } => write!(f, "{code}: {message}"),
        }
    }
}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        ClientError::Io(e.to_string())
    }
}

/// Chi si presenta al broker.
#[derive(Clone)]
pub enum Ident {
    User,
    /// `session = true`: la connessione unica e duratura dell'agente (bridge MCP).
    Agent {
        id: String,
        token: String,
        session: bool,
    },
}

/// Legge una riga fino a `max` byte. `Ok(None)` = fine del flusso.
pub fn read_line_limited(r: &mut impl BufRead, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    loop {
        let avail = r.fill_buf()?;
        if avail.is_empty() {
            return Ok(if buf.is_empty() { None } else { Some(buf) });
        }
        if let Some(i) = avail.iter().position(|b| *b == b'\n') {
            buf.extend_from_slice(&avail[..i]);
            r.consume(i + 1);
            return Ok(Some(buf));
        }
        let n = avail.len();
        buf.extend_from_slice(avail);
        r.consume(n);
        if buf.len() > max {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "frame troppo grande"));
        }
    }
}

pub struct Client {
    r: BufReader<File>,
    pub hello: Value,
}

impl Client {
    pub fn connect(repo: &Repo, ident: &Ident) -> Result<Client, ClientError> {
        let file = crate::win::connect_pipe(&repo.pipe_name).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => ClientError::Offline,
            _ => ClientError::Io(e.to_string()),
        })?;
        let mut c = Client { r: BufReader::new(file), hello: Value::Null };
        let req = match ident {
            Ident::User => json!({"op": "hello", "pid": std::process::id()}),
            Ident::Agent { id, token, session } => json!({
                "op": "hello", "agent": id, "token": token, "session": session,
                "pid": std::process::id()
            }),
        };
        c.hello = c.call(req)?;
        Ok(c)
    }

    /// Invia una richiesta e attende la risposta (le righe vuote sono keepalive del broker).
    pub fn call(&mut self, req: Value) -> Result<Value, ClientError> {
        let mut line = serde_json::to_vec(&req).map_err(|e| ClientError::Io(e.to_string()))?;
        line.push(b'\n');
        self.r.get_ref().write_all(&line)?;
        loop {
            let Some(resp) = read_line_limited(&mut self.r, crate::model::MAX_RESPONSE + MAX_FRAME)? else {
                return Err(ClientError::Io("il broker ha chiuso la connessione".into()));
            };
            if resp.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let v: Value = serde_json::from_slice(&resp).map_err(|e| ClientError::Io(e.to_string()))?;
            if v["ok"] == Value::Bool(true) {
                return Ok(v);
            }
            return Err(ClientError::Api {
                code: v["error"].as_str().unwrap_or("error").to_string(),
                message: v["message"].as_str().unwrap_or("").to_string(),
            });
        }
    }
}

/// Token di un agente, letto da `.agentmesh/tokens.json` (mai dalla config del client MCP).
pub fn load_token(repo: &Repo, agent: &str) -> Result<String, String> {
    let data = std::fs::read_to_string(repo.tokens_path()).map_err(|_| {
        format!("nessun token per '{agent}': registralo con `AgentMesh.exe add {agent} --provider ...`")
    })?;
    let map: Value = serde_json::from_str(&data).map_err(|e| format!("tokens.json non valido: {e}"))?;
    map[agent]
        .as_str()
        .map(String::from)
        .ok_or_else(|| format!("agente '{agent}' non registrato: usa `AgentMesh.exe add {agent} --provider ...`"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limited_reader() {
        let data = b"abc\n\nlong-line-without-newline";
        let mut r = BufReader::with_capacity(4, &data[..]);
        assert_eq!(read_line_limited(&mut r, 100).unwrap(), Some(b"abc".to_vec()));
        assert_eq!(read_line_limited(&mut r, 100).unwrap(), Some(Vec::new()));
        assert_eq!(read_line_limited(&mut r, 100).unwrap(), Some(b"long-line-without-newline".to_vec()));
        assert_eq!(read_line_limited(&mut r, 100).unwrap(), None);
        let big = [b'x'; 50];
        let mut r = BufReader::with_capacity(8, &big[..]);
        assert!(read_line_limited(&mut r, 10).is_err());
    }
}
