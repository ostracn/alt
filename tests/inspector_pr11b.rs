use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn cmd(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
    c.args(args).env_remove("ALT_BUDGET_5H").env_remove("ALT_BUDGET_7D").env_remove("ALT_FIELDS").env("ALT_NO_LOG", "1");
    c
}

fn fresh_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run_prompt_hook(mut c: Command, transcript: &Path) -> String {
    let t = transcript.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(format!(r#"{{"transcript_path":"{t}","prompt":"next"}}"#).as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    String::from_utf8(out.stdout).unwrap()
}

fn assistant(id: &str, input: u64) -> String {
    format!(r#"{{"type":"assistant","isSidechain":false,"message":{{"id":"{id}","stop_reason":"end_turn","usage":{{"input_tokens":{input},"output_tokens":0,"cache_creation_input_tokens":0}}}}}}"#)
}

#[test]
fn inspector_b_task_notification_does_not_start_a_turn() {
    let d = fresh_dir("alt-insp-b-notify");
    let p = d.join("s.jsonl");
    let lines = [
        r#"{"type":"user","isSidechain":false,"promptSource":"typed","origin":{"kind":"human"},"message":{"role":"user","content":"run the build in the background, then summarize"}}"#.to_string(),
        assistant("m1", 100),
        r#"{"type":"user","isSidechain":false,"promptSource":"system","origin":{"kind":"task-notification","producer":"session-task"},"message":{"role":"user","content":"<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>"}}"#.to_string(),
        assistant("m2", 50),
    ];
    std::fs::write(&p, lines.join("\n")).unwrap();
    let mut c = cmd(&["hook", "claude", "--prompt"]);
    c.env("ALT_FIELDS", "out");
    let v: serde_json::Value = serde_json::from_str(&run_prompt_hook(c, &p)).unwrap();
    assert_eq!(v["hookSpecificOutput"]["additionalContext"], "[alt] last turn spent 150 tok");
}

#[test]
fn inspector_b_readme_promise_holds_on_first_prompt() {
    let readme = include_str!("../README.md");
    let d = fresh_dir("alt-insp-b-first");
    std::fs::create_dir_all(d.join("cfg").join("projects")).unwrap();
    let mut c = cmd(&["hook", "claude", "--prompt"]);
    c.env("CLAUDE_CONFIG_DIR", d.join("cfg")).env("ALT_CACHE", d.join("cache.json"));
    let out = run_prompt_hook(c, &d.join("no-transcript-yet.jsonl"));
    assert!(
        !readme.contains("Nothing is added until a turn has finished") || out.trim() == "{}",
        "README promises nothing is added before a turn has finished, but the first prompt got: {out}"
    );
}
