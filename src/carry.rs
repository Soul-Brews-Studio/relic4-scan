//! `relic-scan carry OLD`: add to a fresh index the rows that only an older one still has, because nothing on disk gives
//! them any more (#137). A new reader rule reaches only files that are read again, so an index is made from scratch to
//! follow it; but a fresh index knows only the files of today.
//!
//! A row of OLD is missing when OUT has neither its line (s, h, idx) nor another copy of its message (content_key, as in the
//! merge). Its line is then looked for by its hash in the files it came from, wherever it stands now:
//!   gone    no file holds it: deleted, rewritten, or not to be opened -> into OUT, through the merge of every other row
//!   read    OUT has read it                                           -> left out: the rules of today give no such row
//!   unread  it is there, but OUT has not read it: newer than its last run, or not of its files, kinds or days (--exclude,
//!           --kind, --month …)                                        -> left out: the next run reads it, or none is to
//! OLD is only read. Its rows are first given the shape of today where a row says enough for that (`today`): the agent, which
//! asks only the path, a session that its line does not name but its file does (#147), and the text of a Codex tool result that
//! was stored as JSON, images included (#155). All else is as OLD read it.
//! A row that both have is as OUT read it, and OLD lends it what only OLD still knows: the file of another session that held the
//! line too and is gone (the one a fork or a resumed session came from), and the model, the id and the tokens of a response of
//! which no file holds the rest any more.
//! What OLD knows of the files that are gone, and of what a rewritten one said before, goes into OUT's _gone.tsv, and the
//! tables are made again, also when no row is missing: so every session with rows has its row in meta/sessions.parquet (#146).

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use arrow::array::{Array, ArrayRef, BooleanArray, Int64Array, ListBuilder, RecordBatch, StringArray, StringBuilder};
use arrow::datatypes::Schema;
use arrow::ipc::writer::FileWriter;
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::RowSelection;

use crate::parse::merge::{LENT, month_reader, unreadable};
use crate::state::FileState;
use crate::{engine, ledger, manifest, map, meta, num, parse, range, scan, scanlog, state};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Carried {
    /// rows of OLD that nothing on disk gives any more: carried over
    pub gone: u64,
    /// sessions of theirs that had no row in OUT
    pub sessions: u64,
    pub read: u64,
    pub unread: u64,
    /// rows that OUT has as well: a file of another session that held them too, or the tokens, taken over from OLD
    pub lent: u64,
    /// files that are gone or were rewritten, and said something of their sessions that only OLD knows: taken over
    pub files: u64,
}

/// A row that OUT has not: which month, which row of it, its line's hash, its session, when it was, and its files.
struct Lost {
    month: usize,
    row: usize,
    h: i64,
    sid: String,
    when: u64,
    files: Vec<usize>,
}

/// A row that both have, and what OLD may know of it that OUT does not: that it is of the sessions of these `files` too, if they
/// have the line no more; and of its response, if one of the files `of` it has lost lines since OLD read them.
struct Lent {
    month: usize,
    row: usize,
    h: i64,
    files: Vec<usize>,
    of: Vec<usize>,
}

/// What OUT has of a month, to be asked for each row of OLD.
#[derive(Default)]
struct Has {
    /// each row, with its response, and whether it says which model answered
    rows: HashMap<(usize, i64, i64), (u64, bool)>,
    /// each row with each session it is of
    sessions: HashSet<u64>,
    /// each response, with its tokens
    tokens: HashMap<u64, [i64; 4]>,
    /// the session and time of each row, in order
    times: Vec<u64>,
}

enum Look {
    Gone,
    Unread,
    /// the wanted lines the file holds: up to where OUT has read it, and after that
    Holds(HashSet<i64>, HashSet<i64>),
}

fn columns(p: &Path, names: &[&str]) -> impl Iterator<Item = RecordBatch> {
    let b = month_reader(p);
    let mask = ProjectionMask::columns(b.parquet_schema(), names.iter().copied());
    b.with_projection(mask).build().unwrap().map(move |b| b.unwrap_or_else(|e| unreadable(p, &e)))
}

