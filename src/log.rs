//! events.jsonl: log append-only, unica fonte di verità. Indice sparso per leggere da un seq
//! senza tenere lo storico in RAM.

use crate::model::{Envelope, MAX_FRAME};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Un offset nell'indice ogni STRIDE eventi.
const STRIDE: u64 = 256;

pub struct EventLog {
    path: PathBuf,
    file: File,
    len: u64,
    /// index[k] = offset in byte dell'evento con seq k*STRIDE+1
    index: Vec<u64>,
    last_seq: u64,
}

/// Fotografia leggera del log, per leggere senza tenere il lock del broker.
#[derive(Clone)]
pub struct LogView {
    path: PathBuf,
    index: Vec<u64>,
    last_seq: u64,
}

impl EventLog {
    /// Apre (o crea) il log, ripara un'ultima riga troncata e chiama `visit` su ogni evento.
    pub fn open(path: &Path, mut visit: impl FnMut(&Envelope)) -> io::Result<EventLog> {
        // read+write e non append: su Windows un handle in append non può troncare (set_len).
        // Si scrive sempre a fine file con seek: c'è un solo scrittore, il broker singleton.
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let mut reader = BufReader::new(File::open(path)?);
        let mut index = Vec::new();
        let mut last_seq = 0u64;
        let mut offset = 0u64;
        let mut line = Vec::new();
        let mut line_no = 0u64;
        loop {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)? as u64;
            if n == 0 {
                break;
            }
            line_no += 1;
            let complete = line.last() == Some(&b'\n');
            let parsed: Option<Envelope> = if complete {
                serde_json::from_slice(&line).ok()
            } else {
                None
            };
            let Some(env) = parsed else {
                // Solo l'ultima riga può essere rotta (crash a metà scrittura): la si scarta.
                let mut rest = [0u8; 1];
                let at_end = !complete || io::Read::read(&mut reader, &mut rest)? == 0;
                if at_end {
                    file.set_len(offset)?;
                    break;
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "{}: riga {line_no} corrotta in mezzo al log; nessun dato viene scartato, \
                         correggi o sposta il file prima di riavviare",
                        path.display()
                    ),
                ));
            };
            if env.seq != last_seq + 1 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "{}: riga {line_no} ha seq {} invece di {}",
                        path.display(),
                        env.seq,
                        last_seq + 1
                    ),
                ));
            }
            if (env.seq - 1) % STRIDE == 0 {
                index.push(offset);
            }
            visit(&env);
            last_seq = env.seq;
            offset += n;
        }
        Ok(EventLog { path: path.to_path_buf(), file, len: offset, index, last_seq })
    }

    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// Aggiunge un evento: una sola write della riga intera, poi flush.
    pub fn append(&mut self, env: &Envelope) -> io::Result<()> {
        assert_eq!(env.seq, self.last_seq + 1, "seq non consecutivo");
        let mut line = serde_json::to_vec(env).map_err(io::Error::other)?;
        line.push(b'\n');
        if line.len() > MAX_FRAME * 2 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "evento troppo grande"));
        }
        self.file.seek(SeekFrom::Start(self.len))?;
        self.file.write_all(&line)?;
        self.file.flush()?;
        if (env.seq - 1) % STRIDE == 0 {
            self.index.push(self.len);
        }
        self.len += line.len() as u64;
        self.last_seq = env.seq;
        Ok(())
    }

    /// fsync: per gli eventi che non si possono perdere nemmeno con un crash del sistema.
    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    pub fn view(&self) -> LogView {
        LogView { path: self.path.clone(), index: self.index.clone(), last_seq: self.last_seq }
    }
}

impl LogView {
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    fn chunk_offset(&self, seq: u64) -> u64 {
        let k = (seq.max(1) - 1) / STRIDE;
        self.index.get(k as usize).copied().unwrap_or(0)
    }

