# AGENTS.md: ARRA Relic Scan, for AI agents

Instructions for an AI coding agent (Claude Code, Codex, Gemini CLI, Cursor, …) that is asked to install, build, run, query or
change ARRA Relic Scan. Humans: the [README](README.md) has the same facts at more length.

## What it is

`relic-scan` finds every AI-agent transcript on a machine (Claude Code, Codex, OMP, OMX, Gemini, Pi, thClaws: any `.claude`,
`.codex`, `.omp`, `.omx`, `.gemini`, `.pi` or `.thclaws` home, and backups or mirrors of them) and every oracle `ψ` vault. It
indexes the transcripts into one Parquet file per Bangkok month under `~/.relic-scan`, and serves a page to browse them on
`127.0.0.1` only. It never changes a transcript and makes no network calls, except `relic-scan export --to s3://…`, which you run yourself, and `relic-scan ops` / the Activity view, which read the hub's status with one GET (`RELIC_OPS_HUB=off` or `--no-hub` skips it). A desktop app (Tauri) wraps the same page.

## Install (pick one)

```sh
# the command, built from source (needs Rust 1.89+; installs ~/.local/bin/relic-scan)
curl -fsSL https://raw.githubusercontent.com/Soul-Brews-Studio/relic4-scan/main/install.sh | sh

# or from a checkout, with just (https://github.com/casey/just)
git clone https://github.com/Soul-Brews-Studio/relic4-scan && cd relic4-scan
just install
```

Desktop app downloads (macOS Apple silicon and Intel `.dmg`, Linux `.deb` and `.AppImage`):
https://github.com/Soul-Brews-Studio/relic4-scan/releases

## Run it

```sh
relic-scan run                  # index: scan, parse only new bytes, write months + meta (first run ~1 min, then ~15 s)
relic-scan run --dry-run        # what an index would read; writes nothing
relic-scan up                   # index, then serve http://127.0.0.1:8787 (Smart Scan, map, tree, ψ Vaults, Export)
relic-scan tui                  # the same index in the terminal; `o` opens the page on the selected session, repo or folder (--mouse: click a row, click it again)
relic-scan ops --watch          # what the relic chain is doing now: stages with times and ETA, processes, the hub (--json for tools); on a terminal HUB and the page address are clickable links (`RELIC_LINKS=off` or NO_COLOR: plain text; `RELIC_PAGE_URL` moves the page address)
relic-scan run --kind claude    # one agent only, into ~/.relic-scan/claude
relic-scan run --month 2026-10  # one month only, into ~/.relic-scan/all@2026-10
```

Ask the human before the first `relic-scan run` on their machine: it reads every transcript under the home folder (read
only) and writes its index into `~/.relic-scan` (3.1 GB for 5.5 M rows on one Mac).

## Query the index (DuckDB, Polars, pandas)

Paths are relative to `~/.relic-scan`. Month files hold the rows; `meta/` holds one line per session and per file.