/// These rows of a month file, whole; few at a time, because one row can hold several MB.
fn pick(p: &Path, rows: impl Iterator<Item = usize>) -> impl Iterator<Item = RecordBatch> {
    let b = month_reader(p);
    let total = b.metadata().file_metadata().num_rows() as usize;
    let rows = RowSelection::from_consecutive_ranges(rows.map(|r| r..r + 1), total);
    b.with_batch_size(128).with_row_selection(rows).build().unwrap().map(move |b| b.unwrap_or_else(|e| unreadable(p, &e)))
}

fn col<'a, T: 'static>(b: &'a RecordBatch, name: &str) -> &'a T {
    b.column_by_name(name).and_then(|c| c.as_any().downcast_ref::<T>()).unwrap_or_else(|| panic!("no column {name}"))
}

/// (s, h, idx) of row i. The streams are text, tools and thinking: no two names are of one length.
fn key(b: &RecordBatch, i: usize) -> (usize, i64, i64) {
    (col::<StringArray>(b, "s").value(i).len(), col::<Int64Array>(b, "h").value(i), col::<Int64Array>(b, "idx").value(i))
}

fn text<'a>(b: &'a RecordBatch, name: &str, i: usize) -> &'a str {
    let c = col::<StringArray>(b, name);
    if c.is_null(i) { "" } else { c.value(i) }
}

fn hash(x: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    x.hash(&mut h);
    h.finish()
}

/// The columns that say what response a row is of, which came later than the others.
const RESPONSE: [&str; 6] = ["model", "msg_id", "out_tokens", "in_tokens", "cache_read", "cache_write"];

/// The response of row i, 0 when it is of none, and whether it says the model; and the tokens that stand on it.
fn response(b: &RecordBatch, i: usize) -> ((u64, bool), Option<[i64; 4]>) {
    let n = |name: &str| b.column_by_name(name)?.as_any().downcast_ref::<Int64Array>().filter(|c| !c.is_null(i)).map(|c| c.value(i));
    let s = |name: &str| b.column_by_name(name)?.as_any().downcast_ref::<StringArray>().filter(|c| !c.is_null(i)).map(|c| c.value(i));
    let [model, id, out, more @ ..] = RESPONSE;
    ((s(id).map_or(0, hash), s(model).is_some()), n(out).map(|out| [Some(out), n(more[0]), n(more[1]), n(more[2])].map(|t| t.unwrap_or(0))))
}

/// The session that today's rules give a row: a Codex line names none, and its file does in its name; the same for any other
/// line that names none.
fn sid_today<'a>(had: &'a str, file: &'a str) -> &'a str {
    let named = if had.is_empty() || engine::engine_of(file) == "codex" { engine::session_in_name(file) } else { "" };
    if named.is_empty() { had } else { named }
}

/// The kinds OUT was indexed with; none when a run of it read every kind.
fn kinds(out: &Path) -> Result<Vec<String>, String> {
    let runs: Vec<Vec<String>> = scanlog::read(out)?.iter().filter(|e| e["job"] == "index")
        .map(|e| serde_json::from_value(e["kind"].clone()).unwrap_or_default()).collect();
    Ok(if runs.iter().any(|k| k.is_empty()) { vec![] } else { runs.concat() })
}

fn months(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir).into_iter().flatten().flatten()
        .filter_map(|e| meta::month_of(&e.file_name().to_string_lossy()).map(str::to_string)).collect()
}

/// `end`: the byte OUT has read the file to, if it reads it.
fn look(path: &str, want: &HashSet<i64>, end: Option<u64>) -> Look {
    if fs::File::open(path).is_err() {
        return Look::Gone;
    }
    let Some(end) = end else { return Look::Unread };
    let (mut read, mut unread, mut at) = (HashSet::new(), HashSet::new(), 0);
    parse::each_line(path, 0, 8 << 20, &AtomicU64::new(0), &mut |line| {
        // a last line that was read before its "\n" was written has the hash without it
        let found = [line, line.strip_suffix(b"\n").unwrap_or(line)].map(engine::key).into_iter().filter(|h| want.contains(h));
        if at < end { read.extend(found) } else { unread.extend(found) }
        at += line.len() as u64;
        read.len() < want.len()
    });
    Look::Holds(read, unread)
}

