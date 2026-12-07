# Spike findings

Tested with `claude -p` and a PostToolUse hook (matcher `*`) running `alt hook claude`.

- **Reaches the model:** yes. Claude saw the note as
  `PostToolUse:Bash hook additional context: [alt] ctx 18293 tok | this output ~22 tok`.
  The harness adds the "PostToolUse:<Tool> hook additional context:" prefix itself.
- **Context tokens:** read correctly from the last `usage` entry in the transcript.
- **Latency:** about 50 ms per call for the release binary, measured over 50 calls in one shell loop.
- **Not yet checked:** whether the note is shown in the interactive terminal; that the bytes are
  replayed unchanged on later requests (prefix-stability test); whether it changes model behavior (A/B test).
