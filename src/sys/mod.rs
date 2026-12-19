//! Operating-system layer: everything that differs between Windows, Linux and macOS lives here.
//! Same API on every platform: broker endpoint (`Listener`, `connect`, `Conn`), worker process
//! trees (`spawn_tree`, `Job`), process queries, random numbers, local time, install folders.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

use std::path::PathBuf;

/// File name of the executable on this platform.
pub fn exe_name(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

/// The user's home folder.
pub fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Per-user AgentMesh data folder (installed copy of the executable, plugin files).
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("AgentMesh"));
    }
    if cfg!(target_os = "macos") {
        return home().map(|h| h.join("Library/Application Support/AgentMesh"));
    }
    match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(d) => Some(PathBuf::from(d).join("agentmesh")),
        None => home().map(|h| h.join(".local/share/agentmesh")),
    }
}

pub fn random_hex(nbytes: usize) -> std::io::Result<String> {
    Ok(random_bytes(nbytes)?.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn random_values_differ() {
        let a = random_hex(16).unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, random_hex(16).unwrap());
    }

    #[test]
    fn endpoint_singleton_and_roundtrip() {
        let name = format!("agentmesh-test-{}", random_hex(8).unwrap());
        let mut server = Listener::bind(&name).unwrap();
        assert!(Listener::bind(&name).is_err(), "a second broker must not start");
        let n2 = name.clone();
        let t = std::thread::spawn(move || {
            let c = connect(&n2).unwrap();
            (&c).write_all(b"ping\n").unwrap();
            let mut line = String::new();
            BufReader::new(&c).read_line(&mut line).unwrap();
            line
        });
        let conn = server.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&conn).read_line(&mut line).unwrap();
        assert_eq!(line, "ping\n");
        (&conn).write_all(b"pong\n").unwrap();
        assert_eq!(t.join().unwrap(), "pong\n");
    }

    #[test]
    fn connect_without_broker_is_not_found() {
        let err = connect("agentmesh-test-does-not-exist").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn local_time_format() {
        assert_eq!(local_hms("garbage"), "garbage");
        assert_eq!(local_hms("2026-12-09T08:46:39Z").len(), 8);
    }

    #[test]
    fn this_process_is_alive_and_has_a_parent() {
        assert!(process_alive(std::process::id()));
        assert!(!ancestors(std::process::id(), 4).is_empty());
    }

    #[test]
    fn a_process_tree_is_terminated() {
        let mut cmd = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" });
        cmd.args(if cfg!(windows) { &["-n", "30", "127.0.0.1"][..] } else { &["30"][..] })
            .stdout(std::process::Stdio::null());
        let (mut child, job) = spawn_tree(&mut cmd).unwrap();
        assert!(!wait_process(&mut child, std::time::Duration::from_millis(100)));
        job.terminate();
        assert!(wait_process(&mut child, std::time::Duration::from_secs(5)));
    }
}
