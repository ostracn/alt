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

/// Inspector tests for pr6.
mod pr6 {
    use serde_json::Value;
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    const BIN: &str = env!("CARGO_BIN_EXE_alt");

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("alt-pr6-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    struct Out {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    }

    fn run(dir: &Path, args: &[&str], vars: &[(&str, &Path)], extra: &[(&str, &str)], stdin: &str) -> Out {
        let mut c = Command::new(BIN);
        c.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for k in ["ALT_FIELDS", "ALT_CACHE", "ALT_BUDGET_5H", "ALT_BUDGET_7D", "ALT_SCAN_SECS", "CLAUDE_CONFIG_DIR"] {
            c.env_remove(k);
        }
        let cache_home = dir.join("cache-home");
        c.env("XDG_CACHE_HOME", &cache_home).env("LOCALAPPDATA", &cache_home);
        c.env("CLAUDE_CONFIG_DIR", dir.join("no-config"));
        for (k, v) in vars {
            c.env(k, v);
        }
        for (k, v) in extra {
            c.env(k, v);
        }
        let mut ch = c.spawn().unwrap();
        ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let o = ch.wait_with_output().unwrap();
        Out {
            code: o.status.code(),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        }
    }

    fn note(out: &str) -> String {
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string()
    }

    fn log_line(secs_ago: u64, id: &str, tokens: u64) -> String {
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
        format!(
            "{{\"timestamp\":\"{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z\",\"message\":{{\"id\":\"{id}\",\"usage\":{{\"input_tokens\":{tokens},\"output_tokens\":0}}}}}}\n",
            s / 3600,
            s % 3600 / 60,
            s % 60
        )
    }

    fn config_with_log(dir: &Path, name: &str, tokens: u64) -> PathBuf {
        let cfg = dir.join(name);
        fs::create_dir_all(cfg.join("projects/p")).unwrap();
        fs::write(cfg.join("projects/p/s.jsonl"), log_line(600, name, tokens)).unwrap();
        cfg
    }

    #[test]
    fn init_does_not_clobber_non_utf8_memory_file() {
        let d = scratch("nonutf8");
        let original: &[u8] = b"# my rules \xff\xfe caf\xe9\nkeep this line\n";
        fs::write(d.join("CLAUDE.md"), original).unwrap();
        let p = d.join("settings.json");
        let _ = run(&d, &["init", p.to_str().unwrap()], &[], &[], "");
        let after = fs::read(d.join("CLAUDE.md")).unwrap();
        assert!(after.starts_with(original), "CLAUDE.md content was lost: {after:?}");
    }

    #[test]
    fn init_reports_when_alt_md_cannot_be_written() {
        let d = scratch("altmddir");
        fs::create_dir_all(d.join("ALT.md")).unwrap();
        let p = d.join("settings.json");
        let o = run(&d, &["init", p.to_str().unwrap()], &[], &[], "");
        assert!(o.stderr.contains("ALT.md"), "init said nothing although ALT.md was not installed; code {:?}, stdout {:?}, stderr {:?}", o.code, o.stdout, o.stderr);
    }

    #[test]
    fn init_reports_when_memory_file_cannot_be_written() {
        let d = scratch("memdir");
        fs::create_dir_all(d.join("CLAUDE.md")).unwrap();
        let p = d.join("settings.json");
        let o = run(&d, &["init", p.to_str().unwrap()], &[], &[], "");
        assert!(o.stderr.contains("CLAUDE.md"), "init said nothing although CLAUDE.md does not import ALT.md; code {:?}, stdout {:?}, stderr {:?}", o.code, o.stdout, o.stderr);
    }

    #[test]
    fn init_keeps_crlf_line_endings_in_memory_file() {
        let d = scratch("crlf");
        fs::write(d.join("CLAUDE.md"), "# mine\r\nline\r\n").unwrap();
        let a = d.join("a");
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join("CLAUDE.md"), "# mine\r\nline").unwrap();
        for dir in [&d, &a] {
            let p = dir.join("settings.json");
            let o = run(&d, &["init", p.to_str().unwrap()], &[], &[], "");
            assert_eq!(o.code, Some(0));
        }
        assert_eq!(fs::read_to_string(d.join("CLAUDE.md")).unwrap(), "# mine\r\nline\r\n@ALT.md\r\n");
        assert_eq!(fs::read_to_string(a.join("CLAUDE.md")).unwrap(), "# mine\r\nline\r\n@ALT.md\r\n");
    }

