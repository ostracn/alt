use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_alt");

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("alt-pr7-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn hook(d: &Path, cfg: &Path, stdin: &str) -> (Option<i32>, String) {
    let mut c = Command::new(BIN);
    c.args(["hook", "claude"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    for k in ["ALT_FIELDS", "ALT_BUDGET_5H", "ALT_BUDGET_7D", "ALT_SCAN_SECS"] {
        c.env_remove(k);
    }
    c.env("CLAUDE_CONFIG_DIR", cfg)
        .env("ALT_CACHE", d.join("c.json"))
        .env("XDG_CACHE_HOME", d)
        .env("LOCALAPPDATA", d);
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let out = ch.wait_with_output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    (out.status.code(), v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string())
}

fn iso(secs_ago: u64) -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() - secs_ago;
    let (days, s) = ((t / 86400) as i64, t % 86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", s / 3600, s % 3600 / 60, s % 60)
}

fn turn(secs_ago: u64, id: &str, input: u64, read: u64, create: u64, output: u64) -> String {
    format!(
        "{{\"timestamp\":\"{}\",\"message\":{{\"id\":\"{id}\",\"usage\":{{\"input_tokens\":{input},\"cache_read_input_tokens\":{read},\"cache_creation_input_tokens\":{create},\"output_tokens\":{output}}}}}}}\n",
        iso(secs_ago)
    )
}

#[test]
fn subagent_spend_matches_what_its_log_adds_to_the_5h_window() {
    let d = scratch("spend");
    let cfg = d.join("cfg");
    let proj = cfg.join("projects").join("p");
    fs::create_dir_all(proj.join("s1").join("subagents")).unwrap();
    let main = proj.join("s1.jsonl");
    fs::write(&main, "").unwrap();
    let log = [
        turn(300, "m1", 2, 0, 30000, 1000),
        turn(200, "m2", 2, 0, 31000, 1000),
        turn(100, "m3", 2, 30000, 2000, 646),
    ]
    .concat();
    fs::write(proj.join("s1").join("subagents").join("agent-a1.jsonl"), log).unwrap();
    let payload = serde_json::json!({
        "tool_name": "Agent",
        "transcript_path": main.to_string_lossy(),
        "tool_response": {"status": "completed", "agentId": "a1", "content": [{"type": "text", "text": "done"}], "totalTokens": 32648}
    });
    let (code, n) = hook(&d, &cfg, &payload.to_string());
    assert_eq!(code, Some(0));
    assert!(n.contains("5h 65k"), "the subagent's own log adds 65652 tokens to the 5h window: {n}");
    assert!(
        !n.contains("subagent spent 32k tok"),
        "totalTokens is the subagent's last-turn context plus output, not what it spent; alt's own 5h window grew by 65k from it: {n}"
    );
    if n.contains("subagent spent") {
        assert!(n.contains("subagent spent 65k tok"), "a figure called spent must match the 5h metric: {n}");
    }
}

#[test]
fn agent_id_null_is_not_a_subagent_hand_back() {
    let d = scratch("nullid");
    let cfg = d.join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    let text = "x".repeat(4000);
    let payload = serde_json::json!({
        "tool_name": "Agent",
        "tool_response": {"agentId": null, "totalTokens": 500, "content": text}
    });
    let (code, n) = hook(&d, &cfg, &payload.to_string());
    assert_eq!(code, Some(0));
    assert!(!n.contains("subagent spent"), "a null agentId names no subagent: {n}");
    let est: u64 = n
        .split("this output ~")
        .nth(1)
        .and_then(|r| r.split(' ').next())
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    assert!(est >= 1000, "the 4000-character output must be reported: {n}");
}

#[test]
fn installed_alt_md_explains_the_subagent_field() {
    let d = scratch("altmd");
    let settings = d.join("settings.json");
    let st = Command::new(BIN).arg("init").arg(&settings).stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap();
    assert!(st.success());
    let md = fs::read_to_string(d.join("ALT.md")).unwrap();
    assert!(md.contains("subagent"), "the model is told how to read the note from ALT.md, which never mentions the new subagent field:\n{md}");
}
