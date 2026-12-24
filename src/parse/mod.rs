//! Phase 2, `relic-scan parse`: every indexed file -> rows -> ONE file per Bangkok month.
//!
//!   index (phase 1)  ->  sort by size, biggest first (LPT)  ->  N threads take the next file (atomic index)
//!   per file: the bytes jt would send (complete lines; a last line without "\n" only if it is JSON;
//!             --jt-compat: stop at a line longer than jt's 8 MB chunk, as jt does)
//!   per line: store.parse_chunk exactly (engine.rs) -> event rows (text, thinking) + tool rows + one source
//!             Codex: a response's rows wait for its token line (codex.rs)
//!   per thread, per month: raw rows buffered, spilled to parts/<month>/t<thread>-<n>.arrow (copies kept)
//!   merge, per month: fold (s, h, idx) -> first copy by (file, line); sources = one per (h, agent, file),
//!             first line; machines = distinct agents; sorted by (ts, s, h, idx) -> out/<month>.parquet
//!             the months side by side, as many as fit the memory a run may use (room.rs)
//!
//! Output schema = relic4 truth (src/relic4/truth.py) minus msgkey, which `relic4 truth import` adds.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use arrow::array::{Array, ArrayRef, BooleanArray, BooleanBuilder, Int64Array, Int64Builder, ListArray, ListBuilder, RecordBatch,
                   StringArray, StringBuilder};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::ipc::reader::FileReader;
use arrow::ipc::writer::FileWriter;
use parquet::arrow::ArrowWriter;
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;

use crate::drift::Drift;
use crate::engine::{self, Tool};

const JT_CHUNK: usize = 8 << 20;

/// Bytes read so far and bytes to read in the current parse, for /api/status.
pub static DONE: AtomicU64 = AtomicU64::new(0);
pub static TOTAL: AtomicU64 = AtomicU64::new(0);

/// One row per (line, stream[, tool]) per copy: the live store's events/tools/sources, flattened.
#[derive(Clone)]
pub struct Raw {
    pub month: String,
    pub s: &'static str,
    pub h: i64,
    pub idx: i64,
    pub engine: &'static str,
    pub role: Option<String>,
    pub typ: Option<String>,
    pub sid: String,
    pub ts: String,
    pub ts_th: String,
    pub text: Option<String>,
    pub kind: Option<&'static str>,
    pub call_id: Option<String>,
    pub name: Option<String>,
    pub body: Option<String>,
    pub err: Option<bool>,
    pub red: Option<String>,
    /// on assistant text, thinking and tool-call rows: the model that answered, the API response's id, and its output
    /// tokens (the merge keeps them on one row per msg_id)
    pub model: Option<String>,
    pub msg_id: Option<String>,
    pub out_tokens: Option<i64>,
    pub in_tokens: Option<i64>,
    pub cache_read: Option<i64>,
    pub cache_write: Option<i64>,
    pub file: Arc<str>, // one allocation per file, shared by its rows
    pub line: i64,
}

#[derive(Default)]
pub struct Stats {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub lines: AtomicU64,
    pub bad_json: AtomicU64,
    pub rows: AtomicU64,
    pub stuck: AtomicU64,
    pub out_of_range: AtomicU64,
    /// each file adds its counts once, when it is read to its end
    pub drift: Mutex<Drift>,
}

/// The bytes jt would send for a whole file: cut after the last "\n"; a final line without "\n" counts only
/// if it parses as JSON (agent/jt.ts:113).
fn complete(data: &[u8]) -> &[u8] {
    match memchr::memrchr(b'\n', data) {
        Some(nl) if nl + 1 == data.len() => data,
        Some(nl) => {
            let tail = &data[nl + 1..];
            if serde_json::from_slice::<serde_json::Value>(tail).is_ok() { data } else { &data[..=nl] }
        }
        None => if serde_json::from_slice::<serde_json::Value>(data).is_ok() { data } else { &[] },
    }
}

/// Python bytes.splitlines(keepends=True): \n, \r\n and a lone \r end a line; the terminator stays on it.
fn split_lines(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while let Some(off) = memchr::memchr2(b'\n', b'\r', &data[i..]) {
        let j = i + off;
        let end = if data[j] == b'\r' && data.get(j + 1) == Some(&b'\n') { j + 2 } else { j + 1 };
        out.push(&data[start..end]);
        start = end;
        i = end;
        if i >= data.len() {
            break;
        }
    }
    if start < data.len() {
        out.push(&data[start..]);
    }
    out
}

