use std::io::Write;
use std::process::{Command, Stdio};

fn note(input: &str) -> String {
    let d = std::env::temp_dir().join(format!("alt-sub-{}", std::process::id()));
    let sub = d.join("t").join("subagents");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("agent-a1.jsonl"), "{\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{\"id\":\"m\",\"usage\":{\"input_tokens\":14000,\"output_tokens\":648}}}\n").unwrap();
    let input = input.replace("TRANSCRIPT", &d.join("t.jsonl").to_string_lossy().replace('\\', "/"));
    let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
    c.args(["hook", "claude"]).env("CLAUDE_CONFIG_DIR", &d).env("ALT_CACHE", d.join("c.json")).env_remove("ALT_FIELDS");
    c.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = ch.wait_with_output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string()
}

#[test]
fn finished_subagent_reports_its_spend_instead_of_output_size() {
    let n = note(r#"{"transcript_path":"TRANSCRIPT","tool_name":"Agent","tool_response":{"status":"completed","agentId":"a1","content":[{"type":"text","text":"pong"}],"totalTokens":99}}"#);
    assert!(n.contains("subagent spent 14k tok"), "{n}");
    assert!(!n.contains("this output"), "{n}");
    assert!(n.contains("ctx "), "other fields stay: {n}");
}

#[test]
fn launched_async_subagent_has_no_spend_yet() {
    let n = note(r#"{"tool_name":"Agent","tool_response":{"status":"async_launched","agentId":"a1","outputFile":"x"}}"#);
    assert!(n.contains("this output"), "{n}");
    assert!(!n.contains("subagent spent"), "{n}");
}

#[test]
fn ordinary_tool_with_total_tokens_field_is_not_a_subagent() {
    let n = note(r#"{"tool_name":"Bash","tool_response":{"totalTokens":99999,"stdout":"hi"}}"#);
    assert!(n.contains("this output") && !n.contains("subagent"), "{n}");
}
