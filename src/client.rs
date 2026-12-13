//! Broker client: NDJSON request/response over the named pipe.

use crate::model::MAX_FRAME;
use crate::repo::Repo;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};

#[derive(Debug)]
pub enum ClientError {
    /// No broker listening for this repository.
    Offline,
    Io(String),
    /// Error returned by the broker: code and readable message.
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
                "server_offline: AgentMesh is not running for this repository (start it with `agentmesh start`)"
            ),
            ClientError::Io(e) => write!(f, "communication error with the broker: {e}"),
            ClientError::Api { code, message } => write!(f, "{code}: {message}"),
        }
    }
}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        ClientError::Io(e.to_string())
    }
}

/// Who introduces themselves to the broker.
#[derive(Clone)]
pub enum Ident {
    User,
    /// `session = true`: the agent's single long-lived connection (MCP bridge).
    Agent {
        id: String,
        token: String,
        session: bool,
    },
}

/// Reads a line up to `max` bytes. `Ok(None)` = end of stream.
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
            return if buf.len() > max { Err(too_large()) } else { Ok(Some(buf)) };
        }
        let n = avail.len();
        buf.extend_from_slice(avail);
        r.consume(n);
        if buf.len() > max {
            return Err(too_large());
        }
    }
}

fn too_large() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "frame too large")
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

    /// Sends a request and waits for the response (empty lines are broker keepalives).
    pub fn call(&mut self, req: Value) -> Result<Value, ClientError> {
        let mut line = serde_json::to_vec(&req).map_err(|e| ClientError::Io(e.to_string()))?;
        line.push(b'\n');
        self.r.get_ref().write_all(&line)?;
        loop {
            let Some(resp) = read_line_limited(&mut self.r, crate::model::MAX_RESPONSE + MAX_FRAME)? else {
                return Err(ClientError::Io("the broker closed the connection".into()));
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

/// Token of an agent, read from `.agentmesh/tokens.json` (never from the MCP client config).
pub fn load_token(repo: &Repo, agent: &str) -> Result<String, String> {
    let data = std::fs::read_to_string(repo.tokens_path())
        .map_err(|_| format!("no token for '{agent}': register it with `agentmesh add {agent} --provider ...`"))?;
    let map: Value = serde_json::from_str(&data).map_err(|e| format!("tokens.json is invalid: {e}"))?;
    map[agent]
        .as_str()
        .map(String::from)
        .ok_or_else(|| format!("agent '{agent}' is not registered: use `agentmesh add {agent} --provider ...`"))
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
        // the limit holds also when the newline is in the buffer
        let mut r = BufReader::with_capacity(64, &b"0123456789abc\nok\n"[..]);
        assert!(read_line_limited(&mut r, 10).is_err());
        assert_eq!(read_line_limited(&mut r, 10).unwrap(), Some(b"ok".to_vec()));
    }
}
