# ALT

After each tool call a line like `[alt] ctx 18293 tok | this output ~22 tok` is added to your context.

- `ctx` is the exact context size. `~` figures are estimates (about 4 characters per token).
- A tool output stays in context and is re-read on every later turn, so its real cost is its size times the turns left.
- When an output is large (roughly over 5k tokens), re-run with a range, filter or narrower query instead of reading it whole.
- Do not repeat the line back to the user unless asked.
