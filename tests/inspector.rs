use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_alt");

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("alt-inspector-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

fn iso(epoch: i64) -> String {
    let (days, secs) = (epoch.div_euclid(86400), epoch.rem_euclid(86400));
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z", secs / 3600, secs % 3600 / 60, secs % 60)
}

fn log_line(ts: i64, id: &str, input: &str, output: &str) -> String {
    format!(
        "{{\"timestamp\":\"{}\",\"message\":{{\"id\":\"{id}\",\"usage\":{{\"input_tokens\":{input},\"output_tokens\":{output}}}}}}}\n",
        iso(ts)
    )
}

fn hook(dir: &Path, stdin: &str, extra: &[(&str, &str)]) -> (Option<i32>, String) {
    hook_bytes(dir, stdin.as_bytes(), extra)
}

fn hook_bytes(dir: &Path, stdin: &[u8], extra: &[(&str, &str)]) -> (Option<i32>, String) {
    let mut c = Command::new(BIN);
    c.args(["hook", "claude"])
        .env("CLAUDE_CONFIG_DIR", dir.join("cfg"))
        .env("ALT_CACHE", dir.join("cache.json"))
        .env_remove("ALT_BUDGET_5H")
        .env_remove("ALT_BUDGET_7D")
        .env_remove("ALT_SCAN_SECS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra {
        c.env(k, v);
    }
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(stdin).unwrap();
    let out = ch.wait_with_output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned())
}

fn note(stdout: &str) -> String {
    let v: Value = serde_json::from_str(stdout.trim()).expect("hook must print valid JSON");
    v["hookSpecificOutput"]["additionalContext"].as_str().expect("note").to_string()
}

fn write_log(dir: &Path, body: &str) -> PathBuf {
    let p = dir.join("cfg/projects/p/s.jsonl");
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, body).unwrap();
    p
}

fn first_shell_word(cmd: &str) -> String {
    let mut out = String::new();
    let mut quote: Option<char> = None;
    for ch in cmd.trim_start().chars() {
        match (quote, ch) {
            (None, '"') | (None, '\'') => quote = Some(ch),
            (Some(q), c) if c == q => quote = None,
            (None, c) if c.is_whitespace() => break,
            (_, c) => out.push(c),
        }
    }
    out
}

fn alt_commands(settings: &Path) -> Vec<String> {
    let v: Value = serde_json::from_str(&fs::read_to_string(settings).unwrap()).unwrap();
    let mut cmds = Vec::new();
    for e in v["hooks"]["PostToolUse"].as_array().unwrap() {
        for h in e["hooks"].as_array().into_iter().flatten() {
            if let Some(c) = h["command"].as_str() {
                if c.contains("hook claude") {
                    cmds.push(c.to_string());
                }
            }
        }
    }
    cmds
}

#[test]
fn init_refuses_settings_that_are_not_utf8() {
    let d = scratch("latin1");
    let p = d.join("settings.json");
    let before: &[u8] = b"{\"theme\":\"caf\xe9\",\"model\":\"opus\"}";
    fs::write(&p, before).unwrap();
    let st = Command::new(BIN).arg("init").arg(&p).output().unwrap().status;
    assert!(!st.success(), "init must refuse a settings file it cannot read as JSON");
    assert_eq!(fs::read(&p).unwrap(), before, "init must not clobber unreadable settings");
}

#[test]
fn init_refuses_valid_json_of_the_wrong_shape_without_panicking() {
    let d = scratch("shape");
    for (i, body) in [r#"{"hooks":[]}"#, "[]", r#"{"hooks":{"PostToolUse":{"x":1}}}"#].iter().enumerate() {
        let p = d.join(format!("settings{i}.json"));
        fs::write(&p, body).unwrap();
        let st = Command::new(BIN).arg("init").arg(&p).output().unwrap().status;
        assert!(!st.success(), "{body}: init must refuse, got {st:?}");
        assert_ne!(st.code(), Some(101), "{body}: init panicked");
        assert_eq!(fs::read_to_string(&p).unwrap(), *body, "{body}: settings changed");
    }
}

