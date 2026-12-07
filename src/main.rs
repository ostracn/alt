use serde_json::{json, Value};
use std::io::Read;

/// Rough token estimate: about 4 characters per token.
fn est_tokens(v: &Value) -> usize {
    let s = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    s.chars().count().div_ceil(4)
}

/// Context size from the last assistant usage entry in the transcript.
fn context_tokens(path: &str) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().rev().find_map(|l| {
        let v: Value = serde_json::from_str(l).ok()?;
        let u = v.get("message")?.get("usage")?;
        let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        Some(g("input_tokens") + g("cache_read_input_tokens") + g("cache_creation_input_tokens"))
    })
}

/// Usage fields read from almux's /api/status.
#[derive(Debug, PartialEq, Default)]
struct Usage {
    five_h: Option<f64>,
    seven_d: Option<f64>,
    hit_at: Option<f64>,
    reset_at: Option<f64>,
}

fn pct(v: f64) -> f64 {
    if v <= 1.0 { v * 100.0 } else { v }
}

/// Pick the login for this session (ALT_LOGIN, else one with live sessions, else the busiest 5h).
fn parse_usage(body: &str, want: Option<&str>) -> Option<Usage> {
    let v: Value = serde_json::from_str(body).ok()?;
    let logins = v.get("logins")?.as_array()?;
    let f = |l: &Value, k: &str| l.get(k).and_then(Value::as_f64);
    let key = |l: &Value| f(l, "five_hour_utilization").unwrap_or(0.0);
    let l = match want {
        Some(n) => logins.iter().find(|l| l["name"] == n)?,
        None => logins
            .iter()
            .filter(|l| l["session_count"].as_u64().unwrap_or(0) > 0)
            .max_by(|a, b| key(a).total_cmp(&key(b)))
            .or_else(|| logins.iter().max_by(|a, b| key(a).total_cmp(&key(b))))?,
    };
    Some(Usage {
        five_h: f(l, "five_hour_utilization").map(pct),
        seven_d: f(l, "seven_day_utilization").map(pct),
        hit_at: l["forecast"].get("hit_at").and_then(Value::as_f64),
        reset_at: l["forecast"].get("reset_at").and_then(Value::as_f64).or(f(l, "five_hour_reset")),
    })
}

fn fetch_status() -> Option<String> {
    use std::io::Write;
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;
    let port = std::env::var("ALMUX_PORT").unwrap_or_else(|_| "7878".into());
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().ok()?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(150)).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(400))).ok()?;
    s.write_all(b"GET /api/status HTTP/1.0\r\nHost: localhost\r\n\r\n").ok()?;
    let mut buf = String::new();
    s.read_to_string(&mut buf).ok()?;
    buf.split_once("\r\n\r\n").map(|(_, b)| b.to_string())
}

/// Local clock time (HH:MM, UTC) from epoch seconds, to avoid a time dependency.
fn clock(epoch: f64) -> String {
    let s = epoch as i64 % 86400;
    format!("{:02}:{:02}Z", s / 3600, s % 3600 / 60)
}

fn usage_note(u: &Usage) -> String {
    let mut p = Vec::new();
    if let Some(x) = u.five_h { p.push(format!("5h {x:.0}%")); }
    if let Some(x) = u.seven_d { p.push(format!("7d {x:.0}%")); }
    if let Some(x) = u.hit_at { p.push(format!("limit ~{}", clock(x))); }
    if let Some(x) = u.reset_at { p.push(format!("reset {}", clock(x))); }
    p.join(" | ")
}

fn hook() -> i32 {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    let v: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let out = est_tokens(v.get("tool_response").unwrap_or(&Value::Null));
    let ctx = v
        .get("transcript_path")
        .and_then(Value::as_str)
        .and_then(context_tokens)
        .map(|c| c.to_string())
        .unwrap_or_else(|| "?".into());
    let mut note = format!("[alt] ctx {ctx} tok | this output ~{out} tok");
    let login = std::env::var("ALT_LOGIN").ok();
    if let Some(u) = fetch_status().and_then(|b| parse_usage(&b, login.as_deref())) {
        let t = usage_note(&u);
        if !t.is_empty() { note.push_str(" | "); note.push_str(&t); }
    }
    println!(
        "{}",
        json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": note}})
    );
    0
}

/// Register the PostToolUse hook in a Claude Code settings.json (idempotent).
fn init(path: &str) -> i32 {
    let exe = std::env::current_exe().map(|p| p.display().to_string().replace('\\', "/")).unwrap_or_else(|_| "alt".into());
    let cmd = format!("{exe} hook claude");
    let mut root: Value = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    let arr = root["hooks"]["PostToolUse"].take();
    let mut arr = arr.as_array().cloned().unwrap_or_default();
    let present = arr.iter().any(|e| e.to_string().contains("hook claude") && e.to_string().contains("alt"));
    if !present {
        arr.push(json!({"matcher": "*", "hooks": [{"type": "command", "command": cmd}]}));
    }
    root["hooks"]["PostToolUse"] = Value::Array(arr);
    if let Some(dir) = std::path::Path::new(path).parent() { let _ = std::fs::create_dir_all(dir); }
    match std::fs::write(path, serde_json::to_string_pretty(&root).unwrap()) {
        Ok(_) => { println!("{} {path}", if present { "already registered in" } else { "registered in" }); 0 }
        Err(e) => { eprintln!("write failed: {e}"); 1 }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["hook", "claude"] => hook(),
        ["init", path] => init(path),
        _ => {
            eprintln!("usage: alt hook claude | alt init <settings.json>");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_parses_and_formats() {
        let body = r#"{"logins":[{"name":"a","five_hour_utilization":0.5,"seven_day_utilization":38.0,"session_count":1,"forecast":{"percent":120,"hit_at":9000,"reset_at":21660}},{"name":"b","five_hour_utilization":0.9,"session_count":0}]}"#;
        let u = parse_usage(body, None).unwrap();
        assert_eq!(usage_note(&u), "5h 50% | 7d 38% | limit ~02:30Z | reset 06:01Z");
        assert!(parse_usage(body, Some("zzz")).is_none());
        assert!(parse_usage("nope", None).is_none());
    }

    #[test]
    fn estimate_rounds_up_by_four_chars() {
        assert_eq!(est_tokens(&json!("abcde")), 2);
        assert_eq!(est_tokens(&json!("")), 0);
    }

    #[test]
    fn context_uses_last_usage_entry() {
        let p = std::env::temp_dir().join("alt-test-transcript.jsonl");
        std::fs::write(&p, concat!(
            r#"{"message":{"usage":{"input_tokens":1,"cache_read_input_tokens":2}}}"#, "\n",
            r#"{"message":{"usage":{"input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":5}}}"#, "\n",
            r#"{"type":"user"}"#, "\n")).unwrap();
        assert_eq!(context_tokens(p.to_str().unwrap()), Some(35));
    }
}
