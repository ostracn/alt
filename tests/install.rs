use std::path::Path;
use std::process::Command;

fn alt(home: &Path, args: &[&str]) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_alt"))
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .output()
        .unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned())
}

fn home(tag: &str) -> std::path::PathBuf {
    let h = std::env::temp_dir().join(format!("alt-install-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&h);
    for d in [".claude", ".claude-work", ".claude-empty", ".other"] {
        std::fs::create_dir_all(h.join(d)).unwrap();
    }
    std::fs::write(h.join(".claude/settings.json"), r#"{"model":"x"}"#).unwrap();
    std::fs::write(h.join(".claude-work/settings.json"), "{}").unwrap();
    std::fs::write(h.join(".other/settings.json"), "{}").unwrap();
    h
}

fn has_hook(h: &Path, dir: &str) -> bool {
    std::fs::read_to_string(h.join(dir).join("settings.json")).unwrap_or_default().contains("hook claude")
}

#[test]
fn init_g_installs_only_the_default_dir() {
    let h = home("g");
    assert_eq!(alt(&h, &["init", "-g"]).0, 0);
    assert!(has_hook(&h, ".claude"));
    assert!(!has_hook(&h, ".claude-work"));
}

#[test]
fn init_all_finds_every_claude_profile_and_ignores_others() {
    let h = home("all");
    assert_eq!(alt(&h, &["init", "-g", "--all"]).0, 0);
    assert!(has_hook(&h, ".claude") && has_hook(&h, ".claude-work"));
    assert!(!has_hook(&h, ".claude-empty") && !has_hook(&h, ".other"));
    assert!(h.join(".claude-work/ALT.md").exists());
}

#[test]
fn dry_run_writes_nothing() {
    let h = home("dry");
    let (c, out) = alt(&h, &["init", "-g", "--all", "--dry-run"]);
    assert_eq!(c, 0);
    assert!(out.contains("would register"), "{out}");
    assert!(!has_hook(&h, ".claude") && !h.join(".claude/ALT.md").exists());
}

#[test]
fn uninstall_removes_alt_and_keeps_the_rest() {
    let h = home("un");
    alt(&h, &["init", "-g", "--all"]);
    std::fs::write(h.join(".claude/CLAUDE.md"), "mine\n@ALT.md\n").unwrap();
    assert_eq!(alt(&h, &["uninstall", "--all"]).0, 0);
    assert!(!has_hook(&h, ".claude") && !has_hook(&h, ".claude-work"));
    assert!(std::fs::read_to_string(h.join(".claude/settings.json")).unwrap().contains("\"model\""));
    assert_eq!(std::fs::read_to_string(h.join(".claude/CLAUDE.md")).unwrap(), "mine\n");
    assert!(!h.join(".claude/ALT.md").exists());
    // a second run has nothing to do and still succeeds
    assert_eq!(alt(&h, &["uninstall", "--all"]).0, 0);
}
