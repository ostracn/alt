use std::io::Write;
use std::process::{Command, Stdio};

fn note(age_secs: u64, fields: Option<&str>) -> String {
    let d = std::env::temp_dir().join(format!("alt-cs-{}-{age_secs}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() - age_secs;
    let (days, s) = ((t / 86400) as i64, t % 86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dd = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    let line = format!("{{\"timestamp\":\"{y:04}-{mo:02}-{dd:02}T{:02}:{:02}:{:02}Z\",\"message\":{{\"id\":\"m\",\"usage\":{{\"input_tokens\":10,\"output_tokens\":1}}}}}}\n", s / 3600, s % 3600 / 60, s % 60);
    let tr = d.join("t.jsonl");
    std::fs::write(&tr, line).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
    c.args(["hook", "claude"]).env("CLAUDE_CONFIG_DIR", &d).env("ALT_CACHE", d.join("c.json")).env_remove("ALT_FIELDS");
    if let Some(f) = fields {
        c.env("ALT_FIELDS", f);
    }
    c.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    let inp = format!("{{\"transcript_path\":{}}}", serde_json::to_string(&tr.to_string_lossy()).unwrap());
    ch.stdin.take().unwrap().write_all(inp.as_bytes()).unwrap();
    let out = ch.wait_with_output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string()
}

#[test]
fn recent_request_means_warm_cache() {
    assert!(note(30, None).contains("cache warm"));
}

#[test]
fn request_older_than_five_minutes_means_cold_cache() {
    assert!(note(400, None).contains("cache cold"));
}

#[test]
fn cache_field_can_be_switched_off_or_on_alone() {
    assert!(!note(30, Some("ctx")).contains("cache"));
    assert_eq!(note(30, Some("cache")), "[alt] cache warm");
}
