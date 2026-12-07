use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn cmd(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
    c.args(args).env_remove("ALT_BUDGET_5H").env_remove("ALT_BUDGET_7D").env_remove("ALT_FIELDS").env("ALT_NO_LOG", "1");
    c
}

fn prompt_hook(transcript: &std::path::Path) -> serde_json::Value {
    let t = transcript.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    let mut c = cmd(&["hook", "claude", "--prompt"]).env("ALT_FIELDS", "out").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(format!(r#"{{"transcript_path":"{t}","prompt":"next"}}"#).as_bytes()).unwrap();
    let out = c.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn fresh_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn assistant(id: &str, input: u64, ts: &str, side: bool) -> String {
    format!(r#"{{"type":"assistant","isSidechain":{side},"timestamp":"{ts}","message":{{"id":"{id}","usage":{{"input_tokens":{input},"output_tokens":0,"cache_creation_input_tokens":0}}}}}}"#)
}

#[test]
fn inspector_compaction_summary_does_not_start_a_turn() {
    let d = fresh_dir("alt-insp-compact");
    let p = d.join("s.jsonl");
    let lines = [
        r#"{"type":"user","isSidechain":false,"timestamp":"2026-01-01T10:00:00Z","message":{"role":"user","content":"do it"}}"#.to_string(),
        assistant("m1", 100, "2026-01-01T10:00:01Z", false),
        r#"{"type":"user","isSidechain":false,"timestamp":"2026-01-01T10:00:02Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"x"}]}}"#.to_string(),
        r#"{"type":"system","subtype":"compact_boundary","isSidechain":false,"content":"Conversation compacted","timestamp":"2026-01-01T10:00:03Z"}"#.to_string(),
        r#"{"type":"user","isSidechain":false,"isCompactSummary":true,"isVisibleInTranscriptOnly":true,"timestamp":"2026-01-01T10:00:04Z","message":{"role":"user","content":"This session is being continued from a previous conversation that ran out of context."}}"#.to_string(),
        assistant("m2", 50, "2026-01-01T10:00:05Z", false),
    ];
    std::fs::write(&p, lines.join("\n")).unwrap();
    let v = prompt_hook(&p);
    assert_eq!(v["hookSpecificOutput"]["additionalContext"], "[alt] last turn spent 150 tok");
}

#[test]
fn inspector_last_turn_counts_subagents_run_in_that_turn() {
    let d = fresh_dir("alt-insp-sub");
    let p = d.join("sess.jsonl");
    let lines = [
        r#"{"type":"user","isSidechain":false,"timestamp":"2026-01-01T09:00:00Z","message":{"role":"user","content":"earlier"}}"#.to_string(),
        assistant("m0", 7, "2026-01-01T09:00:01Z", false),
        r#"{"type":"user","isSidechain":false,"timestamp":"2026-01-01T09:00:30Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t0","content":"done"}]},"toolUseResult":{"status":"completed","agentId":"old"}}"#.to_string(),
        assistant("m0b", 3, "2026-01-01T09:00:31Z", false),
        r#"{"type":"user","isSidechain":false,"timestamp":"2026-01-01T10:00:00Z","message":{"role":"user","content":"delegate"}}"#.to_string(),
        assistant("m1", 100, "2026-01-01T10:00:01Z", false),
        r#"{"type":"user","isSidechain":false,"timestamp":"2026-01-01T10:00:20Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"done"}]},"toolUseResult":{"status":"completed","agentId":"abc"}}"#.to_string(),
        assistant("m2", 50, "2026-01-01T10:00:21Z", false),
    ];
    std::fs::write(&p, lines.join("\n")).unwrap();
    let subs = d.join("sess").join("subagents");
    std::fs::create_dir_all(&subs).unwrap();
    let sub = |prompt_ts: &str, id: &str, n: u64, ts: &str| {
        [format!(r#"{{"type":"user","isSidechain":true,"timestamp":"{prompt_ts}","message":{{"role":"user","content":"work"}}}}"#), assistant(id, n, ts, true)].join("\n")
    };
    std::fs::write(subs.join("agent-old.jsonl"), sub("2026-01-01T09:00:02Z", "o1", 5000, "2026-01-01T09:00:10Z")).unwrap();
    std::fs::write(subs.join("agent-abc.jsonl"), sub("2026-01-01T10:00:02Z", "s1", 1000, "2026-01-01T10:00:10Z")).unwrap();
    let v = prompt_hook(&p);
    assert_eq!(v["hookSpecificOutput"]["additionalContext"], "[alt] last turn spent 1k tok");
}

fn settings(name: &str, body: &str) -> (PathBuf, String) {
    let d = fresh_dir(name);
    let p = d.join("settings.json");
    std::fs::write(&p, body).unwrap();
    let s = p.to_string_lossy().into_owned();
    (p, s)
}

#[test]
fn inspector_mode_switch_keeps_foreign_hook_that_mentions_hook_claude() {
    let foreign = "/home/walter/bin/notify hook claude";
    let (p, s) = settings("alt-insp-foreign", &format!(r#"{{"hooks":{{"UserPromptSubmit":[{{"hooks":[{{"type":"command","command":"{foreign}"}}]}}]}}}}"#));
    assert_eq!(cmd(&["init", "--mode", "tool", &s]).output().unwrap().status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let kept = v["hooks"]["UserPromptSubmit"].as_array().into_iter().flatten().flat_map(|e| e["hooks"].as_array().into_iter().flatten()).any(|h| h["command"] == foreign);
    assert!(kept, "foreign UserPromptSubmit hook was removed: {v}");
}

#[test]
fn inspector_mode_switch_keeps_unrelated_empty_matcher_group() {
    let (p, s) = settings("alt-insp-empty", r#"{"hooks":{"PostToolUse":[{"matcher":"Bash","hooks":[]}]}}"#);
    assert_eq!(cmd(&["init", "--mode", "prompt", &s]).output().unwrap().status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let post = v["hooks"]["PostToolUse"].as_array().cloned().unwrap_or_default();
    assert!(post.iter().any(|e| e["matcher"] == "Bash"), "user's PostToolUse Bash group was dropped: {v}");
}
