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
