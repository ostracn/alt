use std::io::Write;
use std::process::{Command, Stdio};

fn alt(args: &[&str], envs: &[(&str, &str)], stdin: &str) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_alt"));
    cmd.args(args).env_remove("ALT_CONTEXT_WINDOW").env_remove("ALT_PRICE").env_remove("ALT_BUDGET_5H").env_remove("ALT_BUDGET_7D").env("ALT_NO_LOG", "1");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut c = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    String::from_utf8(c.wait_with_output().unwrap().stdout).unwrap()
}

fn transcript(name: &str) -> String {
    let p = std::env::temp_dir().join(name);
    let a = |id: &str, ts: &str, i: u64, r: u64, w: u64, o: u64| {
        format!(r#"{{"type":"assistant","timestamp":"{ts}","message":{{"id":"{id}","usage":{{"input_tokens":{i},"cache_read_input_tokens":{r},"cache_creation_input_tokens":{w},"output_tokens":{o}}}}}}}"#)
    };
    let lines = [
        r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z","message":{"content":"hi"}}"#.to_string(),
        a("a", "2026-01-01T00:00:10Z", 10, 0, 1000, 5),
        a("a", "2026-01-01T00:00:11Z", 10, 0, 1000, 50),
        a("b", "2026-01-01T00:01:00Z", 20, 1000, 500, 100),
    ];
    std::fs::write(&p, lines.join("\n")).unwrap();
    p.to_string_lossy().replace('\\', "/")
}

fn context(out: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(out).unwrap();
    v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_string()
}

#[test]
fn the_note_carries_the_session_meter_in_every_mode() {
    let t = transcript("alt-meter-note.jsonl");
    let input = format!(r#"{{"transcript_path":"{t}","prompt":"x"}}"#);
    for args in [&["hook", "claude"][..], &["hook", "claude", "--prompt"][..]] {
        let n = context(&alt(args, &[("ALT_FIELDS", "ctx,meter"), ("ALT_CONTEXT_WINDOW", "200000")], &input));
        // 2 turns; context = last request (20+1000+500); total in = 1010 + 1520; cached 1000; out 50+100.
        assert!(n.starts_with("[alt] ctx 1520 / 200000 tok | turn 2 | total in 2,530 (cached 1,000) out 150 | "), "{n}");
        assert!(n.ends_with(" min elapsed"), "{n}");
        assert!(!n.contains('$'), "no price was given: {n}");
    }
}

#[test]
fn cost_comes_from_alt_price() {
    let t = transcript("alt-meter-price.jsonl");
    // plain 30, cached 1000, written 1500, out 150 at 1000,2000,3000,4000 USD per million.
    let out = alt(&["hook", "claude"], &[("ALT_FIELDS", "meter"), ("ALT_PRICE", "1000,2000,3000,4000")], &format!(r#"{{"transcript_path":"{t}"}}"#));
    assert!(context(&out).contains(" | $7.13 | "), "{}", context(&out));
}

#[test]
fn meter_can_be_switched_off() {
    let t = transcript("alt-meter-off.jsonl");
    let out = alt(&["hook", "claude"], &[("ALT_FIELDS", "ctx")], &format!(r#"{{"transcript_path":"{t}"}}"#));
    assert!(!context(&out).contains("turn"), "{}", context(&out));
}

#[test]
fn meter_command_prints_the_session_meter_for_a_log() {
    let t = transcript("alt-meter-cmd.jsonl");
    let out = alt(&["meter", &t], &[("ALT_FIELDS", "ctx,meter")], "");
    assert!(out.starts_with("[alt] ctx 1520 tok | turn 2 | "), "{out}");
    assert!(!out.contains("this output"), "{out}");
}

#[test]
fn gain_without_notes_says_so() {
    let dir = std::env::temp_dir().join("alt-gain-empty");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("projects")).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_alt"))
        .arg("gain")
        .env("CLAUDE_CONFIG_DIR", &dir)
        .env("XDG_CACHE_HOME", &dir)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&o.stdout).contains("no notes recorded"));
}

#[test]
fn gain_compares_sessions_with_and_without_notes() {
    let base = std::env::temp_dir().join("alt-gain-cmp");
    let _ = std::fs::remove_dir_all(&base);
    let proj = base.join("projects").join("p");
    std::fs::create_dir_all(&proj).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let iso = |t: f64| {
        let d = t as i64;
        let (days, rem) = (d.div_euclid(86400), d.rem_euclid(86400));
        // civil date from days since 1970-01-01
        let z = days + 719468;
        let era = z.div_euclid(146097);
        let doe = z.rem_euclid(146097);
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let dd = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        format!("{y:04}-{m:02}-{dd:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
    };
    let session = |name: &str, per_turn_ctx: u64| {
        let mut lines = Vec::new();
        for i in 0..5u64 {
            let ts = iso(now - 600.0 + i as f64 * 10.0);
            lines.push(format!(r#"{{"type":"assistant","timestamp":"{ts}","message":{{"id":"{name}{i}","usage":{{"input_tokens":{},"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":10}}}}}}"#, per_turn_ctx * (i + 1)));
        }
        std::fs::write(proj.join(format!("{name}.jsonl")), lines.join("\n")).unwrap();
    };
    session("with1", 1000);
    session("without1", 2000);
    // The log of notes: one for the session that carried alt, timestamped before the sessions began.
    let alt_dir = base.join("alt");
    std::fs::create_dir_all(&alt_dir).unwrap();
    std::fs::write(alt_dir.join("alt-emissions.jsonl"), format!("{{\"ts\":{},\"session\":\"with1\",\"mode\":\"tool\",\"chars\":400}}\n", now - 700.0)).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_alt")).arg("gain").env("CLAUDE_CONFIG_DIR", &base).env("XDG_CACHE_HOME", &base).output().unwrap();
    let s = String::from_utf8_lossy(&o.stdout);
    assert!(s.contains("1 with alt, 1 without"), "{s}");
    assert!(s.contains("notes sent: 1, about 100 tok"), "{s}");
    // peak context 5000 with alt vs 10000 without.
    assert!(s.contains("peak context") && s.contains("-50%"), "{s}");
}

#[test]
fn meter_command_finds_its_own_session_by_id() {
    let t = transcript("alt-meter-own.jsonl");
    let cfg = std::env::temp_dir().join("alt-own-cfg");
    let _ = std::fs::remove_dir_all(&cfg);
    let proj = cfg.join("projects").join("p");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::copy(&t, proj.join("sess-123.jsonl")).unwrap();
    // A newer log of another session must not be picked.
    std::fs::write(proj.join("other.jsonl"), r#"{"type":"assistant","message":{"id":"z","usage":{"input_tokens":9}}}"#).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_alt"))
        .arg("meter")
        .env("CLAUDE_CONFIG_DIR", &cfg)
        .env("CLAUDE_CODE_SESSION_ID", "sess-123")
        .env("ALT_FIELDS", "ctx,meter")
        .env_remove("ALT_CONTEXT_WINDOW")
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.starts_with("[alt] ctx 1520 tok | turn 2 | "), "{out}");
}
