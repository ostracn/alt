use std::io::Write;
use std::process::{Command, Stdio};

fn run(input: &str, cache: &std::path::Path) -> String {
    let mut c = Command::new(env!("CARGO_BIN_EXE_alt"));
    c.args(["hook", "claude"]).env("CLAUDE_CONFIG_DIR", cache.parent().unwrap()).env("ALT_CACHE", cache).env("ALT_FIELDS", "out");
    c.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut ch = c.spawn().unwrap();
    ch.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    String::from_utf8(ch.wait_with_output().unwrap().stdout).unwrap()
}

/// The note is appended to each tool result and never edits earlier text, so one call's output
/// depends only on that call's own input: the same input twice gives byte-identical output.
#[test]
fn note_depends_only_on_its_own_input() {
    let d = std::env::temp_dir().join(format!("alt-prefix-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let c = d.join("c.json");
    let a = run(r#"{"tool_response":"abcdefgh"}"#, &c);
    let _other = run(r#"{"tool_response":"zzzzzzzzzzzzzzzz"}"#, &c);
    let b = run(r#"{"tool_response":"abcdefgh"}"#, &c);
    assert_eq!(a, b);
}