#[test]
fn init_writes_a_command_that_runs_when_the_exe_path_has_a_space() {
    let d = scratch("space");
    let dir = d.join("dir with space");
    fs::create_dir_all(&dir).unwrap();
    let exe = dir.join(Path::new(BIN).file_name().unwrap());
    fs::copy(BIN, &exe).unwrap();
    let p = d.join("settings.json");
    let st = Command::new(&exe).arg("init").arg(&p).output().unwrap().status;
    assert!(st.success());
    let cmds = alt_commands(&p);
    assert_eq!(cmds.len(), 1);
    let first = first_shell_word(&cmds[0]);
    assert!(Path::new(&first).is_file(), "shell would run {first:?} from {:?}", cmds[0]);
}

#[test]
fn init_updates_a_registration_that_points_at_a_missing_exe() {
    let d = scratch("stale-exe");
    let p = d.join("settings.json");
    let gone = d.join("old/alt.exe").display().to_string().replace('\\', "/");
    fs::write(
        &p,
        format!(r#"{{"hooks":{{"PostToolUse":[{{"matcher":"*","hooks":[{{"type":"command","command":"{gone} hook claude"}}]}}]}}}}"#),
    )
    .unwrap();
    let st = Command::new(BIN).arg("init").arg(&p).output().unwrap().status;
    assert!(st.success());
    let cmds = alt_commands(&p);
    assert_eq!(cmds.len(), 1, "{cmds:?}");
    let first = first_shell_word(&cmds[0]);
    assert!(Path::new(&first).is_file(), "hook still runs missing {first:?}");
}

#[test]
fn reset_and_5h_total_follow_the_window_that_is_running() {
    let d = scratch("reset");
    let t = now();
    write_log(
        &d,
        &[
            log_line(t - 6 * 3600, "a", "100000", "0"),
            log_line(t - 4 * 3600, "b", "100000", "0"),
            log_line(t - 600, "c", "100000", "0"),
        ]
        .concat(),
    );
    let (code, out) = hook(&d, "{}", &[]);
    assert_eq!(code, Some(0));
    let n = note(&out);
    let r = n.split("reset ").nth(1).unwrap_or_else(|| panic!("no reset in {n}"));
    let (hh, mm): (i64, i64) = (r[0..2].parse().unwrap(), r[3..5].parse().unwrap());
    let ahead = (hh * 60 + mm - t.rem_euclid(86400) / 60).rem_euclid(1440);
    assert!(ahead >= 210, "window that began at t-6h ended at t-1h; the one running began at t-10m, yet reset is {ahead} min away: {n}");
    assert!(n.contains("5h 100k"), "only the request at t-10m is in the running window: {n}");
}

#[test]
fn seven_day_total_is_shown_without_a_budget() {
    let d = scratch("seven");
    let t = now();
    write_log(&d, &[log_line(t - 3 * 86400, "a", "300000", "0"), log_line(t - 600, "b", "5000", "0")].concat());
    let (code, out) = hook(&d, "{}", &[]);
    assert_eq!(code, Some(0));
    let n = note(&out);
    assert!(n.contains("7d 305k"), "7d usage missing without ALT_BUDGET_7D: {n}");
    assert!(!n.contains('%'), "{n}");
}

#[test]
fn hook_survives_huge_token_counts() {
    let d = scratch("huge");
    let t = now();
    let max = u64::MAX.to_string();
    write_log(&d, &[log_line(t - 600, "a", &max, "1"), log_line(t - 300, "b", &max, "1")].concat());
    let tr = d.join("t.jsonl");
    fs::write(&tr, format!("{{\"message\":{{\"usage\":{{\"input_tokens\":{max},\"cache_read_input_tokens\":1}}}}}}\n")).unwrap();
    let input = serde_json::json!({"tool_response": "x", "transcript_path": tr.display().to_string()}).to_string();
    let (code, out) = hook(&d, &input, &[("ALT_BUDGET_5H", "1000")]);
    assert_eq!(code, Some(0), "hook failed: {out}");
    assert!(note(&out).starts_with("[alt]"));
}

#[test]
fn cache_stamped_in_the_future_does_not_freeze_usage() {
    let d = scratch("future");
    let t = now();
    write_log(&d, &log_line(t - 600, "a", "5000", "0"));
    fs::write(d.join("cache.json"), format!(r#"{{"scanned_at":{},"offsets":{{}},"entries":{{}}}}"#, t + 86400)).unwrap();
    let (code, out) = hook(&d, "{}", &[]);
    assert_eq!(code, Some(0));
    let n = note(&out);
    assert!(n.contains("5h 5k"), "cache from a later clock blocks every rescan: {n}");
}

#[test]
fn cache_forgets_offsets_of_logs_older_than_seven_days() {
    let d = scratch("offsets");
    let t = now();
    let p = write_log(&d, &log_line(t - 600, "a", "5000", "0"));
    let (code, _) = hook(&d, "{}", &[("ALT_SCAN_SECS", "0")]);
    assert_eq!(code, Some(0));
    fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(8 * 86400))
        .unwrap();
    let (code, _) = hook(&d, "{}", &[("ALT_SCAN_SECS", "0")]);
    assert_eq!(code, Some(0));
    let c: Value = serde_json::from_str(&fs::read_to_string(d.join("cache.json")).unwrap()).unwrap();
    let n = c["offsets"].as_object().map_or(0, |o| o.len());
    assert_eq!(n, 0, "offsets of logs outside the 7-day scan stay in the cache forever: {c}");
}

fn files_named_alt(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            files_named_alt(&p, out);
        } else if p.file_name().unwrap().to_string_lossy().to_lowercase().contains("alt") {
            out.push(p);
        }
    }
}

