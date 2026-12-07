use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_alt");

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("alt-pr9-{name}-{}", std::process::id()));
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

fn wall(offset_secs: i64) -> String {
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
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60)
}

fn turn(ts: &str, id: &str, input: u64, create: u64) -> String {
    let v = json!({
        "type": "assistant",
        "timestamp": ts,
        "message": {"id": id, "usage": {
            "input_tokens": input,
            "cache_creation_input_tokens": create,
            "cache_creation": {"ephemeral_5m_input_tokens": create, "ephemeral_1h_input_tokens": 0},
            "output_tokens": 0
        }}
    });
    format!("{v}\n")
}

fn payload(transcript: &Path) -> String {
    json!({"hook_event_name": "PostToolUse", "tool_name": "Bash", "transcript_path": transcript.to_string_lossy(), "tool_response": {"stdout": "ok"}}).to_string()
}

#[test]
fn basic_format_offset_minutes_are_applied() {
    let d = scratch("basic");
    let t = d.join("t.jsonl");
    let ts = format!("{}+0530", wall(-120 + 5 * 3600 + 30 * 60));
    fs::write(&t, turn(&ts, "m1", 2, 5000)).unwrap();
    let (code, n) = hook(&d, "cache", &payload(&t));
    assert_eq!(code, Some(0));
    assert_eq!(n, "[alt] cache warm", "{ts} is 120 s ago, but the minutes of a +hhmm offset are dropped, so it reads as 28 min in the future");
}

fn five_hour_note(name: &str, suffix: &str) -> String {
    let d = scratch(name);
    let proj = d.join("cfg").join("projects").join("p");
    fs::create_dir_all(&proj).unwrap();
    let ts = format!("{}{suffix}", wall(-60));
    fs::write(proj.join("a.jsonl"), turn(&ts, "m1", 7000, 0)).unwrap();
    let (code, n) = hook(&d, "5h", "{}");
    assert_eq!(code, Some(0));
    n
}

#[test]
fn malformed_offset_hour_does_not_drop_the_usage_line() {
    let n = five_hour_note("onedigit", "+5");
    assert_eq!(n, "[alt] 5h 7k", "a usage line whose timestamp ends in a one-digit offset is silently skipped from the 5h total; BASE counted it");
}

#[test]
fn signed_offset_hour_is_not_accepted_as_an_offset() {
    let n = five_hour_note("signed", "+-3:00");
    assert_eq!(n, "[alt] 5h 7k", "+-3:00 is not an offset, yet i64 parsing of \"-3\" turns it into -03:00 and moves a request made 60 s ago 3 h into the future");
}

#[test]
fn out_of_range_offset_is_not_applied() {
    let n = five_hour_note("range", "+99:00");
    assert_eq!(n, "[alt] 5h 7k", "+99:00 is not a valid offset (hours 00-23), yet it moves a request made 60 s ago 99 h into the past");
}
