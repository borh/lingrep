# Progress reporting

`ling` writes progress to stderr, separate from stdout. With the default
`--progress auto`, `ling` can show a status line for deferred human output,
such as a `summarize` table, at the next count update after one second. Both
stdout and stderr must be terminals, and `TERM` must be set to a value other
than `dumb`. Under `auto`, `ling` writes no progress for streaming queries,
JSON, TSV, or redirected stdout. During artifact preparation with `--cache`,
`ling` can show status before streaming results begin.

```bash
# Progress on stderr; stdout bytes are unchanged.
ling matches --json --patterns patterns/discourse/sentence-final-expressions.lx \
  --progress always corpus/ >matches.jsonl

ling corpus build --dict-path "$LINGREP_DICTIONARY_PATH" \
  --output corpus.lingcorpus --progress always corpus/
```

With `--progress always`, `ling` shows the first available status immediately.
For deferred human output on capable terminals, `ling` redraws the status line
in place. Otherwise, it prints plain lines: at most one intermediate update
every five seconds plus the latest final count if it has not already been
printed. `--progress never` disables progress; warnings and errors remain
visible in every mode. A failed status erasure is ignored, and a failed
progress write does not fail the run. Select JSON diagnostics with `--json`.

Progress counts are not a substitute for the final `complete` protocol event.
