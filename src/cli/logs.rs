//! `logs <task> [--follow]`: the headless worker log of the task's newest run, read from
//! .agentmesh/logs (no broker needed). Older runs are only listed: the newest one is what matters.

use super::{Args, Fail};
use crate::repo::Repo;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Worker logs of the task (`<task>-<run>.log` on the hub, `<task>-<agent>.log` on a node), newest first.
fn logs_of(repo: &Repo, id: &str) -> Vec<PathBuf> {
    let prefix = format!("{id}-");
    let mut logs: Vec<_> = std::fs::read_dir(repo.dir.join("logs"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".log")))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    logs.sort();
    logs.into_iter().rev().map(|(_, p)| p).collect()
}

pub(super) fn run(repo: &Repo, a: &Args) -> Result<(), Fail> {
    let raw = a.pos.first().ok_or_else(|| Fail::Usage("logs: give the task (task-N)".into()))?;
    let id = crate::task::parse_task_id(raw)
        .map(crate::task::task_id)
        .ok_or_else(|| Fail::Usage(format!("logs: invalid task id '{raw}'")))?;
    let logs = logs_of(repo, &id);
    let Some(mut path) = logs.first().cloned() else {
        return Err(Fail::Other(format!(
            "no worker log for {id} here; a helper on a node writes .agentmesh/logs/{id}-<agent>.log there"
        )));
    };
    if logs.len() > 1 {
        let older: Vec<String> = logs[1..].iter().map(|p| p.display().to_string()).collect();
        eprintln!("older runs: {}", older.join(" "));
    }
    eprintln!("== {}", path.display());
    let mut pos = print_from(&path, 0)?;
    while a.has("follow") {
        std::thread::sleep(Duration::from_millis(500));
        // A retry starts a new log: follow that one.
        if let Some(newer) = logs_of(repo, &id).into_iter().next().filter(|n| *n != path) {
            (path, pos) = (newer, 0);
            eprintln!("== {}", path.display());
        }
        pos = print_from(&path, pos)?;
    }
    Ok(())
}

/// Prints the file from byte `pos`; returns the new end.
fn print_from(path: &Path, pos: u64) -> Result<u64, Fail> {
    let fail = |e: std::io::Error| Fail::Other(format!("{}: {e}", path.display()));
    let mut f = File::open(path).map_err(fail)?;
    f.seek(SeekFrom::Start(pos)).map_err(fail)?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).map_err(fail)?;
    let mut out = std::io::stdout().lock();
    out.write_all(&buf).and_then(|_| out.flush()).map_err(fail)?;
    Ok(pos + buf.len() as u64)
}
