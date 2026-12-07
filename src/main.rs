use serde_json::{json, Value};
use std::io::Read;

/// Rough token estimate: about 4 characters per token.
fn est_tokens(v: &Value) -> usize {
    let s = match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    s.chars().count().div_ceil(4)
}

/// Context size from the last assistant usage entry in the transcript.
fn context_tokens(path: &str) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().rev().find_map(|l| {
        let v: Value = serde_json::from_str(l).ok()?;
        let u = v.get("message")?.get("usage")?;
        let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        Some(g("input_tokens") + g("cache_read_input_tokens") + g("cache_creation_input_tokens"))
    })
}

fn hook() -> i32 {
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return 0;
    }
    let v: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let out = est_tokens(v.get("tool_response").unwrap_or(&Value::Null));
    let ctx = v
        .get("transcript_path")
        .and_then(Value::as_str)
        .and_then(context_tokens)
        .map(|c| c.to_string())
        .unwrap_or_else(|| "?".into());
    let note = format!("[alt] ctx {ctx} tok | this output ~{out} tok");
    println!(
        "{}",
        json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": note}})
    );
    0
}

/// Register the PostToolUse hook in a Claude Code settings.json (idempotent).
fn init(path: &str) -> i32 {
    let exe = std::env::current_exe().map(|p| p.display().to_string().replace('\\', "/")).unwrap_or_else(|_| "alt".into());
    let cmd = format!("{exe} hook claude");
    let mut root: Value = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    let arr = root["hooks"]["PostToolUse"].take();
    let mut arr = arr.as_array().cloned().unwrap_or_default();
    let present = arr.iter().any(|e| e.to_string().contains("hook claude") && e.to_string().contains("alt"));
    if !present {
        arr.push(json!({"matcher": "*", "hooks": [{"type": "command", "command": cmd}]}));
    }
    root["hooks"]["PostToolUse"] = Value::Array(arr);
    if let Some(dir) = std::path::Path::new(path).parent() { let _ = std::fs::create_dir_all(dir); }
    match std::fs::write(path, serde_json::to_string_pretty(&root).unwrap()) {
        Ok(_) => { println!("{} {path}", if present { "already registered in" } else { "registered in" }); 0 }
        Err(e) => { eprintln!("write failed: {e}"); 1 }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["hook", "claude"] => hook(),
        ["init", path] => init(path),
        _ => {
            eprintln!("usage: alt hook claude | alt init <settings.json>");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_rounds_up_by_four_chars() {
        assert_eq!(est_tokens(&json!("abcde")), 2);
        assert_eq!(est_tokens(&json!("")), 0);
    }

    #[test]
    fn context_uses_last_usage_entry() {
        let p = std::env::temp_dir().join("alt-test-transcript.jsonl");
        std::fs::write(&p, concat!(
            r#"{"message":{"usage":{"input_tokens":1,"cache_read_input_tokens":2}}}"#, "\n",
            r#"{"message":{"usage":{"input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":5}}}"#, "\n",
            r#"{"type":"user"}"#, "\n")).unwrap();
        assert_eq!(context_tokens(p.to_str().unwrap()), Some(35));
    }
}