/// Where a file was left: the byte after its last complete line, and the parse context at that point
/// (store.parse_chunk's ctx = line count, first session id, last timestamp).
#[derive(Clone, Default, Debug)]
pub struct Ctx {
    pub offset: u64,
    pub lines: i64,
    pub session: String,
    pub last_ms: Option<i64>,
    /// the ledger's view of the lines read so far: the first line's hash and the chain over every line (ledger.rs)
    pub first: i64,
    pub chain: crate::ledger::Chain,
    /// Codex: the model the last turn_context named, for the rows after it
    pub model: String,
    /// where the session ran, its name, branch and version, as far as the lines read say (meta/sessions.parquet)
    pub meta: engine::SessMeta,
    /// Claude: the last id a line named. A resumed session can begin with the lines of another one, and `session` is that one's.
    /// Empty in a file of any other agent, which is of the first one it names
    pub last_session: String,
    /// the newest time of a line (the last line of a file can be older than one before it), and the oldest. None in a state of an
    /// older version
    pub newest_ms: Option<i64>,
    pub oldest_ms: Option<i64>,
}

impl Ctx {
    /// Is anything known of the session but its id? Every real transcript says something.
    pub fn says(&self) -> bool {
        !self.model.is_empty() || self.meta != Default::default()
    }
    /// What one more line of the file at `path` says of its session, for meta/sessions.parquet.
    fn tell(&mut self, path: &str, eng: &str, r: &serde_json::Map<String, serde_json::Value>, x: &engine::Extract) {
        if eng == "claude" && !x.sess.is_empty() && x.sess != self.last_session {
            // another session goes on here. When the name of the file says none, it is that one's from now on: what the lines before
            // called theirs, and how new they were, is not
            if !self.last_session.is_empty() && engine::session_named(path).is_empty() {
                (self.meta.title, self.newest_ms) = Default::default();
            }
            self.last_session.clone_from(&x.sess);
        }
        self.meta.take(engine::sess_meta_of(r));
        if x.role == "user" && x.text.contains("<channel source=\"") {
            self.meta.take(engine::channel_of(&x.text));
        }
        if let Some(m) = engine::turn_model(r) {
            self.model = m;
        }
        self.newest_ms = self.newest_ms.max(x.ts);
        self.oldest_ms = self.oldest_ms.into_iter().chain(x.ts).min();
    }
    /// Left at this line, with what `o` says of the session.
    pub fn saying(self, o: Ctx) -> Ctx {
        Ctx { model: o.model, meta: o.meta, last_session: o.last_session, newest_ms: o.newest_ms, oldest_ms: o.oldest_ms, ..self }
    }
}

/// What the first `lines` lines of a file say of its session, as a parse would have left it. None when the file cannot be read.
pub(crate) fn told(path: &str, lines: i64) -> Option<Ctx> {
    let (mut n, mut said, eng) = (0, Ctx::default(), engine::engine_of(path));
    each_line(path, 0, 8 << 20, &AtomicU64::new(0), &mut |line| {
        n += 1;
        if n > lines {
            return false;
        }
        if let Some(serde_json::Value::Object(r)) = engine::parse(line) {
            said.tell(path, eng, &r, &engine::extract(&r));
        }
        true
    })?;
    Some(said)
}

