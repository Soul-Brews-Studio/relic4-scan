# Contracts: what each agent's transcripts must become

`tests/contracts.rs` runs the real indexer over one small made-up home per agent and compares every row and every
session with the `expected.json` beside it. Run it with `cargo test --release --locked --test contracts`.

| Folder in `tests/fixtures/` | What it holds |
|---|---|
| `claude` | a main session and a subagent; a response with rows on both sides of a Bangkok month's end; messages that came while the agent worked |
| `codex` | a current rollout (`token_usage_record` lines), and an older one archived as `.jsonl.zst` (only `token_count`) |
| `omp` | a main session, during which omp was updated, and a subagent named for its task |
| `omx` | a turns log: not a transcript, so no rows (the conversation is in the `.codex` sessions omx drives) |

Every transcript there also has one line with a byte that is not UTF-8 and a last line cut half way. The broken line gives
no row, is counted (`bad_lines` in the run report and `_scans.jsonl`), and the rows after it are there. The cut line is
not counted: its agent is still writing it. When it is complete, the next run adds its rows and nothing else.

## The files

- `*.jsonl.txt` is a transcript as the agent writes it. `<FF>` stands for the bad byte. The names end in `.txt` and the
  agent's folder is made by the test, so an index of a machine with this repository on it never picks the fixtures up.
- `expected.json` is written by hand from the transcript, not copied from the output. `at` is the fixture's file and line,
  and a column that is NULL is left out.
- `unknown_types` in it is what the run must count as record types the parser does not know (left out: none).
- `known_gaps` in it lists where the output is wrong today, word for word as the test prints it. Fixing the parser makes the
  test fail until the entry is removed.

The omp fixture has the line types and the `title`, `session` and `runtime` fields seen in real omp files (#106). The rest of its
lines is the fields the parser reads, not copied from a real file.

## A new agent

1. Look at real files of the agent and write a short made-up transcript with the same fields in `tests/fixtures/<agent>/`: user
   and assistant text, thinking, a tool call with its result, a failed tool, model and tokens where it records them.
   No real content.
2. Write `expected.json` from it, and add a `#[test]` that calls `contract("<agent>")`.
3. Make it pass: the home's name in `src/scan.rs`, the first lines in `src/sniff.rs`, the lines in `src/engine.rs`, the paths in
   `src/meta/rules.rs`. List the agent's record types in `src/drift.rs`.

## What these tests do not see

They catch a change in this parser. They cannot see that an agent changed its format: the fixtures stay as they are.
Every run counts that on the real files instead.

## When a record type shows up

A run that reads lines of a type the parser does not know says so on stderr, and in `unknown_types` of the run report and
of its line in `_scans.jsonl`: `{"codex response_item/new_item": 185}`. The key is the agent and the line's `type`,
for Codex with the `payload.type`, for Claude and omp with the type of a content block (`claude assistant/<block>`).
`(no type)` is a line without one. Of a line with unknown blocks, each block counts. A line is counted by the run that
reads it, so the next run is silent until new ones come.
At most 40 types are named; the lines of the others are counted together under `(more types)`.

1. Look at real lines of that type: which fields, how long, and does another line say the same? Compare with the rows of every type, and
   look for the text inside longer rows too: #117 compared with `user` lines only and missed the copies in `api-request-blob`.
2. It holds conversation that no other line has: read it in `src/engine.rs`, add a line of it to the fixture and its row to
   `expected.json`, then list the type in `src/drift.rs`.
3. It holds none, or repeats another line: list it in `src/drift.rs`. Codex `response_item/agent_message` is one (#131).
4. It holds conversation and nobody has written the reading yet: leave it out of the list, so it keeps showing up. Today that is
   Claude `declined-call`.

Only these keys are looked at. A new field, a new kind of Claude `attachment` or `system` line, or a new item inside a
Codex `item_completed` is not seen. The omp list is the types found on one machine that has it; Gemini, thClaws and Grok Bot
files were not looked at, so there only the types the parser reads are known.
