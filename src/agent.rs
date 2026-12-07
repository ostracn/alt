use serde_json::{json, Value};

/// What the core needs from an agent's hook payload.
#[derive(Debug, Default, PartialEq)]
pub struct HookInput {
    pub output_chars: usize,
    /// Id of the finished subagent when this call was a subagent hand-back.
    pub subagent_id: Option<String>,
    /// Set when the hook fires inside a subagent: its own log holds that thread's context.
    pub agent_id: Option<String>,
    pub transcript: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Agent {
    Claude,
    Gemini,
}

/// Length of the text the model sees: string leaves only, not JSON keys or escaping.
fn text_len(v: &Value) -> usize {
    match v {
        Value::String(s) => s.chars().count(),
        Value::Array(a) => a.iter().map(text_len).sum(),
        Value::Object(o) => o.values().map(text_len).sum(),
        Value::Null => 0,
        other => other.to_string().len(),
    }
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Gemini => "gemini",
        }
    }

    /// Name of the post-tool hook event in the agent's settings.
    pub fn event(self) -> &'static str {
        match self {
            Agent::Claude => "PostToolUse",
            Agent::Gemini => "AfterTool",
        }
    }

    /// Where the agent keeps its settings, given the user's home directory.
    pub fn settings_path(self, home: &std::path::Path) -> std::path::PathBuf {
        match self {
            Agent::Claude => std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"))
                .join("settings.json"),
            Agent::Gemini => home.join(".gemini").join("settings.json"),
        }
    }

    /// Instruction file name and the memory file that should import it, if the agent has one.
    pub fn memory_file(self) -> Option<&'static str> {
        match self {
            Agent::Claude => Some("CLAUDE.md"),
            Agent::Gemini => Some("GEMINI.md"),
        }
    }

    pub fn from_name(n: &str) -> Option<Agent> {
        match n {
            "claude" => Some(Agent::Claude),
            "gemini" => Some(Agent::Gemini),
            _ => None,
        }
    }

    /// Read the agent's post-tool hook JSON.
    pub fn parse(self, v: &Value) -> HookInput {
        let transcript = v.get("transcript_path").and_then(Value::as_str).map(String::from);
        match self {
            Agent::Gemini => {
                let r = v.get("tool_response").unwrap_or(&Value::Null);
                // Gemini returns the model-facing text as llmContent; returnDisplay is for the user.
                let seen = r.get("llmContent").unwrap_or(r);
                HookInput { output_chars: text_len(seen), subagent_id: None, agent_id: None, transcript }
            }
            Agent::Claude => {
                let out = v.get("tool_response").unwrap_or(&Value::Null);
                let chars = text_len(out);
                HookInput {
                    output_chars: chars,
                    agent_id: v.get("agent_id").and_then(Value::as_str).map(String::from),
                    subagent_id: out.get("agentId").and_then(Value::as_str).filter(|_| out.get("totalTokens").and_then(Value::as_u64).is_some()).map(String::from),
                    transcript: v.get("transcript_path").and_then(Value::as_str).map(String::from),
                }
            }
        }
    }

    /// Event that fires when the user submits a prompt, if the agent has one wired up.
    pub fn prompt_event(self) -> Option<&'static str> {
        match self {
            Agent::Claude => Some("UserPromptSubmit"),
            Agent::Gemini => None,
        }
    }

    /// Wrap the note in the hook output format for the given event.
    pub fn render_for(self, event: &str, note: &str) -> Value {
        json!({"hookSpecificOutput": {"hookEventName": event, "additionalContext": note}})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_round_trip() {
        let v = json!({"tool_response": "abcd", "transcript_path": "/t.jsonl"});
        let i = Agent::Claude.parse(&v);
        assert_eq!(i, HookInput { output_chars: 4, subagent_id: None, agent_id: None, transcript: Some("/t.jsonl".into()) });
        assert_eq!(Agent::Claude.render_for("PostToolUse", "n")["hookSpecificOutput"]["additionalContext"], "n");
        assert_eq!(Agent::Claude.parse(&Value::Null), HookInput::default());
        assert_eq!(Agent::from_name("nope"), None);
    }

    #[test]
    fn gemini_reads_llm_content_and_names_its_event() {
        let v = json!({"tool_response": {"llmContent": "abcdefgh", "returnDisplay": "x".repeat(100)}});
        assert_eq!(Agent::Gemini.parse(&v).output_chars, 8);
        let out = Agent::Gemini.render_for("AfterTool", "n");
        assert_eq!(out["hookSpecificOutput"]["hookEventName"], "AfterTool");
        assert_eq!(Agent::Gemini.parse(&json!({"tool_response": "abcd"})).output_chars, 4);
        assert_eq!(Agent::from_name("gemini"), Some(Agent::Gemini));
    }
}