/// Every complete line of a file from `from`, in chunks of `want` bytes, cut exactly as a whole-file read would
/// (complete(), split_lines()). `f` gets each line with its terminator and says whether to go on. Returns the bytes
/// of the lines it was given, or None when the file cannot be read.
pub(crate) fn each_line(path: &str, from: u64, want: usize, bytes_read: &AtomicU64, f: &mut dyn FnMut(&[u8]) -> bool) -> Option<u64> {
    use std::io::{Seek, SeekFrom};
    // a Codex rollout archived as .jsonl.zst is a closed file: it is decoded as it is read, and always from its start (the
    // offset in its state is the compressed size, which is what is compared with the file)
    let mut file: Box<dyn Read> = if path.ends_with(".zst") {
        if from > 0 {
            return None;
        }
        Box::new(zstd::stream::read::Decoder::new(fs::File::open(path).ok()?).ok()?)
    } else {
        let mut f = fs::File::open(path).ok()?;
        f.seek(SeekFrom::Start(from)).ok()?;
        Box::new(f)
    };
    let mut used: u64 = 0;
    let (mut buf, mut eof, mut stop) = (Vec::new(), false, false);
    while !eof && !stop {
        let n = Read::by_ref(&mut file).take(want as u64).read_to_end(&mut buf).ok()?;
        bytes_read.fetch_add(n as u64, Ordering::Relaxed);
        eof = n < want;
        let body: &[u8] = if eof {
            complete(&buf)
        } else {
            match memchr::memrchr(b'\n', &buf) {
                Some(nl) => &buf[..=nl],
                None => continue, // one line longer than a chunk: read on until it ends
            }
        };
        let took = body.len();
        for line in split_lines(body) {
            if !f(line) {
                stop = true;
                break;
            }
            used += line.len() as u64;
        }
        buf.drain(..took);
    }
    Some(used)
}

/// store.parse_chunk from `ctx.offset` with `ctx`, to the end of the file's complete lines. Returns the new ctx.
/// How much of a file is read at a time (RELIC_SCAN_CHUNK bytes, default 32 MiB). The biggest files are parsed
/// first and side by side, so reading each one whole held the top N files in memory at once (3.3 GB on an M5 Mac).
fn chunk_size() -> usize {
    static C: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *C.get_or_init(|| std::env::var("RELIC_SCAN_CHUNK").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(32 << 20))
}

pub fn parse_file(path: &str, ctx: &Ctx, jt_compat: bool, st: &Stats, emit: &mut dyn FnMut(Raw)) -> Option<Ctx> {
    parse_file_chunked(path, ctx, jt_compat, st, emit, chunk_size())
}

