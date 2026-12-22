//! Broker lifecycle: start (also detached), stop and status.

use super::{Args, Fail, user, user_only};
use crate::chat;
use crate::client::{Client, ClientError, Ident};
use crate::model;
use crate::repo::{self, Repo};
use crate::sys;
use serde_json::json;
use std::time::{Duration, Instant};

/// Start without the chat, for the MCP bridge: same checks as `start`.
pub(crate) fn start_detached(repo: &Repo) -> Result<u32, String> {
    repo::check_git_version(&repo.root)?;
    spawn_broker(repo).map_err(|f| f.message())
}

/// With `--json` it does not open the chat: it prints the pid and whether the broker was already running.
pub(super) fn start(repo: &Repo, a: &Args) -> Result<(), Fail> {
    repo::check_git_version(&repo.root)?;
    let (pid, already) = match Client::connect(repo, &Ident::User) {
        Ok(mut c) => (c.call(json!({"op": "status"}))?["pid"].as_u64().unwrap_or(0) as u32, true),
        Err(ClientError::Offline) => (spawn_broker(repo)?, false),
        Err(e) => return Err(e.into()),
    };
    if a.has("json") {
        println!(
            "{}",
            json!({"ok": true, "pid": pid, "already_running": already, "root": repo.root.display().to_string()})
        );
        return Ok(());
    }
    if already {
        println!("AgentMesh is already running (pid {pid})");
    } else {
        println!("AgentMesh started in the background (pid {pid}) for {}", repo.root.display());
    }
    if a.has("background") {
        println!("open the chat with `agentmesh chat`, stop with `agentmesh stop`");
        println!("Next: open any AI CLI here (once: agentmesh setup all) and ask it to split the work into tasks.");
        return Ok(());
    }
    chat::run(repo).map_err(Fail::Other)
}

fn spawn_broker(repo: &Repo) -> Result<u32, Fail> {
    std::fs::create_dir_all(&repo.dir).map_err(|e| Fail::Other(e.to_string()))?;
    let log_path = repo.dir.join("broker.log");
    let log = std::fs::File::create(&log_path).map_err(|e| Fail::Other(e.to_string()))?;
    let exe = std::env::current_exe().map_err(|e| Fail::Other(e.to_string()))?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("__broker")
        .current_dir(&repo.root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    sys::detach(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| Fail::Other(format!("broker start failed: {e}")))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match Client::connect(repo, &Ident::User) {
            Ok(mut c) => {
                let s = c.call(json!({"op": "status"}))?;
                return Ok(s["pid"].as_u64().unwrap_or(0) as u32);
            }
            Err(ClientError::Offline | ClientError::Io(_)) => {}
            Err(e) => return Err(e.into()),
        }
        if let Ok(Some(status)) = child.try_wait() {
            // Another concurrent `start` may have won the lock: in that case connect to it.
            if let Ok(mut c) = Client::connect(repo, &Ident::User) {
                let s = c.call(json!({"op": "status"}))?;
                return Ok(s["pid"].as_u64().unwrap_or(0) as u32);
            }
            let detail = std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(Fail::Other(format!("the broker exited immediately ({status}): {}", detail.trim())));
        }
        if Instant::now() >= deadline {
            return Err(Fail::Other(format!("the broker does not respond after 10 s; see {}", log_path.display())));
        }
        // Only during startup: short wait until the pipe exists.
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub(super) fn stop(repo: &Repo, a: &Args) -> Result<(), Fail> {
    if a.has("force") {
        user_only("stop --force")?;
    }
    let timeout_s = match a.get("timeout") {
        Some(t) => Some(
            model::parse_duration_s(t)
                .ok_or_else(|| Fail::Usage(format!("invalid --timeout: '{t}' (for example 90s, 10m, 1h)")))?,
        ),
        None => None,
    };
    let mut c = match Client::connect(repo, &Ident::User) {
        Ok(c) => c,
        Err(ClientError::Offline) => {
            if a.has("json") {
                println!("{}", json!({"ok": true, "was_running": false}));
            } else {
                println!("AgentMesh is not running");
            }
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    // (task, assignee) of the running tasks: drain waits for them, force blocks them.
    let mut running = vec![];
    if a.has("drain") || a.has("force") {
        let v = c.call(json!({"op": "status"}))?["tasks_running"].clone();
        for t in v.as_array().into_iter().flatten() {
            running
                .push((t["id"].as_str().unwrap_or("?").to_string(), t["assignee"].as_str().unwrap_or("?").to_string()));
        }
    }
    if a.has("drain") && !running.is_empty() {
        let waiting: Vec<String> = running.iter().map(|(t, who)| format!("{t} ({who})")).collect();
        println!("waiting for them to finish: {} (Ctrl+C cancels the drain)", waiting.join(", "));
    }
    let v = c.call(json!({"op": "stop", "drain": a.has("drain"), "force": a.has("force"), "timeout_s": timeout_s}))?;
    if a.has("json") {
        println!("{v}");
    } else {
        println!("AgentMesh stopped");
        for (t, who) in running.iter().filter(|_| a.has("force")) {
            println!("Blocked: {t} ({who}). After start: agentmesh task retry {t} --agent {who}");
        }
    }
    Ok(())
}

pub(super) fn status(repo: &Repo, as_json: bool) -> Result<(), Fail> {
    let v = user(repo)?.call(json!({"op": "status"}))?;
    if as_json {
        println!("{v}");
    } else {
        println!("{}", chat::status_line(&v));
    }
    Ok(())
}