    /// Chiama `f` sugli eventi con seq in [from, last_seq] in ordine; si ferma se `f` restituisce false.
    pub fn forward(&self, from: u64, mut f: impl FnMut(Envelope) -> bool) -> io::Result<()> {
        if from > self.last_seq {
            return Ok(());
        }
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.chunk_offset(from)))?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 || line.last() != Some(&b'\n') {
                return Ok(());
            }
            let env: Envelope = serde_json::from_slice(&line).map_err(io::Error::other)?;
            if env.seq > self.last_seq {
                return Ok(());
            }
            if env.seq >= from && !f(env) {
                return Ok(());
            }
        }
    }

    /// Gli ultimi `limit` eventi con seq < before che soddisfano `keep`, in ordine crescente.
    pub fn backward(
        &self,
        before: u64,
        limit: usize,
        keep: impl Fn(&Envelope) -> bool,
    ) -> io::Result<Vec<Envelope>> {
        let mut out: Vec<Envelope> = Vec::new();
        let end = before.min(self.last_seq + 1);
        if end <= 1 || limit == 0 {
            return Ok(out);
        }
        // Si legge a ritroso un blocco di STRIDE eventi alla volta.
        let mut chunk_end = end; // esclusivo
        while chunk_end > 1 && out.len() < limit {
            let chunk_start = ((chunk_end - 2) / STRIDE) * STRIDE + 1;
            let mut chunk: Vec<Envelope> = Vec::new();
            self.forward(chunk_start, |e| {
                if e.seq >= chunk_end {
                    return false;
                }
                if keep(&e) {
                    chunk.push(e);
                }
                true
            })?;
            chunk.append(&mut out);
            out = chunk;
            chunk_end = chunk_start;
        }
        if out.len() > limit {
            out.drain(..out.len() - limit);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("agentmesh-logtest-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("events.jsonl")
    }

    fn ev(seq: u64, room: &str) -> Envelope {
        Envelope {
            v: 1,
            seq,
            id: crate::model::msg_id(seq),
            ts: "2026-12-09T08:00:00Z".into(),
            kind: "chat".into(),
            room: Some(room.into()),
            from: "user".into(),
            to: vec![],
            reply_to: None,
            task: None,
            hop: 0,
            client_ref: None,
            body: json!({"text": format!("m{seq}")}),
        }
    }

    fn fill(path: &Path, n: u64) {
        let mut log = EventLog::open(path, |_| {}).unwrap();
        for s in 1..=n {
            log.append(&ev(s, if s % 3 == 0 { "task-1" } else { "general" })).unwrap();
        }
    }

    #[test]
    fn append_reopen_and_visit() {
        let p = tmp("reopen");
        fill(&p, 10);
        let mut seen = 0;
        let log = EventLog::open(&p, |_| seen += 1).unwrap();
        assert_eq!(seen, 10);
        assert_eq!(log.last_seq(), 10);
    }

    #[test]
    fn truncated_tail_is_dropped() {
        let p = tmp("tail");
        fill(&p, 5);
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"{\"v\":1,\"seq\":6,\"id\":\"msg-6\"").unwrap();
        drop(f);
        let mut log = EventLog::open(&p, |_| {}).unwrap();
        assert_eq!(log.last_seq(), 5);
        log.append(&ev(6, "general")).unwrap();
        drop(log);
        assert_eq!(EventLog::open(&p, |_| {}).unwrap().last_seq(), 6);
    }

    #[test]
    fn broken_complete_last_line_is_dropped_but_middle_is_error() {
        let p = tmp("middle");
        fill(&p, 3);
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"non json\n").unwrap();
        drop(f);
        assert_eq!(EventLog::open(&p, |_| {}).unwrap().last_seq(), 3);

        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"non json\n").unwrap();
        let good = serde_json::to_string(&ev(4, "general")).unwrap();
        f.write_all(format!("{good}\n").as_bytes()).unwrap();
        drop(f);
        assert!(EventLog::open(&p, |_| {}).is_err());
    }

    #[test]
    fn forward_across_strides() {
        let p = tmp("forward");
        fill(&p, 700);
        let log = EventLog::open(&p, |_| {}).unwrap();
        let view = log.view();
        let mut got = Vec::new();
        view.forward(500, |e| {
            got.push(e.seq);
            got.len() < 5
        })
        .unwrap();
        assert_eq!(got, vec![500, 501, 502, 503, 504]);
        let mut count = 0;
        view.forward(1, |_| {
            count += 1;
            true
        })
        .unwrap();
        assert_eq!(count, 700);
        let mut none = 0;
        view.forward(701, |_| {
            none += 1;
            true
        })
        .unwrap();
        assert_eq!(none, 0);
    }

    #[test]
    fn view_ignores_events_appended_after_snapshot() {
        let p = tmp("snapshot");
        fill(&p, 3);
        let mut log = EventLog::open(&p, |_| {}).unwrap();
        let view = log.view();
        log.append(&ev(4, "general")).unwrap();
        let mut seen = Vec::new();
        view.forward(1, |e| {
            seen.push(e.seq);
            true
        })
        .unwrap();
        assert_eq!(seen, vec![1, 2, 3]);
    }

    #[test]
    fn backward_with_filter_across_strides() {
        let p = tmp("backward");
        fill(&p, 700);
        let view = EventLog::open(&p, |_| {}).unwrap().view();
        // task-1 = multipli di 3; gli ultimi 4 prima di 600: 588, 591, 594, 597
        let got: Vec<u64> = view
            .backward(600, 4, |e| e.room.as_deref() == Some("task-1"))
            .unwrap()
            .iter()
            .map(|e| e.seq)
            .collect();
        assert_eq!(got, vec![588, 591, 594, 597]);
        // più di un blocco: 300 messaggi di general prima di 700
        let many = view.backward(700, 300, |e| e.room.as_deref() == Some("general")).unwrap();
        assert_eq!(many.len(), 300);
        assert!(many.windows(2).all(|w| w[0].seq < w[1].seq));
        assert_eq!(many.last().unwrap().seq, 698);
        assert!(view.backward(1, 10, |_| true).unwrap().is_empty());
    }
}