fn parse_file_chunked(path: &str, ctx: &Ctx, jt_compat: bool, st: &Stats, emit: &mut dyn FnMut(Raw), want: usize) -> Option<Ctx> {
    let eng = engine::engine_of(path);
    let file: Arc<str> = Arc::from(path);
    let (mut nline, mut session, mut last) = (ctx.lines, ctx.session.clone(), ctx.last_ms);
    let (mut first, mut chain) = (ctx.first, ctx.chain);
    // what the lines say of the session so far
    let mut said = Ctx { newest_ms: ctx.newest_ms.or(ctx.last_ms), ..ctx.clone() };
    // a file whose first line is lost, the one that names its session (Codex, omp), still has the id in its name (#147)
    let named = engine::session_in_name(path);
    let mut unknown = Drift::default();
    // Codex: the rows of a response wait for its token line (codex.rs)
    let codex = eng == "codex";
    // a fork begins with its own first line and then its parent's: without its own, or as a copy of the parent that goes on,
    // it is still the session of its name
    if codex && !named.is_empty() {
        session = named.to_string();
    }
    let mut held = codex::Held::default();
    if codex && ctx.offset > 0 && !path.ends_with(".zst")
        && let Some((head, buf, h)) = codex::look_back(path, ctx.offset) {
        held = h;
        // did a row wait for the record these lines begin with?
        for line in split_lines(&head) {
            let Some(serde_json::Value::Object(r)) = engine::parse(line) else { continue };
            let p = At { eng, file: &file, line: 0, h: 0, ts: None, session: if session.is_empty() { named } else { &session }, turn: &said.model };
            rows_of(line, &r, engine::extract(&r), &p, &mut |_, wait| if wait { held.waited() });
        }
        // lines an earlier run read: only the rows still waiting are made again; the ledger, the counts and the
        // session's facts have them already
        let old = split_lines(&buf);
        let before = nline - old.len() as i64;
        let mut when = None;
        for (at, line) in (before + 1..).zip(old) {
            let Some(serde_json::Value::Object(r)) = engine::parse(line) else { continue };
            if let Some(m) = codex::mark_of(&r) {
                held.mark(m, line, emit); // a line that stood alone has its row from the run that read it
            }
            if let Some(m) = engine::turn_model(&r) {
                said.model = m;
            }
            let x = engine::extract(&r);
            when = x.ts.or(when);
            let p = At { eng, file: &file, line: at, h: engine::key(line), ts: when, session: if session.is_empty() { named } else { &session }, turn: &said.model };
            rows_of(line, &r, x, &p, &mut |raw, wait| if wait { held.push(raw, true) });
        }
    }
    // Claude: a queued message waits for the row that may say it already (queued.rs)
    let claude = eng == "claude";
    let mut queued = queued::Queued::default();
    if claude && ctx.offset > 0 {
        queued.look_back(path, ctx.offset, ctx.lines);
    }
    // a fork's file starts with its parent's session_meta and token lines (codex.rs): how many session_meta so far, asked
    // of the lines an earlier run read only while no turn has begun
    let mut metas = if codex && ctx.offset > 0 && said.model.is_empty() { codex::metas(path, ctx.offset) } else { 0 };
    // the last line can have been read before its end was written: that end is no line of its own
    let mut open = ctx.offset > 0 && !path.ends_with(".zst") && byte_at(path, ctx.offset - 1).is_some_and(|b| b != b'\n');
    // read a chunk, parse up to its last "\n", carry the rest into the next chunk; at the end of the file the rest
    // is cut as a whole-file read would cut it (complete()), so the rows are the same for any chunk size
    let used = each_line(path, ctx.offset, want, &st.bytes, &mut |line: &[u8]| {
        if std::mem::take(&mut open) && matches!(line, b"\n" | b"\r\n") {
            return true;
        }
        if jt_compat && line.len() > JT_CHUNK {
            st.stuck.fetch_add(1, Ordering::Relaxed); // jt never ships a line longer than its chunk: the file stops here
            return false;
        }
        nline += 1;
        // every line goes into the ledger's chain, rows or not
        let h = engine::key(line);
        if nline == 1 {
            first = h;
        }
        chain = crate::ledger::step(&chain, h);
        let r = match engine::parse(line) {
            Some(v) => {
                let m = if let serde_json::Value::Object(m) = v { m } else { serde_json::Map::new() };
                unknown.line(eng, &m);
                m
            }
            None => {
                st.bad_json.fetch_add(1, Ordering::Relaxed);
                serde_json::Map::new()
            }
        };
        let x = engine::extract(&r);
        said.tell(path, eng, &r, &x);
        let alone = if codex { codex::mark_of(&r).and_then(|m| held.mark(m, line, emit)) } else { None };
        if !x.sess.is_empty() && session.is_empty() {
            session = x.sess.clone();
        }
        let mut ts = x.ts;
        if ts.is_some() {
            last = ts;
        } else if last.is_some() {
            ts = last; // a line without its own time takes the file's last one
        }
        let p = At { eng, file: &file, line: nline, h, ts, session: if session.is_empty() { named } else { &session }, turn: &said.model };
        metas += usize::from(codex && x.typ == "session_meta");
        if let Some(usage) = alone.filter(|_| metas < 2 || !said.model.is_empty()) {
            emit(codex::alone(&p, &x.typ, usage));
        }
        if claude {
            queued.line(nline, emit);
        }
        let is_queued = claude && queued::is_queued(&x.typ);
        rows_of(line, &r, x, &p, &mut |raw, wait| {
            if codex && wait {
                held.push(raw, false)
            } else if is_queued {
                queued.push(nline, raw)
            } else {
                if claude && raw.s == "text" && raw.role.as_deref() == Some("user") {
                    queued.user(nline, raw.text.as_deref().unwrap_or(""));
                }
                emit(raw)
            }
        });
        true
    })?;
    queued.flush(emit);
    held.flush(None, emit); // the last response has no token line yet: the next run looks back for these rows
    st.lines.fetch_add((nline - ctx.lines) as u64, Ordering::Relaxed);
    st.files.fetch_add(1, Ordering::Relaxed);
    if !unknown.is_empty() {
        st.drift.lock().unwrap().merge(unknown);
    }
    // an archived (.zst) rollout was read whole: its offset is its size on disk, so an unchanged file is "unchanged"
    let offset = if path.ends_with(".zst") { fs::metadata(path).map(|m| m.len()).unwrap_or(0) } else { ctx.offset + used };
    Some(Ctx { offset, lines: nline, session, last_ms: last, first, chain, ..said })
}

fn byte_at(path: &str, at: u64) -> Option<u8> {
    use std::os::unix::fs::FileExt;
    let mut b = [0u8];
    fs::File::open(path).ok()?.read_exact_at(&mut b, at).ok()?;
    Some(b[0])
}

