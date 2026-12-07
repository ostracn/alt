use serde_json::{json, Value};

/// What the core needs from an agent's hook payload.
#[derive(Debug, Default, PartialEq)]
pub struct HookInput {
    pub output_chars: usize,
    pub transcript: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Agent {
    Claude,
}

impl Agent {
    pub fn from_name(n: &str) -> Option<Agent> {
        match n {
            "claude" => Some(Agent::Claude),
            _ => None,
        }
    }

    /// Read the agent's post-tool hook JSON.
    pub fn parse(self, v: &Value) -> HookInput {
        match self {
            Agent::Claude => {
                let out = v.get("tool_response").unwrap_or(&Value::Null);
                let chars = match out {
                    Value::Null => 0,
                    Value::String(s) => s.chars().count(),
                    o => o.to_string().chars().count(),
                };
                HookInput {
                    output_chars: chars,
                    transcript: v.get("transcript_path").and_then(Value::as_str).map(String::from),
                }
            }
        }
    }

    /// Wrap the note in the agent's hook output format.
    pub fn render(self, note: &str) -> Value {
        match self {
            Agent::Claude => json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": note}}),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_round_trip() {
        let v = json!({"tool_response": "abcd", "transcript_path": "/t.jsonl"});
        let i = Agent::Claude.parse(&v);
        assert_eq!(i, HookInput { output_chars: 4, transcript: Some("/t.jsonl".into()) });
        assert_eq!(Agent::Claude.render("n")["hookSpecificOutput"]["additionalContext"], "n");
        assert_eq!(Agent::Claude.parse(&Value::Null), HookInput::default());
        assert_eq!(Agent::from_name("nope"), None);
    }
}