fn transcript_input(dir: &Path, body: &str) -> String {
    let tr = dir.join("t.jsonl");
    fs::write(&tr, body).unwrap();
    serde_json::json!({"tool_response": "x", "transcript_path": tr.display().to_string()}).to_string()
}

const REAL_USAGE: &str = "{\"message\":{\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":3,\"cache_read_input_tokens\":1000,\"cache_creation_input_tokens\":20,\"output_tokens\":50}}}\n";

#[test]
fn ctx_skips_synthetic_zero_usage_entries() {
    let d = scratch("synthetic");
    let body = format!(
        "{REAL_USAGE}{}\n",
        r#"{"message":{"model":"<synthetic>","role":"assistant","usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}"#
    );
    let input = transcript_input(&d, &body);
    let (code, out) = hook(&d, &input, &[]);
    assert_eq!(code, Some(0));
    let n = note(&out);
    assert!(n.contains("ctx 1023 tok"), "a synthetic zero-usage entry is not the context size: {n}");
}

#[test]
fn ctx_found_when_last_usage_is_more_than_512kb_back() {
    let d = scratch("deep");
    let big = "y".repeat(600 * 1024);
    let body = format!("{REAL_USAGE}{{\"type\":\"user\",\"message\":{{\"content\":\"{big}\"}}}}\n");
    let input = transcript_input(&d, &body);
    let (code, out) = hook(&d, &input, &[]);
    assert_eq!(code, Some(0));
    let n = note(&out);
    assert!(n.contains("ctx 1023 tok"), "last usage entry exists but sits before a 600 KB tool result: {n}");
}

#[test]
fn output_estimate_counts_text_not_json_framing() {
    let d = scratch("framing");
    let stdout = "a\"b\\c\n".repeat(500);
    assert_eq!(stdout.chars().count(), 3000);
    let input = serde_json::json!({"tool_response": {"stdout": stdout, "stderr": ""}}).to_string();
    let (code, out) = hook(&d, &input, &[]);
    assert_eq!(code, Some(0));
    let n = note(&out);
    assert!(n.contains("this output ~750 tok"), "3000 chars of output text is ~750 tokens, not its JSON escaping and keys: {n}");
}

#[test]
fn init_with_agent_flag_and_no_name_is_a_usage_error() {
    let d = scratch("agentflag");
    let st = Command::new(BIN)
        .args(["init", "--agent"])
        .current_dir(&d)
        .env("HOME", &d)
        .env("USERPROFILE", &d)
        .output()
        .unwrap()
        .status;
    assert_eq!(st.code(), Some(2), "`alt init --agent` must print usage");
    let made: Vec<_> = fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name()).collect();
    assert!(made.is_empty(), "`alt init --agent` wrote {made:?}");
}

