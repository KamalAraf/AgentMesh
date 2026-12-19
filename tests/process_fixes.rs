//! Regression tests for worker process supervision.

mod common;

use common::{TestRepo, commit_file, pid_alive};
use serde_json::Value;
use std::time::{Duration, Instant};

fn setup(name: &str, toml: &str) -> TestRepo {
    let r = TestRepo::new(name, true);
    commit_file(&r.dir, "src/a.rs", "a", "init src");
    std::fs::create_dir_all(r.dir.join(".agentmesh")).unwrap();
    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), toml).unwrap();
    r.start();
    r
}

fn state(r: &TestRepo, task: &str) -> Value {
    r.json(&["task", "show", task])["task"].clone()
}

fn wait_state(r: &TestRepo, task: &str, want: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let t = state(r, task);
        if t["state"] == want || Instant::now() > deadline {
            assert_eq!(t["state"], want, "{t}");
            return t;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn worker_pid(claim: &Value) -> String {
    let warning =
        claim["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).find(|w| w.contains("pid ")).unwrap();
    warning.split("pid ").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap().to_string()
}

fn wait_for_child_pid(path: &std::path::Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(pid) = std::fs::read_to_string(path) {
            let pid = pid.trim().to_string();
            if !pid.is_empty() {
                return pid;
            }
        }
        assert!(Instant::now() < deadline, "worker did not write child PID");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn timeout_and_cancel_kill_worker_job_descendants() {
    // A worker that starts a long-lived child, writes its pid and keeps running.
    let (worker, file, script) = if cfg!(windows) {
        (
            r#"["powershell", "-NoProfile", "-File", "child.ps1"]"#,
            "child.ps1",
            "$child = Start-Process ping -NoNewWindow -ArgumentList @('-n','60','127.0.0.1') -PassThru\n\
             Set-Content -Path child-pid.txt -Value $child.Id\n\
             Start-Sleep -Seconds 60\n",
        )
    } else {
        (r#"["sh", "child.sh"]"#, "child.sh", "sleep 60 &\necho $! > child-pid.txt\nsleep 60\n")
    };
    let r = setup(
        "job-tree",
        &format!("[agents.slow-1]\nworker = {worker}\ntimeout = \"15s\"\n\n[agents.slow-2]\nworker = {worker}\n"),
    );
    commit_file(&r.dir, file, script, "add persistent child worker");
    r.ok(&["add", "slow-1", "--provider", "x"]);
    r.ok(&["add", "slow-2", "--provider", "x"]);
    r.ok(&["task", "new", "Timeout", "--paths", "src"]);
    r.ok(&["task", "new", "Cancel", "--paths", "docs"]);

    let root_pid = worker_pid(&r.json(&["task", "claim", "task-1", "--agent", "slow-1"]));
    let child_pid = wait_for_child_pid(&r.worktree("task-1").join("child-pid.txt"));
    assert!(pid_alive(&root_pid), "worker root {root_pid} should be running");
    assert!(pid_alive(&child_pid), "worker descendant {child_pid} should be running");
    let t = wait_state(&r, "task-1", "blocked");
    assert!(t["reason"].as_str().unwrap().contains("timeout"), "{t}");
    assert!(!pid_alive(&root_pid), "worker root survived timeout");
    assert!(!pid_alive(&child_pid), "worker descendant survived timeout");

    let root_pid = worker_pid(&r.json(&["task", "claim", "task-2", "--agent", "slow-2"]));
    let child_pid = wait_for_child_pid(&r.worktree("task-2").join("child-pid.txt"));
    assert!(pid_alive(&root_pid), "worker root {root_pid} should be running");
    assert!(pid_alive(&child_pid), "worker descendant {child_pid} should be running");
    r.ok(&["task", "cancel", "task-2", "--yes"]);
    assert!(!pid_alive(&root_pid), "worker root survived cancellation");
    assert!(!pid_alive(&child_pid), "worker descendant survived cancellation");
    assert_eq!(state(&r, "task-2")["state"], "cancelled");
}

#[test]
fn prompt_write_failure_blocks_without_failover() {
    let r = setup(
        "prompt-write",
        "failover = [\"alpha\", \"beta\"]\n\
[agents.alpha-1]\nworker = [\"git\", \"quota-exceeded\"]\n\
[providers.beta]\nworker = [\"git\", \"commit\", \"--allow-empty\", \"-m\", \"feat: should not run\\n\\nAgentMesh-Agent: beta-1\"]\n",
    );
    r.ok(&["add", "alpha-1", "--provider", "alpha"]);
    r.ok(&["task", "new", "Exit before reading the prompt", "--paths", "src"]);
    let large = "x".repeat(30 * 1024);
    for _ in 0..3 {
        r.ok(&["say", &large]);
    }

    r.ok(&["task", "claim", "task-1", "--agent", "alpha-1"]);
    let t = wait_state(&r, "task-1", "blocked");
    assert_eq!(t["assignee"], "alpha-1", "{t}");
    assert!(t["reason"].as_str().unwrap().contains("failed to write worker prompt"), "{t}");
    let handoffs: Vec<_> = r.events().into_iter().filter(|e| e["body"]["action"] == "handoff").collect();
    assert!(handoffs.is_empty(), "a prompt write failure must not trigger failover: {handoffs:?}");
}
