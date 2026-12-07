use std::fs;
use std::process::{Command, Stdio};

fn hook(cfg: &std::path::Path, cache: &std::path::Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_alt"))
        .args(["hook", "claude"])
        .env("CLAUDE_CONFIG_DIR", cfg)
        .env("ALT_CACHE", cache)
        .env_remove("ALT_BUDGET_5H")
        .env_remove("ALT_BUDGET_7D")
        .env("ALT_SCAN_SECS", "0")
        .env("ALT_FIELDS", "5h")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    v["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").to_string()
}

#[test]
fn cache_written_by_older_rules_is_rebuilt_not_trusted() {
    let d = std::env::temp_dir().join(format!("alt-cv-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    let proj = d.join("cfg/projects/p");
    fs::create_dir_all(&proj).unwrap();
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() - 60;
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
    fs::write(
        proj.join("s.jsonl"),
        format!("{{\"timestamp\":\"{y:04}-{mo:02}-{dd:02}T{:02}:{:02}:{:02}Z\",\"message\":{{\"id\":\"m\",\"usage\":{{\"input_tokens\":7000,\"output_tokens\":0}}}}}}\n", s / 3600, s % 3600 / 60, s % 60),
    )
    .unwrap();
    let cache = d.join("c.json");
    assert_eq!(hook(&d.join("cfg"), &cache), "[alt] 5h 7k");
    // Simulate a cache written by an older alt: no version, and its parsed readings are wrong (dropped).
    let mut v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&cache).unwrap()).unwrap();
    v.as_object_mut().unwrap().remove("version");
    v["entries"] = serde_json::json!({});
    fs::write(&cache, v.to_string()).unwrap();
    assert_eq!(hook(&d.join("cfg"), &cache), "[alt] 5h 7k", "an unversioned cache must be discarded and rescanned");
}
