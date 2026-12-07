use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_alt");

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("alt-pr8-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn hook(d: &Path, fields: &str, stdin: &str) -> (Option<i32>, String) {
    let mut c = Command::new(BIN);
    c.args(["hook", "claude"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    for k in ["ALT_FIELDS", "ALT_BUDGET_5H", "ALT_BUDGET_7D", "ALT_SCAN_SECS", "ALT_CACHE"] {
        c.env_remove(k);
    }
    c.env("ALT_FIELDS", fields)
        .env("CLAUDE_CONFIG_DIR", d.join("cfg"))
        .env("ALT_CACHE", d.join("c.json"))
        .env("XDG_CACHE_HOME", d)
        .env("LOCALAPPDATA", d);
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let out = ch.wait_with_output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    (out.status.code(), v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string())
}

fn iso(offset_secs: i64) -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 + offset_secs;
    let (days, s) = (t.div_euclid(86400), t.rem_euclid(86400));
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

fn turn(offset_secs: i64, id: &str, input: u64, read: u64, w5m: u64, w1h: u64) -> String {
    let v = json!({
        "type": "assistant",
        "timestamp": iso(offset_secs),
        "message": {"id": id, "usage": {
            "input_tokens": input,
            "cache_read_input_tokens": read,
            "cache_creation_input_tokens": w5m + w1h,
            "cache_creation": {"ephemeral_5m_input_tokens": w5m, "ephemeral_1h_input_tokens": w1h},
            "output_tokens": 50
        }}
    });
    format!("{v}\n")
}

fn payload(transcript: &Path, extra: Value) -> String {
    let mut v = json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "transcript_path": transcript.to_string_lossy(), "tool_response": {"stdout": "ok"}});
    if let (Some(o), Value::Object(e)) = (v.as_object_mut(), extra) {
        o.extend(e);
    }
    v.to_string()
}

#[test]
fn one_hour_cache_write_stays_warm_past_five_minutes() {
    let d = scratch("ttl1h");
    let t = d.join("t.jsonl");
    fs::write(&t, turn(-400, "m1", 2, 0, 0, 5000)).unwrap();
    let (code, n) = hook(&d, "cache", &payload(&t, json!({})));
    assert_eq!(code, Some(0));
    assert_eq!(n, "[alt] cache warm", "the last request wrote a 1-hour cache entry 400 s ago, so the cache is still warm");

    fs::write(&t, [turn(-1000, "m1", 2, 0, 0, 5000), turn(-400, "m2", 2, 5000, 0, 0)].concat()).unwrap();
    let (code, n) = hook(&d, "cache", &payload(&t, json!({})));
    assert_eq!(code, Some(0));
    assert_eq!(n, "[alt] cache warm", "a read 400 s ago of a 1-hour cache entry refreshes it for an hour");

    fs::write(&t, [turn(-5000, "m1", 2, 0, 0, 5000), turn(-4000, "m2", 2, 5000, 0, 0)].concat()).unwrap();
    let (_, n) = hook(&d, "cache", &payload(&t, json!({})));
    assert_eq!(n, "[alt] cache cold", "over an hour since the last request is cold even with a 1-hour cache");

    fs::write(&t, turn(-400, "m1", 2, 0, 5000, 0)).unwrap();
    let (_, n) = hook(&d, "cache", &payload(&t, json!({})));
    assert_eq!(n, "[alt] cache cold", "a 5-minute cache write 400 s ago is cold");
}

#[test]
fn cache_state_inside_a_subagent_reads_the_subagent_log() {
    let d = scratch("subcache");
    let proj = d.join("cfg").join("projects").join("p");
    fs::create_dir_all(proj.join("s1").join("subagents")).unwrap();
    let main = proj.join("s1.jsonl");
    fs::write(&main, turn(-4000, "m1", 2, 0, 100, 0)).unwrap();
    fs::write(proj.join("s1").join("subagents").join("agent-a9.jsonl"), turn(-10, "s1", 2, 0, 31000, 0)).unwrap();
    let (code, n) = hook(&d, "cache", &payload(&main, json!({"agent_id": "a9", "agent_type": "general-purpose"})));
    assert_eq!(code, Some(0));
    assert_eq!(n, "[alt] cache warm", "inside a subagent (agent_id set) the request that matters is the subagent's own, made 10 s ago; the parent's is 4000 s old");
}

#[test]
fn ctx_inside_a_subagent_is_the_subagent_context() {
    let d = scratch("subctx");
    let proj = d.join("cfg").join("projects").join("p");
    fs::create_dir_all(proj.join("s1").join("subagents")).unwrap();
    let main = proj.join("s1.jsonl");
    fs::write(&main, turn(-60, "m1", 2, 0, 100, 0)).unwrap();
    fs::write(proj.join("s1").join("subagents").join("agent-a9.jsonl"), turn(-10, "s1", 2, 0, 31000, 0)).unwrap();
    let (code, n) = hook(&d, "ctx", &payload(&main, json!({"agent_id": "a9", "agent_type": "general-purpose"})));
    assert_eq!(code, Some(0));
    assert_eq!(n, "[alt] ctx 31002 tok", "inside a subagent the context shown must be the subagent's, not the parent's 102");
}

#[test]
fn future_transcript_timestamp_is_not_reported_as_warm() {
    let d = scratch("future");
    let t = d.join("t.jsonl");
    fs::write(&t, turn(86400, "m1", 2, 0, 5000, 0)).unwrap();
    let (code, n) = hook(&d, "cache", &payload(&t, json!({})));
    assert_eq!(code, Some(0));
    assert!(!n.contains("cache warm"), "a last request a day in the future gives no age, so it cannot prove the cache warm: {n}");
}

#[test]
fn installed_alt_md_explains_the_cache_field() {
    let d = scratch("altmd");
    let settings = d.join("settings.json");
    let st = Command::new(BIN)
        .arg("init")
        .arg(&settings)
        .env_remove("ALT_FIELDS")
        .env_remove("ALT_CACHE")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success());
    let md = fs::read_to_string(d.join("ALT.md")).unwrap();
    assert!(md.contains("cache warm") && md.contains("cold"), "the model learns the note from ALT.md, which never mentions the new cache field:\n{md}");
}