/// Rows of OLD as a run of today would give them, under OUT's own name; from those of their files that are to `stay`.
fn today(b: &RecordBatch, agent: &str, stay: impl Fn(usize, &str) -> bool) -> RecordBatch {
    let (mut from, mut names) = (ListBuilder::new(StringBuilder::new()), ListBuilder::new(StringBuilder::new()));
    let (mut engines, mut sids, mut bodies, mut reds) = (vec![], vec![], vec![], vec![]);
    let copies = parse::merge::Copies::new(b);
    for i in 0..b.num_rows() {
        let file = copies.at(i).map(|c| c.0).filter(|p| stay(i, p)).min();
        engines.push(file.map_or(text(b, "engine", i), |p| engine::engine_of(p)));
        let had = text(b, "sid", i);
        sids.push(sid_today(had, file.unwrap_or("")));
        // without a session, one row stood for the same words in the files of several; each has its own today
        let its = |p: &str| stay(i, p) && (!had.is_empty() || engine::session_in_name(p) == sids[i]);
        copies.at(i).filter(|c| its(c.0)).for_each(|(p, l)| from.values().append_value(format!("{agent}:{p}:{l}")));
        from.append(true);
        names.values().append_value(agent);
        names.append(true);
        let (body, mut red) = (col::<StringArray>(b, "body"), Cow::Borrowed(text(b, "red", i)));
        let mut body = (!body.is_null(i)).then(|| Cow::Borrowed(body.value(i)));
        if engines[i] == "codex" && text(b, "kind", i) == "result" && let Some(t) = body.as_deref().and_then(engine::text_of_blocks) {
            // JSON hides a secret from some of the rules, so its text goes through them again
            let (t, kinds) = engine::redact(&t);
            let all: BTreeSet<&str> = red.split(',').chain(kinds.split(',')).filter(|k| !k.is_empty()).collect();
            (body, red) = (Some(Cow::Owned(t)), Cow::Owned(all.into_iter().collect::<Vec<_>>().join(",")));
        }
        bodies.push(body);
        reds.push((!red.is_empty()).then_some(red));
    }
    // the lists are written anew, as arrow-rs names the inside of one; pyarrow and DuckDB name it otherwise (#143)
    let (from, names) = (from.finish(), names.finish());
    let schema = Arc::new(Schema::new(b.schema().fields().iter().map(|f| {
        if matches!(f.name().as_str(), "sources" | "machines") { Arc::new(f.as_ref().clone().with_data_type(from.data_type().clone())) } else { f.clone() }
    }).collect::<Vec<_>>()));
    let (from, names): (ArrayRef, ArrayRef) = (Arc::new(from), Arc::new(names));
    let cols = schema.fields().iter().zip(b.columns()).map(|(f, c)| match f.name().as_str() {
        "engine" => Arc::new(StringArray::from_iter_values(&engines)),
        "sid" => Arc::new(StringArray::from_iter_values(&sids)),
        "body" => Arc::new(StringArray::from_iter(&bodies)),
        "red" => Arc::new(StringArray::from_iter(&reds)),
        "sources" => from.clone(),
        "machines" => names.clone(),
        _ => c.clone(),
    }).collect();
    RecordBatch::try_new(schema, cols).unwrap()
}

/// These rows of a month of OLD, each batch as `shape` makes it of them (which begins with the given one), as a part of this run.
fn write_part(old: &Path, rows: &[usize], to: &Path, shape: impl Fn(&RecordBatch, usize) -> RecordBatch) {
    let (mut w, mut at): (Option<FileWriter<fs::File>>, usize) = (None, 0);
    for b in pick(old, rows.iter().copied()) {
        let b = shape(&b, at);
        at += b.num_rows();
        w.get_or_insert_with(|| FileWriter::try_new(fs::File::create(to).unwrap(), &b.schema()).unwrap()).write(&b).unwrap();
    }
    w.unwrap().finish().unwrap();
}

