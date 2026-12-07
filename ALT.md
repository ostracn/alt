# ALT

After each tool call a line like the one below is added to your context:

    [alt] ctx 18293 tok | this output ~22 tok | 5h 1.2M (62%) | limit ~02:30Z | reset 06:01Z

- ctx is the exact context size. Figures marked with ~ are estimates (about 4 characters per token).
- 5h and 7d are tokens used in those windows. A percentage and the limit forecast appear only when a budget is set (ALT_BUDGET_5H, ALT_BUDGET_7D, in tokens).
- "cache warm" or "cache cold": whether the prompt cache is still alive (it lasts 5 minutes or 1 hour after the last request, whichever the last cache write used). A cold cache means the next turn re-reads the whole context at full price, so batch work before it goes cold.
- After a foreground subagent finishes, 'subagent spent N tok' replaces the output size: it is the subagent's own total tokens, counted like the 5h figure. Its report is unchanged above the note.
- A tool output stays in context and is re-read on every later turn, so its real cost is its size times the turns left.
- When an output is large (roughly over 5k tokens), re-run with a range, filter or narrower query instead of reading it whole.
- In prompt mode the line arrives once per user prompt, as hook context beside the user's message, and `last turn spent N tok` replaces the output size: it is what the previous turn cost.
- "turn N | total in I (cached C) out O | $cost | M min elapsed" is the session meter: running totals for this session. Here a turn is one model response, not one user prompt. The line may show "ctx X / W tok": W is the context window.
- In Claude Code, run `alt meter` in a shell at any time to read the session meter yourself (inside a subagent it reports the main session, while your own note shows the subagent's totals). Use these numbers to decide how to work: how much to read, when to narrow a query, when to batch calls.
- Do not repeat the line back to the user unless asked.