/// Where a line stands: what its rows take from the file and from the lines before it.
struct At<'a> {
    eng: &'static str,
    file: &'a Arc<str>,
    line: i64,
    h: i64,
    ts: Option<i64>,
    session: &'a str,
    turn: &'a str, // Codex: the model of the turn
}

/// The rows of one line. `emit` is also told whether the row waits for a Codex token line: the model wrote it, as a
/// response_item (whose line never says its response or tokens).
fn rows_of(line: &[u8], r: &serde_json::Map<String, serde_json::Value>, x: engine::Extract, p: &At, emit: &mut dyn FnMut(Raw, bool)) {
    let trs: Vec<Tool> = engine::extract_tools(line, r);
    let think = engine::thinking_of(line, r);
    if x.text.is_empty() && think.is_none() && trs.is_empty() {
        return;
    }
    let stp = engine::stamp(p.ts);
    let sid = if x.sess.is_empty() { p.session.to_string() } else { x.sess.clone() };
    let u = engine::usage_of(r);
    let model = if !u.model.is_empty() { Some(u.model) } else if !p.turn.is_empty() { Some(p.turn.to_string()) } else { None };
    let (msg_id, out_tokens) = ((!u.msg_id.is_empty()).then_some(u.msg_id), u.out_tokens);
    let (in_tokens, cache_read, cache_write) = (u.in_tokens, u.cache_read, u.cache_write);
    // what the model wrote: assistant text, thinking, tool calls (not the user's text, not tool results)
    let by_model = |s: &str, role: &str| s == "thinking" || s == "call" || role == "assistant";
    let item = x.typ == "response_item";
    // a thinking row is kept even with empty text: the model thought, only the text was not saved
    let think_text = think.clone().unwrap_or_default();
    for (s, body) in [("text", &x.text), ("thinking", &think_text)] {
        if body.is_empty() && !(s == "thinking" && think.is_some()) {
            continue;
        }
        let (clean, kinds) = engine::redact(body);
        let wait = item && by_model(s, &x.role);
        emit(Raw {
            month: stp.month.clone(), s, h: p.h, idx: 0, engine: p.eng,
            role: Some(if s == "thinking" { "thinking".into() } else { x.role.clone() }), typ: Some(x.typ.clone()),
            sid: sid.clone(), ts: stp.ts.clone(), ts_th: stp.ts_th.clone(), text: Some(clean), kind: None, call_id: None,
            name: None, body: None, err: None, red: (!kinds.is_empty()).then_some(kinds),
            model: by_model(s, &x.role).then(|| model.clone()).flatten(), msg_id: by_model(s, &x.role).then(|| msg_id.clone()).flatten(),
            out_tokens: by_model(s, &x.role).then_some(out_tokens).flatten(),
            in_tokens: by_model(s, &x.role).then_some(in_tokens).flatten(), cache_read: by_model(s, &x.role).then_some(cache_read).flatten(),
            cache_write: by_model(s, &x.role).then_some(cache_write).flatten(), file: p.file.clone(), line: p.line,
        }, wait);
    }
    for (idx, t) in trs.into_iter().enumerate() {
        let (clean, kinds) = engine::redact(&t.body);
        let wait = item && by_model(t.kind, "");
        emit(Raw {
            month: stp.month.clone(), s: "tools", h: p.h, idx: idx as i64, engine: p.eng, role: None, typ: None,
            sid: sid.clone(), ts: stp.ts.clone(), ts_th: stp.ts_th.clone(), text: None, kind: Some(t.kind),
            call_id: Some(t.call_id), name: (!t.name.is_empty()).then_some(t.name), body: Some(clean), err: Some(t.err),
            red: (!kinds.is_empty()).then_some(kinds), model: by_model(t.kind, "").then(|| model.clone()).flatten(),
            msg_id: by_model(t.kind, "").then(|| msg_id.clone()).flatten(), out_tokens: by_model(t.kind, "").then_some(out_tokens).flatten(),
            in_tokens: by_model(t.kind, "").then_some(in_tokens).flatten(), cache_read: by_model(t.kind, "").then_some(cache_read).flatten(),
            cache_write: by_model(t.kind, "").then_some(cache_write).flatten(), file: p.file.clone(), line: p.line,
        }, wait);
    }
}