/// These rows without what they say of their response, where `keep` does not say so.
fn only_response(b: RecordBatch, keep: impl Fn(usize) -> bool) -> RecordBatch {
    let not: BooleanArray = (0..b.num_rows()).map(|i| Some(!keep(i))).collect();
    let cols = b.schema().fields().iter().zip(b.columns()).map(|(f, c)| {
        if RESPONSE.contains(&f.name().as_str()) { arrow::compute::nullif(c, &not).unwrap() } else { c.clone() }
    }).collect();
    RecordBatch::try_new(b.schema(), cols).unwrap()
}

pub fn carry(old: &Path, out: &Path, threads: usize, dry_run: bool) -> Result<Carried, String> {
    // its rows are picked by their place in the month files, which are opened again for it: no run may write them between
    let _old = crate::try_lock_to_read(old)?;
    let (theirs, ours) = (months(old), months(out));
    if theirs.is_empty() {
        return Err(format!("no month files in {}", old.display()));
    }
    if fs::canonicalize(old).ok() == fs::canonicalize(out).ok() {
        return Err("the older index and --out are the same folder".into());
    }
    // empty when no transcript is left on disk: the older index is all there is then
    if !out.join("_state.tsv").is_file() {
        return Err(format!("no {0}/_state.tsv (run `relic-scan run --out {0}` first)", out.display()));
    }
    if let Some((p, why)) = state::unreadable(old).chain(state::unreadable(out)).next() {
        return Err(format!("{} cannot be read: {why}", p.display()));
    }
    let st = state::load(out);
    // a file that OUT has read, maybe under another path: a home that moved, with a link to it in its old place
    let by_ino: HashMap<u64, (&String, &FileState)> = st.iter().map(|(p, s)| (s.ino, (p, s))).collect();
    let here = |p: &str| st.get_key_value(p).or_else(|| {
        let ino = fs::metadata(p).ok()?.ino();
        by_ino.get(&ino).copied().filter(|x| x.1.is_start_of(p))
    });
    // a row that OUT lost with a month's file would pass for one that today's rules do not give
    if let Some(l) = manifest::check(out, true)?.into_iter().chain(manifest::still_lost(out)).find(|c| c.lost()) {
        return Err(format!("{}: {l}. Make a new index and carry this one into it, and what else you have of it", out.display()));
    }
    for l in manifest::check(old, false)?.iter().filter(|c| c.lost()) {
        eprintln!("carry: {}: {l}. What no transcript on disk gives any more cannot be carried over", old.display());
    }
    let (kinds, days) = (kinds(out)?, range::Range::read(out));
    let kind = |p: &str| p.rsplit('/').skip(1).find_map(scan::agent_kind).unwrap_or(engine::engine_of(p));
    let mut r = Carried::default();
    let (mut lost, mut known): (Vec<Lost>, HashSet<String>) = Default::default();
    let mut files: HashMap<String, usize> = HashMap::new();
    let mut lent: Vec<Lent> = vec![];
    let mut whose = meta::Sessions::default();
    let all: Vec<&String> = theirs.union(&ours).collect();
    for (m, name) in all.iter().enumerate() {
        let file = format!("{name}.parquet");
        let mut has = Has::default();
        if ours.contains(*name) {
            let more = if theirs.contains(*name) { &["sources", "machines"][..] } else { &[] };
            for b in columns(&out.join(&file), &[&["s", "h", "idx", "sid", "ts"], more, &RESPONSE].concat()) {
                known.extend(col::<StringArray>(&b, "sid").iter().flatten().map(str::to_string));
                if more.is_empty() {
                    continue;
                }
                let copies = parse::merge::Copies::new(&b);
                for i in 0..b.num_rows() {
                    let (k, sid, (of, tokens)) = (key(&b, i), text(&b, "sid", i), response(&b, i));
                    has.rows.insert(k, of);
                    has.times.push(hash((sid, text(&b, "ts", i))));
                    has.sessions.extend(copies.at(i).filter_map(|c| whose.of(c.0, sid)).map(|s| hash((k, s))));
                    if let Some(t) = tokens {
                        has.tokens.insert(of.0, t);
                    }
                }
            }
        }
        if !theirs.contains(*name) {
            continue;
        }
        let (first, mut at) = (lost.len(), 0);
        for b in columns(&old.join(&file), &[&["s", "h", "idx", "sid", "ts", "ts_th", "sources", "machines"], &RESPONSE[..]].concat()) {
            let copies = parse::merge::Copies::new(&b);
            let mut file = |p: &str| files.get(p).copied().unwrap_or_else(|| {
                files.insert(p.to_string(), files.len());
                files.len() - 1
            });
            for i in 0..b.num_rows() {
                let (k, row) = (key(&b, i), at + i);
                let had = text(&b, "sid", i);
                if let Some(&(has_id, has_model)) = has.rows.get(&k) {
                    let sid = sid_today(had, copies.at(i).map(|c| c.0).min().unwrap_or(""));
                    let not_here = |p: &&str| whose.of(p, sid).is_some_and(|s| !has.sessions.contains(&hash((k, s))));
                    let theirs: Vec<usize> = copies.at(i).map(|c| c.0).filter(not_here).map(&mut file).collect();
                    // the tokens of a response are the largest that a line of it says; those of Codex have a line of their own, and
                    // the rules for it have changed: where OUT has them, they are right
                    let ((id, model), tokens) = response(&b, i);
                    let more = || tokens.zip(has.tokens.get(&id)).is_some_and(|(t, h)| (0..4).any(|k| t[k] > h[k]))
                        && copies.at(i).any(|c| engine::engine_of(c.0) != "codex");
                    let of = if model && !has_model || id != 0 && (has_id == 0 || has_id == id && more()) {
                        copies.at(i).map(|c| file(c.0)).collect()
                    } else {
                        vec![]
                    };
                    if !theirs.is_empty() || !of.is_empty() {
                        lent.push(Lent { month: m, row, h: k.1, files: theirs, of });
                    }
                    continue;
                }
                let from: Vec<&str> = copies.at(i).map(|c| c.0).collect();
                if days.as_ref().is_some_and(|d| !d.keeps(text(&b, "ts_th", i)))
                    || !kinds.is_empty() && !from.iter().any(|p| kinds.iter().any(|k| k == kind(p))) {
                    r.unread += 1;
                    continue;
                }
                let sid = sid_today(had, from.iter().min().unwrap_or(&""));
                let when = hash((sid, text(&b, "ts", i)));
                lost.push(Lost { month: m, row, h: k.1, sid: sid.into(), when, files: from.into_iter().map(&mut file).collect() });
            }
            at += b.num_rows();
        }
        // not missing: OUT has the message from another line, another copy of the session
        let asked: HashSet<u64> = lost[first..].iter().map(|l| l.when).collect();
        let near = (0..has.times.len()).filter(|&i| asked.contains(&has.times[i]));
        let mut said: HashSet<[u8; 16]> = if asked.is_empty() || has.times.is_empty() { HashSet::new() }
            else { pick(&out.join(&file), near).flat_map(|b| parse::merge::says(&b)).collect() };
        let mine: Vec<[u8; 16]> = pick(&old.join(&file), lost[first..].iter().map(|l| l.row))
            .flat_map(|b| parse::merge::says(&today(&b, "", |_, _| true))).collect();
        let mut news = mine.into_iter().map(|k| said.insert(k));
        lost.retain(|l| l.month != m || news.next().unwrap());
    }
    // what to look for in each file the missing rows came from
    let mut want: Vec<HashSet<i64>> = vec![HashSet::new(); files.len()];
    lost.iter().for_each(|l| l.files.iter().for_each(|&f| { want[f].insert(l.h); }));
    lent.iter().for_each(|l| l.files.iter().for_each(|&f| { want[f].insert(l.h); }));
    let mut paths = vec![String::new(); want.len()];
    files.into_iter().for_each(|(p, f)| paths[f] = p);
    // an archived rollout (.zst) is read whole or not at all, and its offset is its compressed size
    let end = |p: &str| here(p).map(|x| if p.ends_with(".zst") { u64::MAX } else { x.1.ctx.offset });
    let looks = ledger::each_path(&paths, threads, |f, p| if want[f].is_empty() { Look::Gone } else { look(p, &want[f], end(p)) });
    // what the files that are gone said of their sessions; and of one that OUT has read, what its lines do not say any more
    let had = state::load_gone(out);
    let mut left = state::load_gone(old);
    state::load(old).into_iter().for_each(|(p, s)| state::put(&mut left, &p, s, state::then));
    // a file has lost lines when OLD read a version of it that no file of its session begins with now, whatever that is called
    let had_more: HashSet<&str> = lent.iter().flat_map(|l| &l.of).map(|&f| paths[f].as_str()).collect();
    let versions = if had_more.is_empty() { ledger::Ledger::default() } else { ledger::load_of(old, &had_more) };
    let begin: Vec<String> = st.iter().filter(|(_, s)| versions.by_first.contains_key(&s.ctx.first)).map(|(p, _)| p.clone()).collect();
    let still: HashSet<(i64, ledger::Chain)> = ledger::each_path(&begin, threads, |_, p| {
        let mut v = vec![];
        ledger::begins_with(&versions, p, &mut |x, _| v.push((x.lines, x.chain)));
        v
    }).into_iter().flatten().collect();
    let less: HashSet<&str> = versions.by_first.values().flatten().filter(|v| !still.contains(&(v.lines, v.chain))).map(|v| v.path.as_str()).collect();
    let mut gone: Vec<Vec<usize>> = vec![vec![]; all.len()];
    let mut sessions = HashSet::new();
    for l in &lost {
        let any = |is: &dyn Fn(&Look) -> bool| l.files.iter().any(|&f| is(&looks[f]));
        if any(&|x| matches!(x, Look::Holds(read, _) if read.contains(&l.h))) {
            r.read += 1;
        } else if any(&|x| matches!(x, Look::Unread) || matches!(x, Look::Holds(_, unread) if unread.contains(&l.h))) {
            r.unread += 1;
        } else {
            r.gone += 1;
            gone[l.month].push(l.row);
            if !known.contains(&l.sid) {
                sessions.insert(&l.sid);
            }
        }
    }
    r.sessions = sessions.len() as u64;
    let is_gone = |f: usize, h: i64| match &looks[f] {
        Look::Gone => true,
        Look::Unread => false,
        Look::Holds(read, unread) => !read.contains(&h) && !unread.contains(&h),
    };
    lent.iter_mut().for_each(|l| {
        l.files.retain(|&f| is_gone(f, l.h));
        l.of.retain(|&f| less.contains(paths[f].as_str()));
    });
    lent.retain(|l| !l.files.is_empty() || !l.of.is_empty());
    r.lent = lent.len() as u64;
    let mut kept = state::Gone::new();
    for (p, of) in left {
        if !kinds.is_empty() && !kinds.iter().any(|k| k == kind(&p)) {
            continue;
        }
        let (p, now) = here(&p).map_or((p.as_str(), None), |(q, s)| (q.as_str(), Some(s)));
        for mut s in of {
            s.ctx.meta.drop_format_number();
            // the file as OUT knows it, while it was of this session
            let is = |h: &&FileState| h.is_one_with(&s, p);
            let knows = had.get(p).into_iter().flatten().rfind(is).into_iter().chain(now.filter(is)).cloned().reduce(state::then);
            let news = match (now, knows) {
                (Some(now), Some(h)) if is(&now) => {
                    // where it began: OUT has read the whole file, and an older version could have it wrong (its states have no
                    // hash of the end). When the file has lost its beginning, or OLD is of today, OLD knows
                    let earlier = s.tail_hash.is_some() || ![0, h.ctx.first].contains(&s.ctx.first) && h.ctx.first != 0;
                    s.ctx.meta = std::mem::take(&mut s.ctx.meta).beyond(&h.ctx.meta, earlier);
                    // its last line was later: gone, unless it is one of those that OUT has yet to read
                    s.ctx.meta != Default::default() || s.ctx.last_ms > h.ctx.last_ms && !(s.is_start_of(p) && state::has_more(p, now.ctx.offset))
                }
                (now, h) => (now.is_some() || fs::File::open(p).is_err())
                    && h.is_none_or(|h| state::both(s.clone(), h.clone()).ctx.meta != h.ctx.meta || s.ctx.last_ms > h.ctx.last_ms),
            };
            if news {
                state::put(&mut kept, p, s, state::both);
            }
        }
    }
    let mut left = kept;
    state::drop_copies(&mut left, &had, &st);
    r.files = left.values().map(Vec::len).sum::<usize>() as u64;
    if dry_run {
        return Ok(r);
    }
    // an index that has no row yet takes the name of the one whose rows it gets
    let agent = [out, old].into_iter().find_map(|d| crate::agents_of(d).into_iter().next()).unwrap_or_else(crate::default_agent);
    let (parts, mut merged) = (out.join("_parts"), vec![]);
    let _ = fs::remove_dir_all(&parts);
    let scratch = parse::Scratch(parts.clone());
    for (m, (name, rows)) in all.iter().zip(&gone).enumerate() {
        let lent: Vec<&Lent> = lent.iter().filter(|l| l.month == m).collect();
        if rows.is_empty() && lent.is_empty() {
            continue;
        }
        let (month, part) = (old.join(format!("{name}.parquet")), parts.join(name));
        fs::create_dir_all(&part).unwrap();
        if !rows.is_empty() {
            write_part(&month, rows, &part.join("carry.arrow"), |b, _| today(b, &agent, |_, _| true));
        }
        if !lent.is_empty() {
            write_part(&month, &lent.iter().map(|l| l.row).collect::<Vec<_>>(), &part.join(LENT), |b, at| {
                let b = today(b, &agent, |i, p| lent[at + i].files.iter().any(|&f| paths[f] == p));
                only_response(b, |i| !lent[at + i].of.is_empty())
            });
        }
        merged.push(parse::merge_month(&parts, name, out, &agent));
    }
    parse::publish(out, &merged);
    drop(scratch);
    state::keep_gone(out, left, &st, state::both);
    meta::build(out, &agent, &st, threads);
    manifest::build(out);
    map::build(out, &agent);
    Ok(r)
}

