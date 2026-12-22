# Contracts: what each agent's transcripts must become

`tests/contracts.rs` runs the real indexer over one small made-up home per agent and compares every row and every
session with the `expected.json` beside it. Run it with `cargo test --release --locked --test contracts`.

| Folder in `tests/fixtures/` | What it holds |
|---|---|
| `claude` | a main session and a subagent; rows on both sides of a Bangkok month's end |
| `codex` | a current rollout, and an older one archived as `.jsonl.zst` |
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
   `src/meta/rules.rs`.

## What these tests do not see

They catch a change in this parser. They cannot see that an agent changed its format: the fixtures stay as they are.
For that see issue #103.