mod codex;
#[cfg(test)]
mod codex_tests;
mod queued;
#[cfg(test)]
mod queued_tests;
#[cfg(test)]
mod partial_tests;
pub(crate) mod merge;
mod parts;
mod room;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use merge::{merge_month, publish};
use parts::*;
use room::Room;

// ---------- driver ----------

pub struct Job {
    pub path: String,
    pub size: u64,
    pub verdict: String,
    pub ctx: Ctx, // where to start (offset 0 + empty ctx for a new or rewritten file)
}

pub fn read_index(p: &str) -> Vec<Job> {
    let text = fs::read_to_string(p).expect("read index");
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().unwrap_or("").split('\t').collect();
    let (ip, is) = (head.iter().position(|c| *c == "path").unwrap(), head.iter().position(|c| *c == "size").unwrap());
    let iv = head.iter().position(|c| *c == "verdict");
    lines.map(|l| {
        let c: Vec<&str> = l.split('\t').collect();
        Job { path: c[ip].to_string(), size: c[is].parse().unwrap_or(0), verdict: iv.map(|i| c[i].to_string()).unwrap_or_default(),
              ctx: Ctx::default() }
    }).collect()
}

/// `run_counted` for the tests, into a folder that need not be there. A run has made and locked its own by then.
#[cfg(test)]
pub fn run(jobs: Vec<Job>, out: &Path, agent: &str, threads: usize, jt_compat: bool, keep_parts: bool,
           range: Option<&crate::range::Range>) -> HashMap<String, Ctx> {
    fs::create_dir_all(out).unwrap();
    run_counted(jobs, out, agent, threads, jt_compat, keep_parts, range).ctx
}

/// What a parse leaves for the state file and the run report.
#[derive(Default)]
pub struct Parsed {
    pub ctx: HashMap<String, Ctx>,
    /// lines that were not JSON (a torn write, bad UTF-8): they give no row, the file goes on
    pub bad_lines: u64,
    /// lines of a record type the parser does not know (drift.rs)
    pub unknown_types: BTreeMap<String, u64>,
}

/// A file or folder of work in hand, gone when this is dropped, however the work ended (what is finished was renamed by
/// then). What a run left behind that failed on a full disk would keep the disk full.
pub(crate) struct Scratch(pub PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0).or_else(|_| fs::remove_file(&self.0));
    }
}

