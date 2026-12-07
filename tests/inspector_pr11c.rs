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
