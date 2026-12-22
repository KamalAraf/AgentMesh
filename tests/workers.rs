//! Integration tests for headless workers (phase 5). Workers are real executables, without a shell:
//! `git hash-object --stdin -w` stores the stdin it receives, `git commit` simulates finished work,
//! `sleep_worker` a worker that never ends.

mod common;

use common::{TestRepo, commit_file, git, pid_alive, sleep_worker};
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

/// Waits for the task to reach `want` (workers run in the background).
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

/// Text of the chat messages published in the task thread.
fn thread_chat(r: &TestRepo, task: &str) -> Vec<String> {
    r.events()
        .into_iter()
        .filter(|e| e["kind"] == "chat" && e["room"] == task)
        .filter_map(|e| e["body"]["text"].as_str().map(String::from))
        .collect()
}

fn worker_pid(claim: &Value) -> String {
    let w =
        claim["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).find(|w| w.contains("pid ")).unwrap();
    w.split("pid ").nth(1).unwrap().split(|c: char| !c.is_ascii_digit()).next().unwrap().to_string()
}

#[test]
fn prompt_reaches_the_worker_verbatim_via_stdin() {
    let r = setup("prompt", "[agents.echo-1]\nworker = [\"git\", \"hash-object\", \"--stdin\", \"-w\"]\n");
    r.ok(&["add", "echo-1", "--provider", "x"]);
    let nasty = "quotes \" & | %PATH% ^ < > `$(x)`\nsecond line";
    r.ok(&["task", "new", nasty, "--paths", "src"]);
    // Large unread messages: the prompt exceeds Windows' 32K command line.
    let big = "y".repeat(30 * 1024);
    for _ in 0..2 {
        r.ok(&["say", &big]);
    }
    r.ok(&["task", "claim", "task-1", "--agent", "echo-1"]);
    // hash-object exits with 0 but commits nothing: the task blocks with the reason.
    let t = wait_state(&r, "task-1", "blocked");
    assert!(t["reason"].as_str().unwrap().contains("commit"), "{t}");
    let out = thread_chat(&r, "task-1");
    let hash = out.last().expect("worker output in the thread").trim();
    let prompt = git(&r.dir, &["cat-file", "-p", hash]);
    assert!(prompt.contains(nasty), "title arrived altered");
    assert!(prompt.len() > 60 * 1024 && prompt.contains(&big), "unread messages in the prompt");
    assert!(!r.dir.join("PATH").exists() && !r.dir.join("x").exists(), "no metacharacter executed");
    // messages delivered in the prompt do not return to the agent's inbox
    let inbox = r.json(&["inbox", "echo-1"]);
    assert!(inbox["messages"].as_array().unwrap().iter().all(|m| m["body"]["text"] != big.as_str()));
}

#[test]
fn auto_start_worker_commits_and_goes_to_review() {
    let r = setup(
        "auto",
        "[agents.bot-1]\nworker = [\"git\", \"commit\", \"--allow-empty\", \"-m\", \"feat: work\\n\\nAgentMesh-Agent: bot-1\"]\nauto_start = true\n",
    );
    r.ok(&["add", "bot-1", "--provider", "x"]);
    let agents = r.ok(&["agents"]);
    assert!(agents.contains("worker auto") && !agents.contains("WARNING"), "{agents}");
    r.ok(&["task", "new", "Work", "--paths", "src"]);
    let t = wait_state(&r, "task-1", "waiting_review");
    assert_eq!(t["assignee"], "bot-1");
    let head = git(&r.worktree("task-1"), &["log", "-1", "--format=%s"]);
    assert_eq!(head, "feat: work");
}

#[test]
fn timeout_and_cancel_kill_the_whole_worker() {
    let sleep = sleep_worker(60);
    let r = setup(
        "kill",
        &format!(
            "[agents.slow-1]\nworker = {sleep}\ntimeout = \"2s\"\n\n[agents.slow-2]\nworker = {sleep}\n\n\
[agents.yolo-1]\nworker = [\"x\", \"--dangerously-skip-permissions\"]\n"
        ),
    );
    for a in ["slow-1", "slow-2", "yolo-1"] {
        r.ok(&["add", a, "--provider", "x"]);
    }
    assert!(
        r.ok(&["agents"])
            .contains("WARNING: the worker runs without permission checks (--dangerously-skip-permissions)")
    );
    r.ok(&["task", "new", "Slow", "--paths", "src"]);
    r.ok(&["task", "new", "Cancelled", "--paths", "docs"]);
    r.ok(&["task", "new", "No program", "--paths", "lib"]);

    let pid = worker_pid(&r.json(&["task", "claim", "task-1", "--agent", "slow-1"]));
    assert!(pid_alive(&pid));
    let t = wait_state(&r, "task-1", "blocked");
    assert!(t["reason"].as_str().unwrap().contains("timeout"), "{t}");
    assert!(!pid_alive(&pid), "worker survived the timeout");

    let pid = worker_pid(&r.json(&["task", "claim", "task-2", "--agent", "slow-2"]));
    r.ok(&["task", "cancel", "task-2", "--yes"]);
    assert!(!pid_alive(&pid), "worker survived the cancel");
    assert_eq!(state(&r, "task-2")["state"], "cancelled");

    // a worker that does not start blocks the task with the reason
    r.ok(&["task", "claim", "task-3", "--agent", "yolo-1"]);
    let t = state(&r, "task-3");
    assert_eq!(t["state"], "blocked");
    assert!(t["reason"].as_str().unwrap().contains("not found"), "{t}");
}

#[test]
fn an_invalid_config_does_not_stop_interactive_agents() {
    let r = setup("badtoml", "[agents.x\nworker = 1\n");
    r.ok(&["add", "mcp-1", "--provider", "x"]);
    r.ok(&["task", "new", "Work", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "mcp-1"]);
    assert_eq!(state(&r, "task-1")["state"], "running");
    let warned = r.events().iter().any(|e| e["body"]["text"].as_str().is_some_and(|t| t.contains("as MCP agents")));
    assert!(warned);
}

#[test]
fn stop_force_kills_the_workers() {
    let r = setup("stopforce", &format!("[agents.slow-1]\nworker = {}\n", sleep_worker(60)));
    r.ok(&["add", "slow-1", "--provider", "x"]);
    r.ok(&["task", "new", "Slow", "--paths", "src"]);
    let pid = worker_pid(&r.json(&["task", "claim", "task-1", "--agent", "slow-1"]));
    assert!(pid_alive(&pid));
    r.ok(&["stop", "--force"]);
    assert!(!pid_alive(&pid), "worker survived stop --force");
    r.start();
    assert_eq!(state(&r, "task-1")["state"], "blocked");
}

/// Kills the broker without `stop`, like a crash.
fn kill_broker(r: &TestRepo) {
    let pid = r.json(&["status"])["pid"].as_u64().unwrap().to_string();
    let killed = if cfg!(windows) {
        std::process::Command::new("taskkill").args(["/F", "/PID", &pid]).output()
    } else {
        std::process::Command::new("kill").args(["-9", &pid]).output()
    };
    assert!(killed.unwrap().status.success());
    let deadline = Instant::now() + Duration::from_secs(10);
    while pid_alive(&pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_broker_restart_blocks_the_tasks_its_workers_were_running() {
    let sleep = sleep_worker(60);
    let r = setup("restart", &format!("[agents.slow-1]\nworker = {sleep}\n\n[providers.beta]\nworker = {sleep}\n"));
    r.ok(&["add", "slow-1", "--provider", "x"]);
    r.ok(&["add", "mcp-1", "--provider", "x"]);
    r.ok(&["task", "new", "A", "--paths", "src"]);
    r.ok(&["task", "new", "B", "--paths", "docs"]);
    r.ok(&["task", "new", "C", "--paths", "lib"]);
    r.ok(&["task", "claim", "task-1", "--agent", "slow-1"]);
    assert_eq!(r.json(&["task", "spawn", "task-2", "--to", "beta"])["agent"], "beta-1");
    r.ok(&["task", "claim", "task-3", "--agent", "mcp-1"]);
    kill_broker(&r);
    r.start();
    for id in ["task-1", "task-2"] {
        let t = state(&r, id);
        assert_eq!(t["state"], "blocked", "{t}");
        assert!(t["reason"].as_str().unwrap().contains("broker restarted"), "{t}");
    }
    assert_eq!(state(&r, "task-3")["state"], "running", "an MCP agent reconnects by itself");
    // The helper is still a helper: a retry starts its worker again.
    let agents = r.ok(&["agents"]);
    assert!(agents.lines().any(|l| l.starts_with("beta-1") && l.contains("helper")), "{agents}");
    let v = r.json(&["task", "retry", "task-2"]);
    assert!(v.to_string().contains("worker of beta-1 started"), "{v}");
}

/// Fake CLIs for the helpers: `alpha` stops like a CLI out of credits (git prints "quota"
/// in its error), `beta` commits and finishes.
const HELPERS: &str = "failover = [\"alpha\", \"beta\"]\n\
[providers.alpha]\nworker = [\"git\", \"quota-exceeded\"]\n\
[providers.beta]\nworker = [\"git\", \"commit\", \"--allow-empty\", \"-m\", \"feat: continued\\n\\nAgentMesh-Agent: beta-1\"]\n";

#[test]
fn out_of_credits_hands_the_task_to_the_next_cli() {
    let r = setup("failover", HELPERS);
    r.ok(&["task", "new", "Work", "--paths", "src"]);
    let v = r.json(&["task", "spawn", "task-1", "--to", "alpha", "--note", "start from src/a.rs"]);
    assert_eq!(v["agent"], "alpha-1");
    let t = wait_state(&r, "task-1", "waiting_review");
    assert_eq!(t["assignee"], "beta-1", "the task moved to the next CLI");
    let chat = thread_chat(&r, "task-1");
    assert!(chat.iter().any(|m| m.contains("alpha-1 ran out of limits or credits, beta-1 continues")), "{chat:?}");
    let notes: Vec<String> = r
        .events()
        .into_iter()
        .filter(|e| e["body"]["action"] == "handoff")
        .map(|e| e["body"]["text"].as_str().unwrap().to_string())
        .collect();
    assert!(notes[0].contains("start from src/a.rs") && notes[1].contains("restart from there"), "{notes:?}");
    // the helper joins the agent list with its CLI
    let agents = r.ok(&["agents"]);
    assert!(agents.lines().any(|l| l.starts_with("beta-1") && l.contains("helper")), "{agents}");
}

#[test]
fn spawn_respects_who_holds_the_task() {
    let r = setup("spawnrules", HELPERS);
    for a in ["mcp-1", "mcp-2"] {
        r.ok(&["add", a, "--provider", "beta"]);
    }
    r.ok(&["task", "new", "Work", "--paths", "src"]);
    r.ok(&["task", "claim", "task-1", "--agent", "mcp-1"]);
    let e = r.err(&["task", "spawn", "task-1", "--agent", "mcp-2"]);
    assert!(e.contains("you can only hand over open tasks or your own"), "{e}");
    let e = r.err(&["task", "spawn", "task-1", "--to", "gamma"]);
    assert!(e.contains("[providers.gamma]"), "{e}");
    // the user takes over the task of a stalled interactive session and hands it to a helper
    let v = r.json(&["task", "spawn", "task-1", "--to", "beta"]);
    assert_eq!(v["agent"], "beta-1");
    let t = wait_state(&r, "task-1", "waiting_review");
    assert_eq!(t["assignee"], "beta-1");
}

#[test]
fn spawn_never_strands_a_task_or_takes_a_busy_id() {
    let r = setup("spawnsafe", HELPERS);
    // beta-1 is a registered session (not a helper) holding a task.
    r.ok(&["add", "beta-1", "--provider", "beta"]);
    r.ok(&["task", "new", "Held", "--paths", "lib"]);
    r.ok(&["task", "claim", "task-1", "--agent", "beta-1"]);
    r.ok(&["task", "new", "Work", "--paths", "src"]);
    r.ok(&["add", "mcp-1", "--provider", "x"]);
    r.ok(&["task", "claim", "task-2", "--agent", "mcp-1"]);

    // The helper cannot claim (uncommitted task files): the task stays with mcp-1.
    std::fs::write(r.dir.join("src/a.rs"), "uncommitted").unwrap();
    assert!(r.err(&["task", "spawn", "task-2", "--to", "beta"]).contains("dirty_paths"));
    let t = state(&r, "task-2");
    assert_eq!((t["state"].as_str(), t["assignee"].as_str()), (Some("running"), Some("mcp-1")), "{t}");

    git(&r.dir, &["checkout", "--", "src/a.rs"]);
    let v = r.json(&["task", "spawn", "task-2", "--to", "beta"]);
    assert_ne!(v["agent"], "beta-1", "{v}");
    assert_eq!(state(&r, "task-1")["assignee"], "beta-1");
}