/// `run`, with the counts of the lines it read and could not use.
pub fn run_counted(mut jobs: Vec<Job>, out: &Path, agent: &str, threads: usize, jt_compat: bool, keep_parts: bool,
                   range: Option<&crate::range::Range>) -> Parsed {
    let t0 = Instant::now();
    // LPT on the bytes still to read: the biggest pieces first, so none is left for last
    jobs.sort_by(|a, b| (b.size.saturating_sub(b.ctx.offset)).cmp(&(a.size.saturating_sub(a.ctx.offset))));
    let new_ctx: Mutex<HashMap<String, Ctx>> = Mutex::default();
    let parts = out.join("_parts");
    let _ = fs::remove_dir_all(&parts); // of a run that was killed: a part it was writing cannot be read
    let _gone = (!keep_parts).then(|| Scratch(parts.clone()));
    crate::make_dir(out, "_parts").unwrap_or_else(|e| panic!("cannot make {}: {e}", parts.display()));
    let n = if threads == 0 { std::thread::available_parallelism().map(|x| x.get()).unwrap_or(8) } else { threads };
    let next = AtomicUsize::new(0);
    let st = Stats::default();
    let total: u64 = jobs.iter().map(|j| j.size.saturating_sub(j.ctx.offset)).sum();
    let months: Mutex<HashMap<String, (u64, u64)>> = Mutex::default(); // rows of this run, and bytes of their text
    TOTAL.store(total, Ordering::Relaxed);
    DONE.store(0, Ordering::Relaxed);
    // progress on stderr and for the page, while the workers run
    let progress = || {
        // an archive counts with all it holds, and in the total with its size on disk
        let b = st.bytes.load(Ordering::Relaxed).min(total);
        DONE.store(b, Ordering::Relaxed);
        let frac = if total > 0 { b as f64 / total as f64 } else { 0.0 };
        // the bar shrinks on a narrow terminal, and the line is cut to its width (see ui::live)
        let bw = crate::ui::width().saturating_sub(80).clamp(8, 28);
        crate::ui::live(&format!("  {} {} ", crate::ui::pink("parse"), crate::ui::bar(frac, bw)), 10 + bw,
                        &format!("{:>3.0}%  {}/{} files · {:.1}/{:.1} GB · {:.1} GB/s · {} rows", frac * 100.0, st.files.load(Ordering::Relaxed),
                                 jobs.len(), b as f64 / 1e9, total as f64 / 1e9, b as f64 / 1e9 / t0.elapsed().as_secs_f64(), st.rows.load(Ordering::Relaxed)));
    };
    crate::ui::ticking(std::time::Duration::from_secs(1), progress, || std::thread::scope(|sc| {
        for tid in 0..n {
            let (jobs, next, st, parts, months, new_ctx) = (&jobs, &next, &st, &parts, &months, &new_ctx);
            sc.spawn(move || {
                let mut sp = Spiller::new(parts, tid);
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(j) = jobs.get(i) else { break };
                    if crate::CANCEL.load(Ordering::Relaxed) {
                        break; // stopped: take no more files
                    }
                    if let Some(c) = parse_file(&j.path, &j.ctx, jt_compat, st, &mut |r| {
                        if range.is_some_and(|g| !g.keeps(&r.ts_th)) {
                            st.out_of_range.fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                        st.rows.fetch_add(1, Ordering::Relaxed);
                        sp.push(r)
                    }) {
                        new_ctx.lock().unwrap().insert(j.path.clone(), c);
                    }
                }
                sp.flush();
                let mut months = months.lock().unwrap();
                for (m, (rows, text)) in sp.wrote {
                    let e = months.entry(m).or_default();
                    *e = (e.0 + rows, e.1 + text);
                }
            });
        }
    }));
    // stopped before the merge: nothing has been written to OUT yet
    if crate::CANCEL.load(Ordering::Relaxed) {
        eprintln!("\nparse: stopped; nothing written");
        return Parsed::default();
    }
    let t_parse = t0.elapsed().as_secs_f64();
    eprintln!("\nparse: {} files · {:.2} GB · {} lines ({} not JSON) · {} raw rows · {} stuck at a >8 MB line · {:.1}s ({:.0} MB/s) · {} threads",
              st.files.load(Ordering::Relaxed), st.bytes.load(Ordering::Relaxed) as f64 / 1e9, st.lines.load(Ordering::Relaxed),
              st.bad_json.load(Ordering::Relaxed), st.rows.load(Ordering::Relaxed), st.stuck.load(Ordering::Relaxed), t_parse,
              st.bytes.load(Ordering::Relaxed) as f64 / 1e6 / t_parse, n);
    if let Some(g) = range {
        eprintln!("parse: {} rows outside {} left out", st.out_of_range.load(Ordering::Relaxed), g.human());
    }
    DONE.store(total, Ordering::Relaxed);
    crate::PHASE.store(3, Ordering::Relaxed); // from here on a Stop waits: the month files are being replaced
    // merge: months in parallel, each holding only its own rows, as many as there is room for
    let t1 = Instant::now();
    // only months this run wrote rows into are rewritten; every other month file is left as it is
    let ms: Vec<(u64, String)> = months.into_inner().unwrap().into_iter().map(|(m, (rows, text))| (merge::need(&m, out, rows, text), m)).collect();
    let done = Mutex::new(vec![]);
    let (side_by_side, room) = (n.min(ms.len()).max(1), Room::new(ms, room::budget()));
    std::thread::scope(|sc| {
        for _ in 0..side_by_side {
            sc.spawn(|| room.work(|m| {
                let merged = merge_month(&parts, m, out, agent);
                if !keep_parts {
                    let _ = fs::remove_dir_all(parts.join(m)); // its rows are twice on the disk now
                }
                done.lock().unwrap().push(merged);
            }));
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by(|a, b| a.month.cmp(&b.month));
    publish(out, &done);
    for merge::Merged { month: m, rows, copies, .. } in &done {
        eprintln!("  {m}: {rows} rows ({copies} new copies merged) -> {}/{m}.parquet", out.display());
    }
    eprintln!("merge: {} months in {:.1}s · total {:.1}s", done.len(), t1.elapsed().as_secs_f64(), t0.elapsed().as_secs_f64());
    Parsed { ctx: new_ctx.into_inner().unwrap(), bad_lines: st.bad_json.load(Ordering::Relaxed),
             unknown_types: st.drift.into_inner().unwrap().report() }
}