| file | one row per | useful columns |
|---|---|---|
| `YYYY-MM.parquet` | message, thinking block, tool call or result | `sid`, `engine`, `ts`, `ts_th` (Bangkok), `role` (user, assistant, thinking), `kind` (call, result), `name` (tool), `text`, `body`, `err`, `sources`, `model`, `msg_id`, `out_tokens`, `in_tokens`, `cache_read`, `cache_write` |
| `meta/sessions.parquet` | session | `sid`, `parent_sid`, `tier` (main, subagent, workflow-agent), `cat` (repo), `proj`, `first_ts`, `last_ts`, `last_ms`, `n_rows`, `user_text`, `assistant_text`, `thinking`, `tool_calls`, `tool_results`, `tool_errors`, `cwd` (where the session began), `title` (its newest `custom-title`), `branch`, `version` (the agent's own, on its newest line that names one; NULL where none does), `via`, `chat`, `from_user` (the channel plugin, room and sender of the session's first channel message, e.g. `plugin:discord:discord`), `models` (the models that answered, most answers first) and `model_msgs` (their answer counts), `in_tokens`, `out_tokens`, `cache_read_tokens`, `cache_write_tokens` (summed over the session's API responses, each once; 0 where the transcript records none), `copies` (transcripts of it on disk; 0 when they were deleted) |
| `meta/files.parquet`, `meta/jsonl.parquet` | transcript file | path, home, size, verdict |
| `meta/months.json` | month file | `month`, `rows`, `first_ts`, `max_ts`, `keys` (hash of the row keys: equal manifests, equal rows), `late_rows` (rows this run added at or before the month's previous newest time; normally 0), `sealed` (before the current Bangkok month), `sealed_at`/`sealed_rows`/`sealed_keys`/`resealed` (the month's seal: when it was first seen closed, its rows and key hash then, and how many times a late row made it seal again; the month file is made read-only), `file_hash` (of a sealed month: blake2b-16 of the file as the last run left it, so other text under the same keys shows too), `lacks` (only of a month in `lost`: the same as there, so that the entry of its copy in a store says it too). `relic-scan seals --verify` reads each month again and checks it. Beside `months`, and only when there is one: `lost`, the months that lack rows they had, `{"2026-07": {"rows": 120, "at": <unix seconds when that was found>, "files": [...]}}`: `files` are the `keys` of the month's files that went away (`?` and a time for one whose keys no list had), and nothing is missing when all of them are back; `more`: rows have come in since; `older`: how many of the rows an older index had lost that was carried into this one (`_lost.json` is a copy of it, as an older version that writes the list leaves it out). And `carried`, when `carry` has filled the month: `rows` (how many it brought) and `files` (the `keys` that the month's file had in the older indexes; when one of them loses that file later, nothing is missing here). The list in a store has neither |
| `meta/vaults.json`, `meta/vaults/<id>.json` | ψ vault, and its notes | plain JSON: id (a number made from the vault's path, so it stays the same), name, path, kind, notes, sections; notes as `[path, section, title, bytes, mtime_ms]` |

**Start here: count everything once, by what it is.** The total is the number the app shows on Smart Scan; report a
slice (tool results, user text) only next to it.

```sh
cd ~/.relic-scan
duckdb -c "select count(*) as all_rows from '*.parquet'"
duckdb -c "select coalesce(nullif(kind, ''), nullif(role, ''), '(none)') as what, count(*) as n from '*.parquet' group by 1 order by n desc"
duckdb -c "select engine, count(*) as n from '*.parquet' group by 1 order by n desc"   # claude, codex, omp, thclaws, …
```

**How a row says what it is (two columns, not one):**
- a message or thinking block has `role` = `user`, `assistant` or `thinking`, and no `kind`;
- a tool call has `kind = 'call'` (the tool in `name`), a tool result `kind = 'result'` (`err` true when it failed), and no `role`;
- a thinking row with **empty text** is a thinking block whose text was not saved: since about March 2026 Claude Code writes
  most thinking blocks as a signature only. Count them as thinking; there is nothing to read or embed;
- a handful of rows have neither role nor kind (empty strings): leave them out or show them as "(none)".

**One row per message.** Copies of a transcript in several homes (a mirror, an archive, a backup) are folded into one row,
even when the copies differ in metadata such as the recorded cwd; `sources` lists every copy (`agent:path:line`).

**Sessions.** Every row's `sid` is in `meta/sessions.parquet` except rows written with no session id at all (49 of
5.35 M on one Mac), and each id has one row there. A Claude, Codex, omp or pi file is of the session whose id is in its name (for
Claude that is the whole name); where the name has none (an omp task, a file renamed by hand) and in any other agent's chat, each of its
rows says whose it is, and one id says whose title and size it gives: the last in a Claude file, the first in any other. omp
subagents (a task's transcript inside its parent session's folder) are sessions of tier `subagent` with `parent_sid` set. A resumed
or forked session begins with lines of the one it came from: those rows count for both. A session whose file was deleted keeps its row, with `copies`
and `size` 0: its messages are still in the months, and `_gone.tsv` keeps what only the file said (cwd, title, branch, version).
Only a file that is not on disk is gone: one that a run did not look for (another `--root` or `--kind`, `--exclude`) stays.
The rows of a Claude subagent carry the `sid` of the session it works for. When that session's own file was never seen, its row
comes from theirs: `copies`, `size` and `n_rows` 0, their times, project, cwd, branch and version, and no title (#156); from the file of a
session that was resumed from it, only times, project and cwd. The agents of
an older Claude Code (`agent-<8 hex>.jsonl` beside the sessions) have no row of their own; their rows name the session they work for.

A message that reached Claude Code while it worked is `role = 'user'` like any other. Some versions also write it as a user
row (`api-request-blob`: "… while you were working: <message>", or a plain `user` line); then that row is the message. If no
such row is within 30 lines, the message has a row of its own, with a `type` that says who sent it: `queued_command/human`,
`/peer`, `/channel`, `/coordinator`, `/auto-continuation`, or `/prompt` from versions that did not say (#117). Task notifications
that came while it worked have no row. Files read before this version have no such rows until they are read again from the start.

**Which model answered.** Assistant text, thinking and tool-call rows carry `model` (Claude `message.model`, omp
`message.model`, Codex the model its last `turn_context` named). Claude and omp rows also carry `msg_id`, the API
response they belong to (Claude `message.id`, omp `responseId`): one response is several rows, one per content block.
`out_tokens` (the response's output tokens) is on **one row per `msg_id`**, so `sum(out_tokens)` counts each response
once and `count(distinct msg_id)` counts API calls. Codex writes a response's id and tokens on a line after its rows
(`token_usage_record`); an older Codex writes only a `token_count`, and `msg_id` is then `tc_` and that line's hash, not an API
id. A Codex token line with no row of its response before it (a response of which nothing was saved; every response of
Codex 0.39, which wrote the line first) has a row of its own: `role = 'thinking'`, empty `text`, `type` `event_msg`.
A response with rows on both sides of a Bangkok month's end has its tokens in both month files; `meta/sessions.parquet` counts it once.
The response that compacts a Codex session is not counted: Codex leaves it out of its own total. Codex counts cached tokens in its input; `in_tokens` leaves them out for every agent. An interrupted Codex response, and
the parent's turn copied into a forked subagent's file, have a model but no `msg_id` or tokens. User text and tool results
have none of the three.

Indexes written by v26.10.23-alpha.1117 or earlier differ (fixed in v26.10.23-alpha.1308): omp tool results were also text rows (`role = 'toolResult'`), empty
thinking blocks were dropped, mirrored copies that differed in one field were separate rows, and resumed Claude sessions
and omp subagents were missing from `meta/sessions.parquet`. Indexes written by v26.10.23-alpha.1858 or earlier have no
`model`, `msg_id` or `out_tokens` (the columns read as NULL), and `meta/sessions.parquet` has no `cwd`, `title`, `branch` or `version` until the files are read again. Before #106 the `version` of an omp session was `3`, its file format's number: the next
`relic-scan run` puts omp's own version there. Months written before the input and cache token columns (`in_tokens`, `cache_read`, `cache_write`) read them as NULL, and the
token columns of `meta/sessions.parquet` count only the months that have them. Codex rows indexed before #107 have no `msg_id` or
tokens until their file is read again from its start; the same goes for the rows of their own that token lines get since #121.
Before #146 a session left `meta/sessions.parquet` when its file was deleted. The first run after that brings it back, without
cwd, title, branch and version if the file was deleted earlier. Until v26.12.23-alpha.954 a file that another one took the place of
(a restore, `rsync`) lost those four as well (the first run after that asks every file once more what it says of its session), and
new rows of a Codex turn that was under way then have no `model`; and a rollout
that grew right before Codex archived it lacks its last messages. Until then a Codex rollout without its first line had rows with
an empty `sid`, or its parent's if it was a fork. An empty one gets the id in the file's name when its month is written again, and in
`carry`; the parent's goes only when the file is read again from its start. Until then, too, a resumed or forked session that was read
in a later run than the one it came from had only its own rows: not those that both have, and so a later beginning. A run
(with `--full` too) reads a file again only when it has changed, so the current shape needs an index made from scratch.
Make it beside the old one, because a fresh index knows only the files of today; `carry` adds the rows and the sessions of the
files that are gone, with what a rewritten file no longer says of its session or of a response, and leaves out what is still on disk
(`--dry-run` only counts). A row that both have stays as the new index read it. No run can write the old index while it is read. Codex
tool results from before #105, stored as JSON with their images in it, come along as their text. Stop the job that runs `relic-scan`
first, if you have one, and start it again afterwards. As one command:

```sh
NEW=~/.relic-scan.new OLD=~/.relic-scan.old-$(date +%Y%m%d-%H%M%S)
mkdir -p "$NEW" && { cp ~/.relic-scan/_config.json "$NEW"/ || true; } &&
  relic-scan run --out "$NEW" && relic-scan carry ~/.relic-scan --out "$NEW" &&
  mv ~/.relic-scan "$OLD" && [ ! -e ~/.relic-scan ] && mv "$NEW" ~/.relic-scan && touch ~/.relic-scan/*.parquet
```

- Each step runs only if the one before it went well. `carry` stops while a run writes the old index, or when one of its months cannot
  be read: the live index is still in its place then. Give the command again; `run` and `carry` add only what is new. A `$NEW` that an
  older version made is no start: move it away first.
- If it was stopped between its two `mv`, there is no `~/.relic-scan`, and `carry` finds no month files: `mv ~/.relic-scan.new
  ~/.relic-scan && touch ~/.relic-scan/*.parquet` ends it. A run that is at work during the two ends with an error, and the next one reads what it had read; one that
  begins between them makes a `~/.relic-scan` of its own, and the command stops there: give it again.
- Rows that are left out because "this index has not read them" are of files on disk, but not where the new index looks. If the old one had
  them from another `--root`, one `relic-scan run --root THAT --out "$NEW"` takes them in for good; do it before the two `mv`.
- Give `run` the flags of your usual run (`--root`, `--exclude`, `--depth`), and `--agent` with the name in the old rows (`select
  distinct machines from '*.parquet'`). Without it the new index is named after this machine as it is called today; `carry` says so, and
  a job that gives the old name is refused from then on.
- `_config.json` has the folders to scan and to skip, if you set any. The new folder is not in `/tmp`: macOS deletes what lies there for
  3 days.
- If you do not switch at once, do `run` and `carry` again right before the two `mv`: what the old index read since then may be deleted
  by now.
- Indexes made with `--kind` or for some days lie inside the old folder (`ls -d "$OLD"/*/_state.tsv`): move them back. To make one of them
  anew, put its folder (`~/.relic-scan/claude`) in the place of `~/.relic-scan` in the command, with `OLD=~/.relic-scan/old-$(date
  +%Y%m%d-%H%M%S)`, and give `run` its `--kind`. (A folder whose name begins with that of an agent's home counts as one.)
- If `~/.relic-scan` is a link to another disk, the command moves the link, and the new index is on the disk of your home folder: move it
  to the other one afterwards, and link it again.
- The `touch` is for relic-extract, which cuts a month again only when its file is newer than the part it has. It changes no seal.
- The new index has seals and a scan log of its own: `sealed_at` is the day it was made, a month with carried rows counts them as late,
  and `relic-scan log` begins anew. The old ones are in `$OLD`.
- Sealed months now differ from their copies in S3, so an export of them needs `--overwrite`: only after `carry`, as the copies there can
  hold rows of transcripts that are deleted by now.
- If the old index had lost rows of a month, the new one lacks those that no transcript gives any more. `carry` says how many, and no
  export replaces the copy of that month until you carry a copy of its file too (see below) or `seals --accept` the month. The number is
  mostly right and sometimes too high; it is too low when a transcript was written again with other lines, but then too the loss is said.
  Is each transcript that the old one had read still there, then nothing is missing, and it says nothing.

**A month file that is gone, cut or damaged.** A run reads a transcript again only when it changed, so what the file held does not
come back by itself. If you have the file as the last run left it, and no run has been since, put it back, and nothing is missing.
Otherwise make a new index and `carry` this one into it, as above: that has every row whose transcript is still on disk, and those that
the file has now. If there is a copy of the file (an S3 copy, a backup), put it alone into another folder and `carry` that one too, which
adds what only the copy has: `relic-scan carry ~/copy --out ~/.relic-scan.new` with `~/copy/2026-10.parquet`. Do not put it over the file
in this folder: rows can have come in since the loss, and they would be gone. Without a copy, the rows of that month whose transcripts are
deleted are lost.

- A file that cannot be read as a month stops every run. Without a copy move it out of the folder first.
- `SPOILED`: the content is not what the last run left, under the same size and time, as when a disk goes bad. A run stops when a row
  comes into that month. Without a copy leave the file where it is, so that `carry` has its rows.
- `not sealed yet`: a run did not come to its end, and the next `relic-scan run` seals the month. `NOT READABLE for this user`: the system
  does not let you open the file, and it may be right. In both cases nothing is to be put back.
- Until the file that went away is back, each run, Health and `seals --verify` (exit code 1) say how many rows the month lacks. They are
  counted and not compared, so the number can be wrong after another file was put there. When the rows are gone for good, or you know that
  none is missing, `relic-scan seals --accept 2026-10` takes the month as it is.
- Keep no copy of a month in the folder itself: `relic-scan` passes over a name like `2026-10 copy.parquet`, but `'*.parquet'` in a query
  counts it.

A month file is cut into row groups of at most 256 MiB of text. Months written by v26.12.18-alpha.848 or earlier are one
group; when its `body` passes 2 GiB, DuckDB on macOS stops with "Invalid argument" (#89). The open month is cut on the next
run that adds a row to it. A sealed month is not written again unless a late row arrives: while no index runs, rewrite it in
`~/.relic-scan` (same rows and keys, so its seal holds), then `relic-scan run`, which says that another program wrote it. A copy
already exported then needs `--overwrite`. The same command helps with a month that another tool packed with gzip or brotli, which
`relic-scan` does not read.

```sh
M=2026-10; uv run --with pyarrow python -c 'import sys, pyarrow.parquet as p; f = p.ParquetFile(sys.argv[1]); w = p.ParquetWriter(sys.argv[2], f.schema_arrow, compression="zstd"); [w.write_batch(b) for b in f.iter_batches(10000)]; w.close()' $M.parquet $M.new && mv -f $M.new $M.parquet
```

```sh
# sessions per repository
duckdb -c "select cat as repo, count(*) as sessions, sum(n_rows) as n_rows from 'meta/sessions.parquet' group by 1 order by sessions desc limit 10"
# what the human asked about something, newest first
duckdb -c "select sid, ts_th, left(text, 120) as text from '*.parquet' where role = 'user' and text ilike '%parquet%' order by ts desc limit 20"
# the tools used most
duckdb -c "select name, count(*) as calls from '*.parquet' where kind = 'call' group by 1 order by calls desc limit 10"
# API calls and output tokens per model, per month
duckdb -c "select left(ts_th, 7) as month, model, count(distinct msg_id) as calls, sum(out_tokens) as out_tokens from '*.parquet' where model is not null group by all order by month, calls desc"
# the newest session, read in order
duckdb -c "select role, left(text, 200) as text from '*.parquet' where sid = (select sid from 'meta/sessions.parquet' order by last_ms desc limit 1) and role in ('user','assistant') order by ts"
# ψ vaults with the most notes
jq -r '.vaults[] | select(.kind != "worktree") | [.notes, .name, .path] | @tsv' meta/vaults.json | head
```

Transcripts hold private work. Read what the human asked you to find; do not copy rows out of the machine.

## Copy the sealed months to an S3-compatible store

```sh
export RELIC_S3_ENDPOINT=http://odin.follow-rankine.ts.net:3920   # unset = AWS S3; Garage and MinIO need an endpoint (path-style)
export AWS_ACCESS_KEY_ID=… AWS_SECRET_ACCESS_KEY=…                 # never on the command line; RELIC_S3_REGION (default us-east-1)
relic-scan export --to s3://bucket/relic --dry-run                 # only asks: says what would be sent
relic-scan export --to s3://bucket/relic                           # sealed months, meta/months.json, export-manifest.json
relic-scan export --to s3://bucket/relic --verify                  # compare the store with the files, and its two lists with what it holds; exit 1 if they differ
relic-scan export --to s3://bucket/relic --list                    # what the store holds: one line per month (rows, dates, size, sha256, seal); reads two small files, lists nothing
```

The app and `relic-scan serve` have the same thing on the **Export** view ("S3 copy": Check against S3, Send sealed months, each month
listed as identical, older or missing); the destination is set in **Settings** (`s3.to`, `s3.endpoint`, `s3.region` in `_config.json`,
never a key). The server, not the page, makes the S3 requests (`GET /api/s3`, `POST /api/s3/check` and `/api/s3/send`, which need the
`X-Relic` header); the page still makes no network calls. Keys: the environment, or `~/.config/relic-scan/s3.env` (KEY=VALUE lines,
mode 600; a file others can read is refused), which is what an app started from Finder uses.

Only closed (sealed) months go, then `meta/months.json` (the seals) and `export-manifest.json`. Each object stores its sha256 in
`x-amz-meta-sha256`, so a re-run sends nothing that is already there. A sealed month that differs in the store is refused unless `--overwrite`; both lists then keep what the store has for that month.
A file that is not the one that was sealed (damaged, or changed since the last run) is not sent, not even with `--overwrite`. Nor is a
month that lacks rows here, its own or those of an index that was carried into it, unless the copy there lacks the same ones, or more of them (`lacks` in its entry of `meta/months.json` there, with the same `files`):
how many rows the two have says nothing, as others can have come in since. Its line says `changed`, the exit code is 1, and a line at the
end says why. The copy there is then the one to `carry` from a folder of its own (see above); `no copy` says that the store does not have the month either.
It differs when a late row sealed it again, and also with the same rows and seal when a run wrote it again: `sources` names another
copy of a transcript, or a newer version packs the rows otherwise. Plain http is allowed only to this machine or the tailnet
(`*.ts.net`, `100.64/10`), else `--insecure-http`. Nothing is listed or deleted in the store. Give each machine a prefix of its own: two exports to one
prefix at the same moment can replace each other's month. On AWS the key needs `s3:GetObject`, `s3:PutObject` and `s3:ListBucket`:
without the last one AWS answers 403, not 404, for a month that is not there yet, and the export stops.

Four more words at the start of a line: `no hash`, the copy there has none in its metadata and cannot be compared (it counts as refused,
or as differing with `--verify`; `--overwrite` sends the month again); `gone`, the lists there name a month that the store no longer has
and that is not here either (exit code 1; an export takes it out of the lists, so it says so once); `cut`, the object there has the hash of the
file that was sent and another size, and no whole file is here (it counts as `no hash` does, and is said every time, until a whole file is back
there or here, or the object is deleted there); `part`, this folder was made with a range (`run --day`) that does not cover the whole month, so it
is not sent. With `--verify` a list there is `outdated` when it is only older, and
`differs` when it cannot be read, or when the manifest says another thing of a month than its object. The lines that begin with `export:` give the reasons,
also when the store did not answer for a month that no list names; the last one has the counts. `--list` works with one of the two lists
when the other is missing or damaged, and says so.

## The ledger: what has been read, from anywhere

`~/.relic-scan/_ledger.tsv` is appended on every index and never rewritten. Each line is one version of one transcript:
`first` (hash of its first line) · `lines` · `bytes` · `chain` (a hash chain over every line) · `session` · `last_ms` ·
`path` · `at` · `how` (read, copy, seed; `knew`: only an older index had read it, and `carry` took rows of it over). Before a new or changed path is parsed, the ledger says what it is:

| answer | meaning | what the index does |
|---|---|---|
| same | its lines are a version already read, at any path or on any machine | nothing to read; its state says `copy_of` |
| update | a version already read is the start of it | reads only the lines after that version (a `.zst` archive: all of it) |
| past changed | its first line is known, but no known version is a prefix | reads it all and keeps the old rows |
| never | its first line was never seen | reads it all |

So a moved folder or a mirror of another machine costs a hash, not a parse. Copies the ledger recognised are listed in
`_state.tsv` (`copy_of`) and `_ledger.tsv`, not in the rows' `sources`. The scan log (`relic-scan log`, `_scans.jsonl`)
counts `copies`, `resumed` and `past_changed`, and lists each file with its status; its `unknown_types` counts the lines of record
types this version does not know (an agent changed its format: see [docs/CONTRACTS.md](docs/CONTRACTS.md)).

## Build, test and change the code

```sh
just build       # target/release/relic-scan
just test        # cargo test --release: every test must pass (about a second once built)
just app         # the desktop app and .dmg for this Mac (needs the Tauri CLI: just tools)
just app-intel   # the same for Intel Macs, cross-built on Apple silicon
just linux       # .deb and .AppImage in Docker
just             # every recipe
```

Layout: `src/` is the crate (CLI, server, TUI); `src/page/` is the page, small JS and CSS files joined into one self-contained
page by `src/map.rs`; `desktop/` is the Tauri app; `site/` is the landing page; `docs/` has the design and research notes. `scripts/` has the operator scripts for the relic chain across machines (merge `.claude` homes, nightly S3 export, release builds); see its README.

Rules this code keeps:
- **No file over 500 lines.** Split a long one into a folder of modules.
- **The page makes no network calls** and loads no library: everything is in `src/page/`, served from `127.0.0.1`.
- **Transcripts and vaults are read only.** relic-scan writes only inside its own output folder (`~/.relic-scan`).
- **Server writes need the `X-Relic` header**, and `/api/reveal` and `/api/note` open only paths the index holds. A request for another
  host than this machine, a name of the tailnet or the one in `RELIC_PAGE_URL` gets 403: a web page can point its own name at 127.0.0.1.
- **After changing `src/page/`,** rebuild and run `relic-scan map` (or a run), then restart `relic-scan serve`: the page is built
  into `meta/map.html`.
- Every change keeps `just test` green; add a test with the behaviour you add.
- The landing page's words live in `site/public/scan/content.js`; run `just seo` after editing it.

## Licence

GNU AGPL v3 (see [LICENSE](LICENSE)). Source: https://github.com/Soul-Brews-Studio/relic4-scan · page:
https://relic.buildwithoracle.com/scan/
