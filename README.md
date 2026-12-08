# ALT

Allocation & Limit Tracker.

ALT adds a short usage note to an AI coding agent's tool results: context size, output size, token use in the 5-hour and 7-day windows, when the limit will be reached, and when the window resets. It works from the agent's own session logs. It needs no other service and has one dependency, serde_json.

alt is an independent community tool. It is not affiliated with or endorsed by Anthropic or any other agent vendor. Product names belong to their owners.

## Install

Linux, macOS, WSL, or Git Bash on Windows, with the install script:

    curl -fsSL https://raw.githubusercontent.com/ostracn/alt/main/install.sh | sh

It downloads the latest release binary into `~/.local/bin` (`ALT_INSTALL_DIR` changes that). With a Rust toolchain you can build instead:

    cargo install --git https://github.com/ostracn/alt --locked

Then plug it into your agent:

    alt init -g                 # Claude Code, the config dir in use (CLAUDE_CONFIG_DIR, else ~/.claude)
    alt init -g --all           # also every other ~/.claude* profile folder
    alt init -g --dry-run       # show what would change, write nothing
    alt init --agent gemini     # Gemini CLI
    alt uninstall [--all]       # remove the hook, the @ALT.md import and ALT.md

alt init adds the post-tool hook to the agent's settings file, writes ALT.md next to it and imports it from the agent's memory file (CLAUDE.md or GEMINI.md). It keeps your other settings. Run it twice and nothing changes. Pass a settings path to target any other config dir, for example `alt init ~/.almnc/profile/work/settings.json`. Restart the agent afterwards.

Prebuilt binaries come from the release workflow when a `v*` tag is pushed. A winget package is not published yet.

## What the note shows

    [alt] ctx 18293 tok | this output ~22 tok | 5h 1.2M (62%) | limit ~02:30Z | reset 06:01Z

- ctx: exact context size from the last usage entry in the transcript.
- ~ figures: estimates at about 4 characters per token.
- 5h, 7d: tokens used in the window, summed from the session logs. A percentage is added when a budget is set.
- reset: a window starts at its first request and lasts 5 hours; the next request after it ends starts a new one. Reset is the end of the window now running, and the 5h total counts only that window.
- The limit forecast needs the window to be 10 minutes old: a rate taken from the first request alone says nothing.
- Percentages and the limit forecast need a budget, because the plan's real limit is not in any local file. Set ALT_BUDGET_5H and ALT_BUDGET_7D (tokens).
- When a foreground subagent finishes, the note says `subagent spent 14k tok` (its own log, counted like the 5h figure; the size is shown instead if that log is missing) in place of the output size. A background subagent has no total at launch, so it shows the output size. The note is added after the subagent message, which is left unchanged.
- `cache warm` or `cache cold`: the prompt cache lasts 5 minutes or 1 hour after a request, depending on the latest cache write recorded in the transcript. The field says whether the last request is still inside that time. It is read from the transcript, not from the API, and inside a subagent from that subagent's own log.
- Behaviour check: in 5 paired runs of a read-a-large-file task, with and without alt, the model used the same tools and cost the same within noise, so the note did not visibly change its choices on that task.
- Usage counts input, output and cache-creation tokens. Cache reads are left out of the 5h and 7d totals (they are cheap) but are included in ctx.
- Times are UTC.
- Fields: ALT_FIELDS picks which parts appear, as a comma list of ctx,cache,meter,out,5h,7d,limit,reset. Unset means all. An empty value adds nothing.
- Several Claude config dirs: set CLAUDE_CONFIG_DIR per session. Each dir gets its own cache file. Dirs that symlink their projects folder to one place share the same logs, so they show the same totals.
- Speed: logs are read incrementally into a cache in your user cache directory (ALT_CACHE to move it). The log folder is rescanned at most every 30 seconds (ALT_SCAN_SECS); in between, a call reads only the cache, about 100 ms. The first call after install reads all 7 days of logs and can take seconds.

## Prompt mode

By default the note follows every tool call. `alt init --mode prompt` moves it to every user prompt instead (Claude's `UserPromptSubmit` hook; the other mode's hook is removed, `--mode tool` switches back). The note has the same fields, except that the output size is replaced by `last turn spent N tok`: what the previous answered turn cost, counted like the 5h figure. The turn figure appears once a turn has finished; the other fields are added from the first prompt.

The model receives it as a separate "UserPromptSubmit hook additional context" block beside your message, not inside it and not inside any tool result. Claude Code passes hook context to the model only, but whether your own terminal also shows it depends on the version and on verbose or transcript mode.

## Session meter

The note carries a session meter in every mode: turn number, total input with its cached share, output, cost and minutes elapsed. Modes only decide where the note goes (after each tool call, or on each user prompt).

    [alt] ctx 57507 / 60000 tok | cache warm | turn 6 | total in 247,275 (cached 216,624) out 9,334 | $1.20 | 4.2 min elapsed | this output ~22 tok | 5h 1.2M | reset 06:01Z

A turn is one model response in the session transcript. Totals are the session's own (a subagent's hooks read the subagent's log). The context window and the price are not in any local log, so they are optional: `ALT_CONTEXT_WINDOW` (tokens) adds "/ N" to ctx, and `ALT_PRICE="in,cached,write,out"` (USD per million tokens) adds the cost. Without them those parts are left out rather than guessed. `meter` is a field name for `ALT_FIELDS`.

The model can also ask for the meter whenever it likes: `alt meter` prints it for the session named by `CLAUDE_CODE_SESSION_ID` (which Claude Code sets in the shells it starts), else the newest log of the current project, or for a log path you give.

## Gain

`alt gain [--days N]` reports whether sessions that carried alt's notes ran differently from those that did not. alt logs each note it sends (session, mode, size, in `alt/alt-emissions.jsonl` in your cache directory; `ALT_NO_LOG=1` stops that). It then measures every Claude session log in the window and compares, by median, sessions with notes against sessions without them that began after the first note: turns, peak context, tokens per session and per turn. It also reports how many tokens the notes themselves added.

    alt gain, last 30 days (medians)
    notes sent: 214, about 9k tok in total (42 tok each)
    sessions of 3+ turns: 12 with alt, 31 without (since the first note)

                        with alt   without   change
    peak context             58k       75k     -23%

Sessions differ in task, so this is a comparison and not proof of cause; the report says how many sessions each side has.


## Agents

| Agent | Status |
| --- | --- |
| Claude Code | supported: context, cache warm or cold, session meter, output size, 5h and 7d usage, reset, forecast |
| Gemini CLI | hook adapter (AfterTool): output size only. It has no usage-log reader yet, and the adapter is untested against a real Gemini CLI |
| others | planned, one adapter each in src/agent.rs |

An agent needs a post-tool hook that can add text to a tool result.

## Proof

`proof/` drives the release binary end to end against scratch config dirs and synthetic session logs, and writes readable snapshots to `proof/snapshots/`: install and uninstall, accuracy of every figure against independent arithmetic, overhead, robustness, and what the note does and does not prove.

    cargo build --release && cargo run --release --example proof

`PROOF_QUICK=1` uses smaller corpora and `PROOF_NO_LIVE=1` skips the small comparison with the real Claude CLI. CI runs it in quick mode without the live part.

## License

Apache-2.0. See [LICENSE](LICENSE).