/// What `carry` did, for people.
pub fn say(r: &Carried, old: &str, dry_run: bool) -> Vec<String> {
    let mut v = vec![match (r.gone, dry_run) {
        (0, _) => format!("nothing to carry over from {old}"),
        (n, true) => format!("{} rows would be carried over from {old}: nothing on disk gives them any more", num(n)),
        (n, false) => format!("{} rows carried over from {old}: nothing on disk gives them any more", num(n)),
    }];
    if r.sessions > 0 {
        v.push(format!("{} sessions had no row in this index", num(r.sessions)));
    }
    if r.files > 0 {
        v.push(format!("{} deleted or rewritten files: the folder, title and branch that only they gave their sessions {}", num(r.files),
                       if dry_run { "would be taken over as well" } else { "are taken over as well" }));
    }
    if r.lent > 0 {
        v.push(format!("{} rows that this index has as well {} of a deleted file's session again, or have the tokens that only it knew", num(r.lent),
                       if dry_run { "would be" } else { "are" }));
    }
    if r.read > 0 {
        v.push(format!("{} rows left out: their line is still in its file, and today's rules give no such row", num(r.read)));
    }
    if r.unread > 0 {
        v.push(format!("{} rows left out: this index has not read them (newer than its last run, or --kind, --exclude or a range)", num(r.unread)));
    }
    v
}

#[cfg(test)]
#[path = "carry_tests.rs"]
pub(crate) mod tests;