    #[test]
    fn gemini_note_shows_output_size_only() {
        let d = scratch("gemctx");
        let t = d.join("chat.json");
        fs::write(&t, r#"{"messages":[]}"#).unwrap();
        let cache = d.join("c.json");
        let with_t = format!(r#"{{"transcript_path":{},"tool_response":{{"llmContent":"abcdefgh"}}}}"#, serde_json::to_string(t.to_str().unwrap()).unwrap());
        for input in [r#"{"tool_response":{"llmContent":"abcdefgh"}}"#.to_string(), with_t] {
            let o = run(&d, &["hook", "gemini"], &[("ALT_CACHE", &cache)], &[], &input);
            assert_eq!(o.code, Some(0));
            assert_eq!(note(&o.stdout), "[alt] this output ~2 tok", "gemini has no context reader, so no ctx field");
        }
        let o = run(&d, &["hook", "gemini"], &[("ALT_CACHE", &cache)], &[("ALT_FIELDS", "ctx")], r#"{"tool_response":{"llmContent":"abcdefgh"}}"#);
        assert_eq!(o.stdout.trim(), "{}", "only an unknown ctx was left, so nothing should be added");
    }

    #[test]
    fn shared_alt_cache_does_not_mix_config_dirs() {
        let d = scratch("sharedcache");
        let work = config_with_log(&d, "work", 3000);
        let arissa = config_with_log(&d, "arissa", 9000);
        let cache = d.join("shared.json");
        let go = |cfg: &Path| note(&run(&d, &["hook", "claude"], &[("CLAUDE_CONFIG_DIR", cfg), ("ALT_CACHE", &cache)], &[], "{}").stdout);
        let n = go(&work);
        assert!(n.contains("5h 3k"), "{n}");
        let n = go(&arissa);
        assert!(n.contains("5h 9k") && n.contains("7d 9k"), "arissa shows another config dir's usage: {n}");
        let n = go(&work);
        assert!(n.contains("5h 3k") && n.contains("7d 3k"), "work shows another config dir's usage: {n}");
    }

    #[test]
    fn fields_without_usage_do_not_scan_logs() {
        let d = scratch("noscan");
        let cfg = config_with_log(&d, "cfg", 5000);
        for (i, fields) in ["ctx,out", ""].iter().enumerate() {
            let cache = d.join(format!("c{i}.json"));
            let o = run(&d, &["hook", "claude"], &[("CLAUDE_CONFIG_DIR", &cfg), ("ALT_CACHE", &cache)], &[("ALT_FIELDS", fields)], "{}");
            assert_eq!(o.code, Some(0));
            assert!(!cache.exists(), "ALT_FIELDS={fields:?} shows no usage field but the logs were scanned into a cache");
        }
    }

    #[test]
    fn readme_does_not_claim_cache_in_temp_dir() {
        let readme = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md")).unwrap();
        assert!(!readme.contains("cache in the temp directory"), "the default cache lives in XDG_CACHE_HOME, LOCALAPPDATA or ~/.cache, not the temp directory");
    }
}

/// Inspector tests for pr7.
mod pr7 {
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
}

/// Inspector tests for pr8.
mod pr8 {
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
}

/// Inspector tests for pr9.
mod pr9 {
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
}

/// Inspector tests for pr10.
mod pr10 {
    use std::fs;
    use std::path::Path;
    use std::process::{Command, Stdio};

    const BIN: &str = env!("CARGO_BIN_EXE_alt");

    fn budget_env_reaches_the_hook() -> bool {
        let d = std::env::temp_dir().join(format!("alt-pr10-probe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("cfg/projects/p")).unwrap();
        fs::write(
            d.join("cfg/projects/p/a.jsonl"),
            "{\"timestamp\":\"2000-01-01T00:00:00Z\",\"message\":{\"id\":\"m\",\"usage\":{\"input_tokens\":1}}}\n",
        )
        .unwrap();
        let mut c = Command::new(BIN);
        c.args(["hook", "claude"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        for k in ["ALT_FIELDS", "ALT_BUDGET_5H", "ALT_BUDGET_7D", "ALT_CACHE", "ALT_SCAN_SECS"] {
            c.env_remove(k);
        }
        c.env("ALT_FIELDS", "5h")
            .env("ALT_BUDGET_5H", "1000")
            .env("CLAUDE_CONFIG_DIR", d.join("cfg"))
            .env("ALT_CACHE", d.join("c.json"))
            .env("ALT_SCAN_SECS", "0");
        let out = c.output().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let _ = fs::remove_dir_all(&d);
        v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").contains('%')
    }

    #[test]
    fn cache_version_test_does_not_inherit_the_users_budget_env() {
        assert!(budget_env_reaches_the_hook(), "precondition: an inherited ALT_BUDGET_5H adds a percentage to the 5h field");
        let src = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cache_version.rs")).unwrap();
        let isolated = src.contains("env_clear") || (src.contains("ALT_BUDGET_5H") && src.contains("ALT_BUDGET_7D"));
        assert!(
            isolated,
            "tests/cache_version.rs asserts the exact note \"[alt] 5h 7k\" but neither removes ALT_BUDGET_5H/ALT_BUDGET_7D nor clears the env, so `ALT_BUDGET_5H=100000 cargo test` fails with \"[alt] 5h 7k (7%)\" for any user who sets a budget"
        );
    }
}

/// Inspector tests for pr11.
mod pr11 {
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
}

/// Inspector tests for pr11b.
mod pr11b {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    fn cmd(args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
        c.args(args).env_remove("ALT_BUDGET_5H").env_remove("ALT_BUDGET_7D").env_remove("ALT_FIELDS").env("ALT_NO_LOG", "1");
        c
    }

    fn fresh_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn run_prompt_hook(mut c: Command, transcript: &Path) -> String {
        let t = transcript.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(format!(r#"{{"transcript_path":"{t}","prompt":"next"}}"#).as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        String::from_utf8(out.stdout).unwrap()
    }

    fn assistant(id: &str, input: u64) -> String {
        format!(r#"{{"type":"assistant","isSidechain":false,"message":{{"id":"{id}","stop_reason":"end_turn","usage":{{"input_tokens":{input},"output_tokens":0,"cache_creation_input_tokens":0}}}}}}"#)
    }

    #[test]
    fn inspector_b_task_notification_does_not_start_a_turn() {
        let d = fresh_dir("alt-insp-b-notify");
        let p = d.join("s.jsonl");
        let lines = [
            r#"{"type":"user","isSidechain":false,"promptSource":"typed","origin":{"kind":"human"},"message":{"role":"user","content":"run the build in the background, then summarize"}}"#.to_string(),
            assistant("m1", 100),
            r#"{"type":"user","isSidechain":false,"promptSource":"system","origin":{"kind":"task-notification","producer":"session-task"},"message":{"role":"user","content":"<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>"}}"#.to_string(),
            assistant("m2", 50),
        ];
        std::fs::write(&p, lines.join("\n")).unwrap();
        let mut c = cmd(&["hook", "claude", "--prompt"]);
        c.env("ALT_FIELDS", "out");
        let v: serde_json::Value = serde_json::from_str(&run_prompt_hook(c, &p)).unwrap();
        assert_eq!(v["hookSpecificOutput"]["additionalContext"], "[alt] last turn spent 150 tok");
    }

    #[test]
    fn inspector_b_readme_promise_holds_on_first_prompt() {
        let readme = include_str!("../README.md");
        let d = fresh_dir("alt-insp-b-first");
        std::fs::create_dir_all(d.join("cfg").join("projects")).unwrap();
        let mut c = cmd(&["hook", "claude", "--prompt"]);
        c.env("CLAUDE_CONFIG_DIR", d.join("cfg")).env("ALT_CACHE", d.join("cache.json"));
        let out = run_prompt_hook(c, &d.join("no-transcript-yet.jsonl"));
        assert!(
            !readme.contains("Nothing is added until a turn has finished") || out.trim() == "{}",
            "README promises nothing is added before a turn has finished, but the first prompt got: {out}"
        );
    }
}

/// Inspector tests for pr11c.
mod pr11c {
    use std::path::PathBuf;
    use std::process::Command;

    fn cmd(args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
        c.args(args).env_remove("ALT_BUDGET_5H").env_remove("ALT_BUDGET_7D").env_remove("ALT_FIELDS").env("ALT_NO_LOG", "1");
        c
    }

    fn settings(name: &str, command: &str) -> (PathBuf, String) {
        let d = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("settings.json");
        let body = serde_json::json!({"hooks": {"PostToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": command}]}]}});
        std::fs::write(&p, body.to_string()).unwrap();
        let s = p.to_string_lossy().into_owned();
        (p, s)
    }

    fn alt_commands(p: &PathBuf, event: &str) -> Vec<String> {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        v["hooks"][event]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|e| e["hooks"].as_array().into_iter().flatten())
            .filter_map(|h| h["command"].as_str().map(String::from))
            .filter(|c| c.contains("hook claude"))
            .collect()
    }

    const HAND_WRITTEN: [&str; 2] = ["ALT_FIELDS=ctx,out alt hook claude", "'/opt/my tools/alt' hook claude"];

    #[test]
    fn inspector_c_reinit_does_not_duplicate_hand_written_alt_hook() {
        for (n, c) in HAND_WRITTEN.iter().enumerate() {
            let (p, s) = settings(&format!("alt-insp-c-dup-{n}"), c);
            assert_eq!(cmd(&["init", &s]).output().unwrap().status.code(), Some(0));
            let left = alt_commands(&p, "PostToolUse");
            assert_eq!(left.len(), 1, "alt registered twice after init over {c:?}, so each tool call gets two notes: {left:?}");
        }
    }

    #[test]
    fn inspector_c_prompt_mode_removes_hand_written_tool_hook() {
        for (n, c) in HAND_WRITTEN.iter().enumerate() {
            let (p, s) = settings(&format!("alt-insp-c-switch-{n}"), c);
            assert_eq!(cmd(&["init", "--mode", "prompt", &s]).output().unwrap().status.code(), Some(0));
            let left = alt_commands(&p, "PostToolUse");
            assert!(left.is_empty(), "alt's tool hook {c:?} survived the switch to prompt mode, so both modes fire: {left:?}");
            assert_eq!(alt_commands(&p, "UserPromptSubmit").len(), 1);
        }
    }
}

/// Inspector tests for pr12.
mod pr12 {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("alt-insp12-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("projects")).unwrap();
        d
    }

    fn run(dir: &Path, args: &[&str], envs: &[(&str, &str)], stdin: &str) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
        c.args(args)
            .env_remove("ALT_BUDGET_5H")
            .env_remove("ALT_BUDGET_7D")
            .env_remove("ALT_FIELDS")
            .env_remove("ALT_CONTEXT_WINDOW")
            .env_remove("ALT_PRICE")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env("ALT_NO_LOG", "1")
            .env("CLAUDE_CONFIG_DIR", dir)
            .env("ALT_CACHE", dir.join("cache.json"))
            .env("XDG_CACHE_HOME", dir)
            .env("LOCALAPPDATA", dir);
        for (k, v) in envs {
            c.env(k, v);
        }
        let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        ch.wait_with_output().unwrap()
    }

    fn assistant(id: &str, side: bool, ts: &str, input: u64, out: u64) -> String {
        format!(r#"{{"type":"assistant","isSidechain":{side},"timestamp":"{ts}","message":{{"id":"{id}","usage":{{"input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{out}}}}}}}"#)
    }

    fn context(o: &Output) -> String {
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string()
    }

    fn slash(p: &Path) -> String {
        p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/")
    }

    #[test]
    fn inspector_pr12_subagent_note_carries_the_subagents_own_meter() {
        let d = scratch("sub");
        let main = d.join("projects").join("p").join("s1.jsonl");
        std::fs::create_dir_all(main.parent().unwrap()).unwrap();
        std::fs::write(&main, assistant("m1", false, "2026-01-01T00:00:00Z", 100, 1)).unwrap();
        let subdir = d.join("projects").join("p").join("s1").join("subagents");
        std::fs::create_dir_all(&subdir).unwrap();
        let sub = [
            r#"{"type":"user","isSidechain":true,"timestamp":"2026-01-01T00:00:01Z","message":{"role":"user","content":"work"}}"#.to_string(),
            assistant("a1", true, "2026-01-01T00:00:02Z", 300, 7),
            assistant("a2", true, "2026-01-01T00:00:03Z", 400, 8),
        ];
        std::fs::write(subdir.join("agent-x1.jsonl"), sub.join("\n")).unwrap();
        let input = format!(r#"{{"transcript_path":"{}","agent_id":"x1"}}"#, slash(&main));
        let o = run(&d, &["hook", "claude"], &[("ALT_FIELDS", "meter")], &input);
        let n = context(&o);
        assert!(n.contains("turn 2 | total in 700 (cached 0) out 15"), "subagent hook must show the subagent's own meter: {n:?}");
        let m = run(&d, &["meter", &slash(&subdir.join("agent-x1.jsonl"))], &[("ALT_FIELDS", "meter")], "");
        assert_eq!(m.status.code(), Some(0), "{}", String::from_utf8_lossy(&m.stderr));
        assert!(String::from_utf8_lossy(&m.stdout).contains("turn 2 |"), "{}", String::from_utf8_lossy(&m.stdout));
    }

    #[test]
    fn inspector_pr12_meter_on_a_missing_log_fails() {
        let d = scratch("missing");
        let missing = slash(&d.join("no-such-session.jsonl"));
        let o = run(&d, &["meter", &missing], &[], "");
        assert_eq!(o.status.code(), Some(1), "stdout: {}", String::from_utf8_lossy(&o.stdout));
        assert!(o.stdout.is_empty(), "stdout: {}", String::from_utf8_lossy(&o.stdout));
    }

    #[test]
    fn inspector_pr12_gain_rejects_a_bad_days_value() {
        let d = scratch("days");
        let o = run(&d, &["gain", "--days", "abc"], &[], "");
        assert_eq!(o.status.code(), Some(2), "stdout: {}", String::from_utf8_lossy(&o.stdout));
    }

    #[test]
    fn inspector_pr12_hook_rejects_a_repeated_prompt_flag() {
        let d = scratch("flag");
        let o = run(&d, &["hook", "claude", "--prompt", "--prompt"], &[], "{}");
        assert_eq!(o.status.code(), Some(2), "stdout: {}", String::from_utf8_lossy(&o.stdout));
    }

    #[test]
    fn inspector_pr12_readme_example_has_the_real_field_order() {
        let readme = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md")).unwrap();
        let example = readme.lines().find(|l| l.trim_start().starts_with("[alt] ctx") && l.contains("| turn ")).expect("README session meter example");
        let d = scratch("order");
        let t = d.join("t.jsonl");
        std::fs::write(&t, assistant("m1", false, "2026-01-01T00:00:00Z", 100, 1)).unwrap();
        let input = format!(r#"{{"transcript_path":"{}","tool_response":"abcdefgh"}}"#, slash(&t));
        let n = context(&run(&d, &["hook", "claude"], &[("ALT_FIELDS", "ctx,out,meter")], &input));
        let order = |s: &str| s.find("this output").unwrap() < s.find("| turn ").unwrap();
        assert!(n.contains("this output") && n.contains("| turn "), "{n:?}");
        assert_eq!(order(example), order(&n), "README: {example:?}\nreal: {n:?}");
    }

    #[test]
    fn inspector_pr12_readme_fields_list_names_meter() {
        let readme = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md")).unwrap();
        let fields = readme.lines().find(|l| l.starts_with("- Fields:")).expect("README Fields line");
        assert!(fields.contains("meter"), "{fields}");
    }

    #[test]
    fn inspector_pr12_test_suite_runs_with_the_note_log_off() {
        assert!(
            std::env::var_os("ALT_NO_LOG").is_some(),
            "cargo test spawns `alt hook` from files that do not set ALT_NO_LOG, so the suite appends notes to the developer's real alt-emissions.jsonl"
        );
    }
}

/// Inspector tests for pr12b.
mod pr12b {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("alt-insp12b-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("projects")).unwrap();
        d
    }

    fn run(dir: &Path, cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
        c.args(args)
            .current_dir(cwd)
            .env_remove("ALT_BUDGET_5H")
            .env_remove("ALT_BUDGET_7D")
            .env_remove("ALT_FIELDS")
            .env_remove("ALT_CONTEXT_WINDOW")
            .env_remove("ALT_PRICE")
            .env_remove("ALT_GAIN_DAYS")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env("ALT_NO_LOG", "1")
            .env("CLAUDE_CONFIG_DIR", dir)
            .env("ALT_CACHE", dir.join("cache.json"))
            .env("XDG_CACHE_HOME", dir)
            .env("LOCALAPPDATA", dir);
        for (k, v) in envs {
            c.env(k, v);
        }
        let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(b"").unwrap();
        ch.wait_with_output().unwrap()
    }

    fn assistant(id: &str, ts: &str, input: u64, out: u64) -> String {
        format!(r#"{{"type":"assistant","timestamp":"{ts}","message":{{"id":"{id}","usage":{{"input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{out}}}}}}}"#)
    }

    fn two_turn_log(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, [assistant("m1", "2026-01-01T00:00:00Z", 100, 1), assistant("m2", "2026-01-01T00:00:05Z", 200, 2)].join("\n")).unwrap();
    }

    fn slash(p: &Path) -> String {
        p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/")
    }

    #[test]
    fn inspector_pr12b_meter_command_prints_the_meter_whatever_alt_fields_says() {
        let d = scratch("fields");
        let log = d.join("projects").join("p").join("s1.jsonl");
        two_turn_log(&log);
        for fields in ["ctx", "5h", ""] {
            let o = run(&d, &d, &["meter", &slash(&log)], &[("ALT_FIELDS", fields)]);
            let out = String::from_utf8_lossy(&o.stdout);
            assert_eq!(o.status.code(), Some(0), "ALT_FIELDS={fields:?} stderr: {}", String::from_utf8_lossy(&o.stderr));
            assert!(out.contains("turn 2 | total in 300 (cached 0) out 3"), "ALT_FIELDS={fields:?}: `alt meter` must print the session meter, got {out:?}");
        }
    }

    #[test]
    fn inspector_pr12b_meter_without_a_log_for_this_project_does_not_show_another_projects_session() {
        let d = scratch("otherproj");
        two_turn_log(&d.join("projects").join("some-other-project").join("s1.jsonl"));
        let cwd = d.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let o = run(&d, &cwd, &["meter"], &[("ALT_FIELDS", "meter")]);
        assert_eq!(o.status.code(), Some(1), "README and the code comment say `alt meter` reads the current project's newest log; got stdout {:?}", String::from_utf8_lossy(&o.stdout));
        assert!(o.stdout.is_empty(), "{:?}", String::from_utf8_lossy(&o.stdout));
    }

    #[test]
    fn inspector_pr12b_alt_gain_days_setting_is_documented_or_absent() {
        let readme = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md")).unwrap();
        let d = scratch("gaindays");
        let o = run(&d, &d, &["gain"], &[("ALT_GAIN_DAYS", "3")]);
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(
            readme.contains("ALT_GAIN_DAYS") || out.contains("last 30 days"),
            "alt gain reads ALT_GAIN_DAYS but the README never names it: {out:?}"
        );
    }

    #[test]
    fn inspector_pr12b_alt_md_says_what_alt_meter_reports_inside_a_subagent() {
        let md = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("ALT.md")).unwrap();
        let line = md.lines().find(|l| l.contains("alt meter")).expect("ALT.md names alt meter");
        assert!(
            line.to_lowercase().contains("subagent"),
            "a subagent's shell inherits the main session's CLAUDE_CODE_SESSION_ID, so `alt meter` there reports the main session while the subagent's own note reports the subagent; ALT.md calls it the current session meter: {line:?}"
        );
    }
}


/// Inspector tests for pr12c.
mod pr12c {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("alt-insp12c-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("projects")).unwrap();
        std::fs::create_dir_all(d.join("xdg")).unwrap();
        d
    }

    fn run(dir: &Path, args: &[&str], envs: &[(&str, &str)], stdin: &str) -> Output {
        let xdg = dir.join("xdg");
        let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
        c.args(args)
            .current_dir(dir)
            .env_remove("ALT_BUDGET_5H")
            .env_remove("ALT_BUDGET_7D")
            .env_remove("ALT_FIELDS")
            .env_remove("ALT_CONTEXT_WINDOW")
            .env_remove("ALT_PRICE")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env("ALT_NO_LOG", "1")
            .env("CLAUDE_CONFIG_DIR", dir)
            .env("ALT_CACHE", dir.join("cache.json"))
            .env("XDG_CACHE_HOME", &xdg)
            .env("LOCALAPPDATA", &xdg);
        for (k, v) in envs {
            c.env(k, v);
        }
        let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        ch.wait_with_output().unwrap()
    }

    fn one_turn_log(path: &Path) {
        std::fs::write(path, r#"{"type":"assistant","timestamp":"2026-01-01T00:00:00Z","message":{"id":"m1","usage":{"input_tokens":100,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":1}}}"#).unwrap();
    }

    fn context(o: &Output) -> String {
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string()
    }

    fn slash(p: &Path) -> String {
        p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/")
    }

    #[test]
    fn inspector_pr12c_hook_with_logging_off_and_a_moved_cache_creates_no_cache_dir() {
        let d = scratch("nolog");
        let t = d.join("t.jsonl");
        one_turn_log(&t);
        let input = format!(r#"{{"transcript_path":"{}"}}"#, slash(&t));
        let o = run(&d, &["hook", "claude"], &[("ALT_FIELDS", "meter")], &input);
        assert!(context(&o).contains("turn 1 |"), "{:?}", context(&o));
        assert!(
            !d.join("xdg").join("alt").exists(),
            "ALT_NO_LOG=1 and ALT_CACHE elsewhere, yet the hook created alt/ in the user's cache directory"
        );
    }

    #[test]
    fn inspector_pr12c_readme_fields_list_follows_the_note_order() {
        let readme = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md")).unwrap();
        let line = readme.lines().find(|l| l.starts_with("- Fields:")).expect("README Fields line");
        let list: Vec<&str> = line.split("comma list of ").nth(1).expect("comma list").split('.').next().unwrap().split(',').map(str::trim).collect();
        let pos = |n: &str| list.iter().position(|f| *f == n).unwrap_or_else(|| panic!("{n} missing from {list:?}"));
        let d = scratch("order");
        let t = d.join("t.jsonl");
        one_turn_log(&t);
        let input = format!(r#"{{"transcript_path":"{}","tool_response":"abcdefgh"}}"#, slash(&t));
        let n = context(&run(&d, &["hook", "claude"], &[("ALT_FIELDS", "ctx,cache,out,meter")], &input));
        let meter_first = n.find("| turn ").expect("meter in note") < n.find("this output").expect("out in note");
        assert_eq!(pos("meter") < pos("out"), meter_first, "README lists {list:?} but the note reads {n:?}");
    }
}


/// Inspector tests for pr12d.
mod pr12d {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("alt-insp12d-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("projects")).unwrap();
        d
    }

    fn run(dir: &Path, cwd: &Path, args: &[&str], envs: &[(&str, &str)], stdin: &str) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
        c.args(args)
            .current_dir(cwd)
            .env_remove("ALT_BUDGET_5H")
            .env_remove("ALT_BUDGET_7D")
            .env_remove("ALT_FIELDS")
            .env_remove("ALT_CONTEXT_WINDOW")
            .env_remove("ALT_PRICE")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env("ALT_NO_LOG", "1")
            .env("CLAUDE_CONFIG_DIR", dir)
            .env("ALT_CACHE", dir.join("cache.json"))
            .env("XDG_CACHE_HOME", dir)
            .env("LOCALAPPDATA", dir)
            .env("HOME", dir)
            .env("USERPROFILE", dir);
        for (k, v) in envs {
            c.env(k, v);
        }
        let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        ch.wait_with_output().unwrap()
    }

    fn assistant(id: &str, ts: &str, input: u64, out: u64) -> String {
        format!(r#"{{"type":"assistant","timestamp":"{ts}","message":{{"id":"{id}","role":"assistant","content":[{{"type":"text","text":"x"}}],"usage":{{"input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{out}}}}}}}"#)
    }

    fn context(o: &Output) -> String {
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string()
    }

    fn slash(p: &Path) -> String {
        p.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/")
    }

    fn doc(name: &str) -> String {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(name)).unwrap()
    }

    #[test]
    fn inspector_pr12d_readme_gain_example_notes_line_is_what_alt_prints() {
        let d = scratch("gainnotes");
        let proj = d.join("projects").join("p");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("with1.jsonl"), assistant("m1", "2026-01-01T00:00:00Z", 100, 1)).unwrap();
        std::fs::create_dir_all(d.join("alt")).unwrap();
        let line = "{\"ts\":1767225500.0,\"session\":\"with1\",\"mode\":\"tool\",\"chars\":170}\n";
        std::fs::write(d.join("alt").join("alt-emissions.jsonl"), line.repeat(214)).unwrap();
        let o = run(&d, &d, &["gain", "--days", "36500"], &[], "");
        let out = String::from_utf8_lossy(&o.stdout);
        let real = out.lines().find(|l| l.starts_with("notes sent: 214,")).unwrap_or_else(|| panic!("no notes line: {out:?}"));
        let readme = doc("README.md");
        let example = readme.lines().map(str::trim).find(|l| l.starts_with("notes sent:")).expect("README gain example notes line");
        assert_eq!(example, real, "README's gain example shows a token total alt cannot print for 214 notes of 42 tok");
    }

    #[test]
    fn inspector_pr12d_readme_says_alt_meter_prefers_the_shells_own_session() {
        let d = scratch("ownsess");
        let other = d.join("projects").join("other-project");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("sess-a.jsonl"), [assistant("m1", "2026-01-01T00:00:00Z", 100, 1), assistant("m2", "2026-01-01T00:00:05Z", 200, 2)].join("\n")).unwrap();
        let cwd = d.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let o = run(&d, &cwd, &["meter"], &[("ALT_FIELDS", "meter"), ("CLAUDE_CODE_SESSION_ID", "sess-a")], "");
        let out = String::from_utf8_lossy(&o.stdout);
        let readme = doc("README.md");
        let line = readme.lines().find(|l| l.contains("`alt meter`")).expect("README names alt meter").to_lowercase();
        if out.contains("turn 2 | total in 300") {
            assert!(
                line.contains("claude_code_session_id") || line.contains("session id"),
                "alt meter printed another project's session named by CLAUDE_CODE_SESSION_ID, but README says it reads the newest log of the current project: {line:?}"
            );
        }
    }

    #[test]
    fn inspector_pr12d_alt_md_defines_the_meter_turn_apart_from_the_prompt_turn() {
        let d = scratch("turnword");
        let t = d.join("t.jsonl");
        let mut lines = vec![r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":"do it"}}"#.to_string()];
        for i in 0..3 {
            lines.push(format!(r#"{{"type":"assistant","timestamp":"2026-01-01T00:00:0{}Z","message":{{"id":"m{i}","role":"assistant","content":[{{"type":"tool_use","id":"t{i}","name":"Bash","input":{{}}}}],"usage":{{"input_tokens":100,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":10}}}}}}"#, i + 1));
            lines.push(format!(r#"{{"type":"user","timestamp":"2026-01-01T00:00:0{}Z","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t{i}","content":"ok"}}]}}}}"#, i + 1));
        }
        lines.push(assistant("m9", "2026-01-01T00:00:09Z", 100, 10));
        std::fs::write(&t, lines.join("\n")).unwrap();
        let input = format!(r#"{{"transcript_path":"{}","prompt":"next"}}"#, slash(&t));
        let n = context(&run(&d, &d, &["hook", "claude", "--prompt"], &[("ALT_FIELDS", "meter,out")], &input));
        assert!(n.contains("last turn spent"), "{n:?}");
        if n.contains("[alt] turn 4 |") {
            let md = doc("ALT.md");
            let meter: Vec<&str> = md.lines().filter(|l| l.contains("session meter")).collect();
            assert!(
                meter.iter().any(|l| l.to_lowercase().contains("response")),
                "one user prompt shows as \"turn 4\" beside \"last turn spent\", where ALT.md uses turn for a user prompt; ALT.md never says the meter counts model responses: {meter:?} note: {n:?}"
            );
        }
    }

    #[test]
    fn inspector_pr12d_gemini_alt_md_does_not_send_the_model_to_claude_logs() {
        let d = scratch("gemini");
        let settings = d.join(".gemini").join("settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let o = run(&d, &d, &["init", "--agent", "gemini", &slash(&settings)], &[], "");
        assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
        let md = std::fs::read_to_string(d.join(".gemini").join("ALT.md")).unwrap();
        if let Some(line) = md.lines().find(|l| l.contains("alt meter")) {
            assert!(
                line.contains("Claude"),
                "alt init --agent gemini installs ALT.md telling the model to run `alt meter`, which only reads Claude Code logs: {line:?}"
            );
        }
    }
}



/// Inspector tests for pr12e.
mod pr12e {
    use std::io::Write;
    use std::path::Path;
    use std::process::{Command, Output, Stdio};

    fn run(args: &[&str], envs: &[(&str, &str)], remove: &[&str]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
        c.args(args)
            .env_remove("ALT_BUDGET_5H")
            .env_remove("ALT_BUDGET_7D")
            .env_remove("ALT_FIELDS")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env("ALT_NO_LOG", "1");
        for k in remove {
            c.env_remove(k);
        }
        for (k, v) in envs {
            c.env(k, v);
        }
        let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        ch.stdin.take().unwrap().write_all(b"").unwrap();
        ch.wait_with_output().unwrap()
    }

    fn doc(name: &str) -> String {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(name)).unwrap()
    }

    #[test]
    fn inspector_pr12e_gain_without_a_log_dir_says_why_it_failed() {
        let d = std::env::temp_dir().join("alt-insp12e-nohome");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let o = run(&["gain"], &[("XDG_CACHE_HOME", &d.to_string_lossy()), ("LOCALAPPDATA", &d.to_string_lossy())], &["CLAUDE_CONFIG_DIR", "HOME", "USERPROFILE"]);
        assert_ne!(o.status.code(), Some(0), "stdout: {}", String::from_utf8_lossy(&o.stdout));
        assert!(
            !o.stderr.is_empty(),
            "alt gain exits {:?} with no output at all when no Claude config dir can be found; alt meter names the problem in the same case",
            o.status.code()
        );
    }

    #[test]
    fn inspector_pr12e_readme_agents_table_lists_the_meter_for_claude_code() {
        let readme = doc("README.md");
        let row = readme.lines().find(|l| l.starts_with("| Claude Code |")).expect("README Agents table row for Claude Code");
        assert!(
            row.to_lowercase().contains("meter"),
            "the session meter is on by default and only Claude Code has it, but the Agents table does not list it: {row:?}"
        );
    }

    #[test]
    fn inspector_pr12e_meter_has_no_field_that_nothing_reads() {
        let src = doc("src/usage.rs");
        let main = doc("src/main.rs");
        let gain = doc("src/gain.rs");
        let read_elsewhere = main.contains(".context") || gain.contains(".context");
        assert!(
            !src.contains("pub context: u64") || read_elsewhere,
            "usage::Meter::context is assigned in session_meter but no caller reads it; peak already carries what gain needs"
        );
    }
}



/// Inspector tests for pr12f.
mod pr12f {
    use std::path::PathBuf;
    use std::process::{Command, Output, Stdio};

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("alt-insp12f-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("projects").join("p")).unwrap();
        std::fs::create_dir_all(d.join("alt")).unwrap();
        d
    }

    fn gain(dir: &PathBuf, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_alt"))
            .arg("gain")
            .args(args)
            .current_dir(dir)
            .env_remove("ALT_BUDGET_5H")
            .env_remove("ALT_BUDGET_7D")
            .env_remove("ALT_FIELDS")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env("ALT_NO_LOG", "1")
            .env("CLAUDE_CONFIG_DIR", dir)
            .env("ALT_CACHE", dir.join("cache.json"))
            .env("XDG_CACHE_HOME", dir)
            .env("LOCALAPPDATA", dir)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    #[test]
    fn inspector_pr12f_gain_does_not_deny_notes_it_has_recorded() {
        let d = scratch("othercfg");
        let line = "{\"ts\":1767225500.0,\"session\":\"sess-from-another-config-dir\",\"mode\":\"tool\",\"chars\":170}\n";
        std::fs::write(d.join("alt").join("alt-emissions.jsonl"), line.repeat(3)).unwrap();
        let o = gain(&d, &["--days", "36500"]);
        let out = String::from_utf8_lossy(&o.stdout);
        assert!(
            !out.contains("no notes recorded") && !out.contains("Run a session with the hook installed first"),
            "the emissions log holds 3 notes inside the window (their session logs are under another CLAUDE_CONFIG_DIR, which README supports), yet alt gain says none were recorded and to install the hook: {out:?}"
        );
    }
}
