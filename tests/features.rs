use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_alt");

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("alt-features-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn run(args: &[&str], env: &[(&str, &Path)], vars: &[(&str, &str)], stdin: &str) -> (Option<i32>, String) {
    let mut c = Command::new(BIN);
    c.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    for k in ["ALT_FIELDS", "ALT_CACHE", "ALT_BUDGET_5H", "ALT_BUDGET_7D", "ALT_SCAN_SECS", "CLAUDE_CONFIG_DIR"] {
        c.env_remove(k);
    }
    for (k, v) in env {
        c.env(k, v);
    }
    for (k, v) in vars {
        c.env(k, v);
    }
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let out = ch.wait_with_output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned())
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
fn fields_switch_individual_parts_off() {
    let d = scratch("fields");
    let cfg = config_with_log(&d, "cfg", 5000);
    let base = [("CLAUDE_CONFIG_DIR", cfg.as_path()), ("ALT_CACHE", &d.join("c.json"))];
    let (_, all) = run(&["hook", "claude"], &base, &[], "{}");
    let n = note(&all);
    assert!(n.contains("ctx ") && n.contains("this output") && n.contains("5h 5k") && n.contains("7d 5k") && n.contains("reset "), "{n}");
    let (_, some) = run(&["hook", "claude"], &base, &[("ALT_FIELDS", "5h, reset")], "{}");
    let n = note(&some);
    assert!(n.starts_with("[alt] 5h 5k | reset "), "{n}");
    assert!(!n.contains("ctx") && !n.contains("7d") && !n.contains("output"), "{n}");
    let (code, none) = run(&["hook", "claude"], &base, &[("ALT_FIELDS", "")], "{}");
    assert_eq!(code, Some(0));
    assert_eq!(none.trim(), "{}", "all fields off must add nothing");
}

#[test]
fn two_config_dirs_do_not_share_usage() {
    let d = scratch("twocfg");
    let home = d.join("home");
    fs::create_dir_all(&home).unwrap();
    let work = config_with_log(&d, "work", 3000);
    let arissa = config_with_log(&d, "arissa", 9000);
    let env = |cfg: &PathBuf| vec![("CLAUDE_CONFIG_DIR", cfg.clone()), ("XDG_CACHE_HOME", home.clone()), ("LOCALAPPDATA", home.clone())];
    let go = |cfg: &PathBuf| {
        let e = env(cfg);
        let e: Vec<(&str, &Path)> = e.iter().map(|(k, v)| (*k, v.as_path())).collect();
        note(&run(&["hook", "claude"], &e, &[], "{}").1)
    };
    assert!(go(&work).contains("5h 3k"));
    assert!(go(&arissa).contains("5h 9k"));
    assert!(go(&work).contains("5h 3k"), "work usage changed after arissa ran");
}

#[test]
fn gemini_hook_reads_llm_content_and_uses_its_event_name() {
    let d = scratch("gemini");
    let input = r#"{"tool_response":{"llmContent":"abcdefgh","returnDisplay":"zzzzzzzzzzzzzzzzzzzz"}}"#;
    let (code, out) = run(&["hook", "gemini"], &[("ALT_CACHE", &d.join("c.json"))], &[], input);
    assert_eq!(code, Some(0));
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "AfterTool");
    let n = v["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(n.contains("this output ~2 tok"), "{n}");
    assert!(!n.contains("5h"), "no usage logs are read for gemini yet: {n}");
}

#[test]
fn init_gemini_registers_after_tool_and_installs_instructions() {
    let d = scratch("initgem");
    let p = d.join("settings.json");
    fs::write(&p, r#"{"theme":"dark"}"#).unwrap();
    let (code, _) = run(&["init", "--agent", "gemini", p.to_str().unwrap()], &[], &[], "");
    assert_eq!(code, Some(0));
    let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
    assert_eq!(v["theme"], "dark");
    let cmd = v["hooks"]["AfterTool"][0]["hooks"][0]["command"].as_str().unwrap();
    assert!(cmd.ends_with("hook gemini"), "{cmd}");
    assert!(d.join("ALT.md").is_file());
    let _ = run(&["init", "--agent", "gemini", p.to_str().unwrap()], &[], &[], "");
    let mem = fs::read_to_string(d.join("GEMINI.md")).unwrap();
    assert_eq!(mem.matches("@ALT.md").count(), 1, "{mem:?}");
}

#[test]
fn init_claude_imports_alt_md_once_and_keeps_existing_memory() {
    let d = scratch("initclaude");
    let p = d.join("settings.json");
    fs::write(d.join("CLAUDE.md"), "# mine").unwrap();
    for _ in 0..2 {
        let (code, _) = run(&["init", p.to_str().unwrap()], &[], &[], "");
        assert_eq!(code, Some(0));
    }
    assert_eq!(fs::read_to_string(d.join("CLAUDE.md")).unwrap(), "# mine\n@ALT.md\n");
    assert!(fs::read_to_string(d.join("ALT.md")).unwrap().contains("[alt]"));
}
