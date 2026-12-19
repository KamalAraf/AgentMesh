//! Linux and macOS: Unix socket in a private per-user folder, process groups for worker trees,
//! /dev/urandom, localtime_r.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// One client connection to the broker.
pub type Conn = UnixStream;

/// Folder of the broker sockets: `$XDG_RUNTIME_DIR` (private by definition), otherwise a 0700
/// folder of this user under the temporary folder, refused if someone else could write to it.
fn socket_dir() -> io::Result<PathBuf> {
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(d));
    }
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let dir = std::env::temp_dir().join(format!("agentmesh-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let m = fs::symlink_metadata(&dir)?;
    if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!("{} is not a private folder of this user", dir.display())));
    }
    Ok(dir)
}

fn socket_path(name: &str) -> io::Result<PathBuf> {
    Ok(socket_dir()?.join(format!("{name}.sock")))
}

/// The broker's endpoint. The lock file held while it lives is the singleton lock; a socket left
/// by a broker that crashed is replaced.
pub struct Listener {
    listener: UnixListener,
    _lock: File,
}

impl Listener {
    pub fn bind(name: &str) -> io::Result<Listener> {
        let path = socket_path(name)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path.with_extension("lock"))?;
        lock.try_lock().map_err(|e| match e {
            fs::TryLockError::WouldBlock => io::Error::new(io::ErrorKind::AddrInUse, "another broker holds the lock"),
            fs::TryLockError::Error(e) => e,
        })?;
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(Listener { listener, _lock: lock })
    }

    pub fn accept(&mut self) -> io::Result<Conn> {
        self.listener.accept().map(|(conn, _)| conn)
    }
}

/// Connects to the broker. NotFound = no broker listening (also a socket left by a crashed one).
pub fn connect(name: &str) -> io::Result<Conn> {
    UnixStream::connect(socket_path(name)?).map_err(|e| match e.kind() {
        io::ErrorKind::ConnectionRefused => io::Error::new(io::ErrorKind::NotFound, e),
        _ => e,
    })
}

/// Socket writes are already handed to the peer: nothing to flush.
pub fn flush(_conn: &Conn) {}

pub fn hide_window(_cmd: &mut Command) {}

/// For the background broker: its own process group, so Ctrl+C in the terminal that ran
/// `start` does not reach it.
pub fn detach(cmd: &mut Command) {
    cmd.process_group(0);
}

/// A worker and all its descendants: the process group it leads.
pub struct Job {
    pgid: libc::pid_t,
}

/// Starts the program as leader of a new process group, so the whole tree can be terminated.
// shortcut: unlike a Windows Job Object, workers outlive a broker that crashes; add a reaper if that matters.
pub fn spawn_tree(cmd: &mut Command) -> io::Result<(Child, Job)> {
    let child = cmd.process_group(0).spawn()?;
    let pgid = child.id() as libc::pid_t;
    Ok((child, Job { pgid }))
}

impl Job {
    /// Terminates every process in the group. Called only while the leader is not yet reaped,
    /// so the group id cannot have been reused.
    pub fn terminate(&self) {
        // SAFETY: plain signal to our own process group.
        unsafe { libc::kill(-self.pgid, libc::SIGKILL) };
    }

    /// 1 while any process of the group is alive (an unreaped leader counts), else 0.
    pub fn active_processes(&self) -> io::Result<u32> {
        // SAFETY: signal 0 only checks that the group exists.
        if unsafe { libc::kill(-self.pgid, 0) } == 0 {
            return Ok(1);
        }
        let e = io::Error::last_os_error();
        // macOS answers EPERM when the group holds only zombies: our own group, so nothing is alive.
        if matches!(e.raw_os_error(), Some(libc::ESRCH | libc::EPERM)) { Ok(0) } else { Err(e) }
    }
}

/// Waits for a process to end, up to `timeout`; true if it has exited.
pub fn wait_process(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Err(_) => return false,
            Ok(None) if Instant::now() >= deadline => return false,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

pub fn random_bytes(n: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; n];
    File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf)
}

/// `2026-12-09T08:46:39Z` -> `09:46:39` in local time (daylight saving included).
pub fn local_hms(ts: &str) -> String {
    let Some((y, mo, d, h, mi, s)) = crate::model::parse_rfc3339(ts) else {
        return ts.to_string();
    };
    let days = crate::model::days_from_civil(i64::from(y), i64::from(mo), i64::from(d));
    let secs = days * 86_400 + i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(s);
    let t = secs as libc::time_t;
    // SAFETY: zeroed tm is a valid output buffer; localtime_r is the thread-safe variant.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return format!("{h:02}:{mi:02}:{s:02}");
    }
    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
}

/// ANSI colors only when the output is a terminal.
pub fn enable_ansi() -> bool {
    std::io::IsTerminal::is_terminal(&std::io::stdout())
}

/// Chain of ancestor processes of `pid`, from the parent upward (at most `depth`), from `ps`
/// (same flags on Linux and macOS). A reused pid can create apparent cycles: stop at the first repeat.
pub fn ancestors(pid: u32, depth: usize) -> Vec<u32> {
    let Ok(out) = Command::new("ps").args(["-A", "-o", "pid=", "-o", "ppid="]).output() else { return vec![] };
    let parent: std::collections::HashMap<u32, u32> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace().map(|n| n.parse::<u32>().ok());
            Some((it.next()??, it.next()??))
        })
        .collect();
    let mut chain = Vec::new();
    let mut cur = pid;
    while chain.len() < depth {
        match parent.get(&cur) {
            Some(&p) if p != 0 && p != pid && !chain.contains(&p) => {
                chain.push(p);
                cur = p;
            }
            _ => break,
        }
    }
    chain
}

/// true if the process exists (EPERM: it exists but belongs to someone else).
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks existence.
    let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
    alive || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Shell profiles are the user's: AgentMesh only says what to add.
pub fn add_to_user_path(dir: &str) -> io::Result<bool> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    if std::env::split_paths(&path).any(|p| p == std::path::Path::new(dir)) {
        return Ok(false);
    }
    Err(io::Error::other(format!(
        "add `export PATH=\"{dir}:$PATH\"` to your shell profile (AgentMesh does not edit it)"
    )))
}
