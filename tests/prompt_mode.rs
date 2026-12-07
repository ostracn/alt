use std::io::Write;
use std::process::{Command, Stdio};

fn alt(args: &[&str], stdin: &str) -> String {
    let mut c = Command::new(env!("CARGO_BIN_EXE_alt"))
        .args(args)
        .env_remove("ALT_FIELDS")
        .env_remove("ALT_BUDGET_5H")
        .env_remove("ALT_BUDGET_7D")
        .env("ALT_FIELDS", "out")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    String::from_utf8(c.wait_with_output().unwrap().stdout).unwrap()
}

fn transcript(name: &str) -> String {
    let p = std::env::temp_dir().join(name);
    let l = |id: &str, i: u64, o: u64| format!(r#"{{"type":"assistant","message":{{"id":"{id}","usage":{{"input_tokens":{i},"output_tokens":{o},"cache_creation_input_tokens":0}}}}}}"#);
    let lines = [
        r#"{"type":"user","message":{"content":"first"}}"#.to_string(),
        l("a", 10, 5),
        l("a", 10, 20),
        r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#.to_string(),
        l("b", 100, 50),
        r#"{"type":"user","message":{"content":"second"}}"#.to_string(),
        l("c", 1000, 1),
        r#"{"type":"user","message":{"content":"current"}}"#.to_string(),
    ];
    std::fs::write(&p, lines.join("\n")).unwrap();
    p.to_string_lossy().replace('\\', "/")
}

#[test]
fn prompt_hook_reports_last_answered_turn() {
    let t = transcript("alt-prompt-turn.jsonl");
    let out = alt(&["hook", "claude", "--prompt"], &format!(r#"{{"transcript_path":"{t}","prompt":"current"}}"#));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "UserPromptSubmit");
    // The turn "second" cost 1001; the unanswered "current" prompt is the one being sent.
    assert_eq!(v["hookSpecificOutput"]["additionalContext"], "[alt] last turn spent 1k tok");
}

#[test]
fn prompt_hook_is_silent_without_a_finished_turn() {
    let out = alt(&["hook", "claude", "--prompt"], r#"{"transcript_path":"/no/such","prompt":"x"}"#);
    assert_eq!(out.trim(), "{}");
}

#[test]
fn init_modes_are_exclusive() {
    let p = std::env::temp_dir().join("alt-modes.json");
    std::fs::write(&p, "{}").unwrap();
    let path = p.to_str().unwrap();
    let run = |a: &[&str]| Command::new(env!("CARGO_BIN_EXE_alt")).args(a).output().unwrap().status.code();
    assert_eq!(run(&["init", "--mode", "prompt", path]), Some(0));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    assert!(v["hooks"].get("PostToolUse").is_none() && v["hooks"]["UserPromptSubmit"].as_array().unwrap().len() == 1);
    assert_eq!(run(&["init", "--mode", "tool", path]), Some(0));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    assert!(v["hooks"].get("UserPromptSubmit").is_none() && v["hooks"]["PostToolUse"].as_array().unwrap().len() == 1);
    assert_eq!(run(&["init", "--mode", "bogus", path]), Some(2));
}