#[test]
fn rewritten_log_is_reread_from_the_start() {
    let d = scratch("rewrite");
    let t = now();
    let p = write_log(&d, &log_line(t - 600, "a", "5000", "0"));
    let (code, out) = hook(&d, "{}", &[("ALT_SCAN_SECS", "0")]);
    assert_eq!(code, Some(0));
    assert!(note(&out).contains("5h 5k"), "{out}");
    fs::write(&p, [log_line(t - 500, "b", "7000", "0"), log_line(t - 400, "c", "1000", "0")].concat()).unwrap();
    let (code, out) = hook(&d, "{}", &[("ALT_SCAN_SECS", "0")]);
    assert_eq!(code, Some(0));
    let n = note(&out);
    assert!(n.contains("5h 13k"), "a log replaced by longer content is read from the old offset and request b is lost: {n}");
}

#[test]
fn default_cache_is_not_in_the_shared_temp_dir() {
    let d = scratch("defaultcache");
    let (tmp, home) = (d.join("tmp"), d.join("home"));
    fs::create_dir_all(&tmp).unwrap();
    fs::create_dir_all(&home).unwrap();
    write_log(&d, &log_line(now() - 600, "a", "5000", "0"));
    let mut c = Command::new(BIN);
    c.args(["hook", "claude"])
        .env("CLAUDE_CONFIG_DIR", d.join("cfg"))
        .env_remove("ALT_CACHE")
        .env_remove("ALT_BUDGET_5H")
        .env_remove("ALT_BUDGET_7D")
        .env_remove("ALT_SCAN_SECS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    for k in ["TMP", "TEMP", "TMPDIR"] {
        c.env(k, &tmp);
    }
    for k in ["HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA", "XDG_CACHE_HOME"] {
        c.env(k, &home);
    }
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(b"{}").unwrap();
    let out = ch.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(note(&String::from_utf8_lossy(&out.stdout)).contains("5h 5k"));
    let mut in_tmp = Vec::new();
    files_named_alt(&tmp, &mut in_tmp);
    assert!(in_tmp.is_empty(), "cache in the shared temp dir can be read or blocked by other users: {in_tmp:?}");
    let mut in_home = Vec::new();
    files_named_alt(&home, &mut in_home);
    assert!(!in_home.is_empty(), "the cache must still be kept, under the user's own directories");
}

#[test]
fn hook_never_fails_on_bad_stdin() {
    let d = scratch("badstdin");
    let inputs: [&[u8]; 7] = [
        b"",
        b"garbage{",
        b"\xff\xfe\x00",
        b"null",
        b"[]",
        b"{\"tool_response\":5,\"transcript_path\":7}",
        b"{\"transcript_path\":\".\"}",
    ];
    for i in inputs {
        let (code, out) = hook_bytes(&d, i, &[]);
        assert_eq!(code, Some(0), "{i:?}");
        assert!(note(&out).starts_with("[alt] "), "{i:?}: {out}");
    }
}

#[test]
fn init_twice_keeps_settings_and_registers_once() {
    let d = scratch("idem");
    let p = d.join("settings.json");
    fs::write(&p, r#"{"theme":"dark","hooks":{"PostToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"other"}]}]}}"#).unwrap();
    for _ in 0..2 {
        let st = Command::new(BIN).arg("init").arg(&p).output().unwrap().status;
        assert_eq!(st.code(), Some(0));
    }
    let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
    assert_eq!(v["theme"], "dark");
    assert_eq!(v["hooks"]["PostToolUse"].as_array().unwrap().len(), 2);
    assert_eq!(alt_commands(&p).len(), 1);
}

#[test]
fn forecast_shown_only_with_budget_and_before_reset() {
    let d = scratch("forecast");
    write_log(&d, &log_line(now() - 600, "a", "100000", "0"));
    let (_, out) = hook(&d, "{}", &[]);
    let n = note(&out);
    assert!(!n.contains('%') && !n.contains("limit"), "no budget, no percent or forecast: {n}");
    assert!(n.contains("reset "), "{n}");
    let (_, out) = hook(&d, "{}", &[("ALT_BUDGET_5H", "150000")]);
    let n = note(&out);
    assert!(n.contains("5h 100k (67%)") && n.contains("limit ~"), "at this pace the budget runs out in 5 minutes: {n}");
    let (_, out) = hook(&d, "{}", &[("ALT_BUDGET_5H", "1000000000000")]);
    let n = note(&out);
    assert!(n.contains("5h 100k (0%)") && !n.contains("limit"), "limit after reset is not shown: {n}");
}
