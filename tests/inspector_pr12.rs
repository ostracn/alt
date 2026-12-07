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
