//! `say -` (text from stdin) and `doctor` (read-only diagnostics).

mod common;
use common::{EXE, TestRepo, git};
use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn say_stdin(r: &TestRepo, input: &[u8]) -> Output {
    let mut child = Command::new(EXE)
        .args(["say", "-"])
        .current_dir(&r.dir)
        .env("AGENTMESH_AS_USER", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn say_reads_the_text_from_stdin_with_the_length_check() {
    let r = TestRepo::new("say-stdin", true);
    r.start();
    let out = say_stdin(&r, "multi\nline ünïcode\r\n".as_bytes());
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let texts: Vec<String> = r.events().iter().filter_map(|e| e["body"]["text"].as_str().map(String::from)).collect();
    assert!(texts.iter().any(|t| t == "multi\nline ünïcode"), "{texts:?}");

    let out = say_stdin(&r, &vec![b'x'; 40 * 1024]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("limit"));
    let out = say_stdin(&r, &[0xff, 0xfe]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("UTF-8"));
    let out = say_stdin(&r, b"\n");
    assert_eq!(out.status.code(), Some(2), "empty text is a usage error");
}

/// `doctor --json` with the home and data folder variables of every platform pointing at `home`.
fn doctor(r: &TestRepo, home: &Path) -> (Option<i32>, Value) {
    let out = Command::new(EXE)
        .args(["doctor", "--json"])
        .current_dir(&r.dir)
        .env("LOCALAPPDATA", home)
        .env("USERPROFILE", home)
        .env("XDG_DATA_HOME", home)
        .env("HOME", home)
        .output()
        .unwrap();
    (out.status.code(), serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap())
}

fn check<'a>(v: &'a Value, name: &str) -> &'a Value {
    v["checks"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("{name}: {v}"))
}

#[test]
fn doctor_reports_problems_with_a_fix_and_changes_nothing() {
    let r = TestRepo::new("doctor-bad", false);
    let home = r.dir.join(".agentmesh").join("home");
    std::fs::create_dir_all(&home).unwrap();
    let before = git(&r.dir, &["status", "--porcelain"]);
    let (code, v) = doctor(&r, &home);
    assert_eq!(code, Some(1));
    assert_eq!(v["ok"], false);
    assert_eq!(check(&v, "git")["ok"], true);
    assert_eq!(check(&v, "user.email")["ok"], true);
    assert_eq!(check(&v, "repository")["ok"], true);
    assert!(check(&v, "repository")["detail"].as_str().unwrap().contains("base branch main"));
    assert_eq!(check(&v, "broker")["fix"], "agentmesh start --background");
    assert_eq!(check(&v, "tokens")["ok"], false, "the .gitignore does not cover .agentmesh/");
    assert_eq!(check(&v, "installed exe")["fix"], "agentmesh setup all");
    for c in v["checks"].as_array().unwrap() {
        assert!(c["ok"] == true || !c["fix"].as_str().unwrap().is_empty(), "every problem has a fix: {c}");
    }
    assert_eq!(git(&r.dir, &["status", "--porcelain"]), before, "doctor never modifies the repository");
    assert!(!r.dir.join(".agentmesh/tokens.json").exists());

    std::fs::write(r.dir.join(".agentmesh/agentmesh.toml"), "[agents.x]\nnope = 1\n").unwrap();
    let (_, v) = doctor(&r, &home);
    assert_eq!(check(&v, "agentmesh.toml")["ok"], false);
}

#[test]
fn doctor_is_ok_on_a_healthy_setup_and_finds_leftover_worktrees() {
    let r = TestRepo::new("doctor-ok", true);
    r.start();
    let home = r.dir.join(".agentmesh").join("home");
    // Data folder of `sys::data_dir` with the variables set by `doctor`.
    let data = if cfg!(windows) {
        home.join("AgentMesh")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/AgentMesh")
    } else {
        home.join("agentmesh")
    };
    let bin = data.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(EXE, bin.join(format!("agentmesh{}", std::env::consts::EXE_SUFFIX))).unwrap();
    for (p, text) in [
        (data.join("plugins/claude/agentmesh/.mcp.json"), r#"{"mcpServers":{"agentmesh":{}}}"#),
        (data.join("plugins/copilot/agentmesh/mcp.json"), r#"{"mcpServers":{"agentmesh":{}}}"#),
        (home.join(".config/opencode/opencode.json"), r#"{"mcp":{"agentmesh":{}}}"#),
    ] {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let (code, v) = doctor(&r, &home);
    assert_eq!((code, &v["ok"]), (Some(0), &Value::Bool(true)), "{v}");
    assert!(check(&v, "broker")["detail"].as_str().unwrap().contains("pid"));

    std::fs::create_dir_all(r.worktree("task-99")).unwrap();
    let (code, v) = doctor(&r, &home);
    assert_eq!(code, Some(1));
    let wt = check(&v, "worktrees");
    assert!(wt["detail"].as_str().unwrap().contains("task-99"), "{wt}");
    assert!(wt["fix"].as_str().unwrap().contains("git worktree remove"), "{wt}");

    let text = Command::new(EXE).arg("doctor").current_dir(&r.dir).env("LOCALAPPDATA", &home).output().unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("OK    git:") && text.contains("FAIL  worktrees:") && text.contains("fix: git worktree"));

    // After stop only the broker line fails: the worktrees cannot be judged without it.
    r.ok(&["stop"]);
    let (_, v) = doctor(&r, &home);
    assert_eq!(
        (&check(&v, "worktrees")["ok"], &check(&v, "worktrees")["skipped"]),
        (&Value::Bool(true), &Value::Bool(true))
    );
}

#[test]
fn doctor_skips_what_start_creates_and_checks_only_installed_clis() {
    let r = TestRepo::new("doctor-first", false);
    let home = std::env::temp_dir().join(format!("agentmesh-it-{}-doctor-first-home", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".gemini")).unwrap();
    let (_, v) = doctor(&r, &home);
    assert_eq!(check(&v, "tokens")["skipped"], true, "{v}");
    assert_eq!(check(&v, "plugin gemini")["fix"], "agentmesh setup gemini");
    assert!(v["checks"].as_array().unwrap().iter().all(|c| c["name"] != "plugin kiro"), "kiro is not installed: {v}");
    let _ = std::fs::remove_dir_all(&home);
}
