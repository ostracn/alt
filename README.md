# ALT

Allocation & Limit Tracker.

ALT adds a short usage note to an AI coding agent's tool results: context size, output size, token use in the 5-hour and 7-day windows, when the limit will be reached, and when the window resets. It works from the agent's own session logs. It needs no other service and has one dependency, serde_json.

alt is an independent community tool. It is not affiliated with or endorsed by Anthropic or any other agent vendor. Product names belong to their owners.

## Install

    cargo install --path .
    alt init --agent claude     # or: alt init --agent gemini

alt init adds the post-tool hook to the agent's settings file, writes ALT.md next to it and imports it from the agent's memory file (CLAUDE.md or GEMINI.md). It keeps your other settings. Run it twice and nothing changes. Pass a settings path to target another config dir, for example `alt init ~/.claude-work/settings.json`.

## What the note shows

    [alt] ctx 18293 tok | this output ~22 tok | 5h 1.2M (62%) | limit ~02:30Z | reset 06:01Z

- ctx: exact context size from the last usage entry in the transcript.
- ~ figures: estimates at about 4 characters per token.
- 5h, 7d: tokens used in the window, summed from the session logs. A percentage is added when a budget is set.
- reset: a window starts at its first request and lasts 5 hours; the next request after it ends starts a new one. Reset is the end of the window now running, and the 5h total counts only that window.
- Percentages and the limit forecast need a budget, because the plan's real limit is not in any local file. Set ALT_BUDGET_5H and ALT_BUDGET_7D (tokens).
- When a foreground subagent finishes, the note says `subagent spent 14k tok` (its own log, counted like the 5h figure; the size is shown instead if that log is missing) in place of the output size. A background subagent has no total at launch, so it shows the output size. The note is added after the subagent message, which is left unchanged.
- `cache warm` or `cache cold`: the prompt cache lasts 5 minutes or 1 hour after a request, depending on the latest cache write recorded in the transcript. The field says whether the last request is still inside that time. It is read from the transcript, not from the API, and inside a subagent from that subagent's own log.
- Behaviour check: in 5 paired runs of a read-a-large-file task, with and without alt, the model used the same tools and cost the same within noise, so the note did not visibly change its choices on that task.
- Usage counts input, output and cache-creation tokens. Cache reads are left out of the 5h and 7d totals (they are cheap) but are included in ctx.
- Times are UTC.
- Fields: ALT_FIELDS picks which parts appear, as a comma list of ctx,cache,out,5h,7d,limit,reset. Unset means all. An empty value adds nothing.
- Several Claude config dirs: set CLAUDE_CONFIG_DIR per session. Each dir gets its own cache file. Dirs that symlink their projects folder to one place share the same logs, so they show the same totals.
- Speed: logs are read incrementally into a cache in your user cache directory (ALT_CACHE to move it). The log folder is rescanned at most every 30 seconds (ALT_SCAN_SECS); in between, a call reads only the cache, about 100 ms. The first call after install reads all 7 days of logs and can take seconds.

## Prompt mode

By default the note follows every tool call. `alt init --mode prompt` moves it to every user prompt instead (Claude's `UserPromptSubmit` hook; the other mode's hook is removed, `--mode tool` switches back). The note has the same fields, except that the output size is replaced by `last turn spent N tok`: what the previous answered turn cost, counted like the 5h figure. The turn figure appears once a turn has finished; the other fields are added from the first prompt.

The model receives it as a separate "UserPromptSubmit hook additional context" block beside your message, not inside it and not inside any tool result. Claude Code passes hook context to the model only, but whether your own terminal also shows it depends on the version and on verbose or transcript mode.

## Agents

| Agent | Status |
| --- | --- |
| Claude Code | supported: context, cache warm or cold, output size, 5h and 7d usage, reset, forecast |
| Gemini CLI | hook adapter (AfterTool): output size only. It has no usage-log reader yet, and the adapter is untested against a real Gemini CLI |
| others | planned, one adapter each in src/agent.rs |

An agent needs a post-tool hook that can add text to a tool result.

## License

Apache-2.0. See [LICENSE](LICENSE).
