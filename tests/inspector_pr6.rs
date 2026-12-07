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
