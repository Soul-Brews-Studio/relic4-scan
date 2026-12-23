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
//! What OLD knows of the files that are gone, and of what a rewritten one said before, goes into OUT's _gone.tsv, and the
//! tables are made again, also when no row is missing: so every session with rows has its row in meta/sessions.parquet (#146).

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use arrow::array::{Array, ArrayRef, Int64Array, ListBuilder, RecordBatch, StringArray, StringBuilder};
use arrow::datatypes::Schema;
use arrow::ipc::writer::FileWriter;
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::RowSelection;

use crate::parse::merge::{month_reader, unreadable};
use crate::{engine, ledger, manifest, map, meta, num, parse, range, scan, scanlog, state};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Carried {
    /// rows of OLD that nothing on disk gives any more: carried over
    pub gone: u64,
    /// sessions of theirs that had no row in OUT
    pub sessions: u64,
    pub read: u64,
    pub unread: u64,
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

/// A session and a time: two rows that say the same are of one session and one time.
fn when(sid: &str, ts: &str) -> u64 {
    let mut h = DefaultHasher::new();
    (sid, ts).hash(&mut h);
    h.finish()
}

/// The kinds OUT was indexed with; none when a run of it read every kind.
fn kinds(out: &Path) -> Vec<String> {
    let runs: Vec<Vec<String>> = scanlog::read(out).iter().filter(|e| e["job"] == "index")
        .map(|e| serde_json::from_value(e["kind"].clone()).unwrap_or_default()).collect();
    if runs.iter().any(|k| k.is_empty()) { vec![] } else { runs.concat() }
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

/// Rows of OLD as a run of today would give them, under OUT's own name.
fn today(b: &RecordBatch, agent: &str) -> RecordBatch {
    let (mut from, mut names) = (ListBuilder::new(StringBuilder::new()), ListBuilder::new(StringBuilder::new()));
    let (mut engines, mut sids, mut bodies, mut reds) = (vec![], vec![], vec![], vec![]);
    let copies = parse::merge::Copies::new(b);
    for i in 0..b.num_rows() {
        let file = copies.at(i).map(|c| c.0).min();
        engines.push(file.map_or(text(b, "engine", i), |p| engine::engine_of(p)));
        let had = text(b, "sid", i);
        sids.push(engine::session_or_named(had, file.unwrap_or("")));
        // without a session, one row stood for the same words in the files of several; each has its own today
        let its = |p: &str| !had.is_empty() || engine::session_in_name(p) == sids[i];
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

/// These rows of a month of OLD as raw rows of this run.
fn write_part(old: &Path, rows: &[usize], agent: &str, to: &Path) {
    let mut w: Option<FileWriter<fs::File>> = None;
    for b in pick(old, rows.iter().copied()) {
        let b = today(&b, agent);
        w.get_or_insert_with(|| FileWriter::try_new(fs::File::create(to).unwrap(), &b.schema()).unwrap()).write(&b).unwrap();
    }
    w.unwrap().finish().unwrap();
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
    let st = state::load(out);
    if st.is_empty() {
        return Err(format!("no {0}/_state.tsv (run `relic-scan run --out {0}` first)", out.display()));
    }
    // a row that OUT lost with a month's file would pass for one that today's rules do not give
    if let Some(l) = manifest::check(out)?.first() {
        return Err(format!("{}: {l}. Make a new index and carry this one into it, and what else you have of it", out.display()));
    }
    for l in manifest::check(old)? {
        eprintln!("carry: {}: {l}. What no transcript on disk gives any more cannot be carried over", old.display());
    }
    let (kinds, days) = (kinds(out), range::Range::read(out));
    let kind = |p: &str| p.rsplit('/').skip(1).find_map(scan::agent_kind).unwrap_or(engine::engine_of(p));
    let mut r = Carried::default();
    let (mut lost, mut known): (Vec<Lost>, HashSet<String>) = Default::default();
    let mut files: HashMap<String, usize> = HashMap::new();
    let all: Vec<&String> = theirs.union(&ours).collect();
    for (m, name) in all.iter().enumerate() {
        let file = format!("{name}.parquet");
        let (mut has, mut times) = (HashSet::new(), vec![]);
        if ours.contains(*name) {
            for b in columns(&out.join(&file), &["s", "h", "idx", "sid", "ts"]) {
                has.extend((0..b.num_rows()).map(|i| key(&b, i)));
                times.extend((0..b.num_rows()).map(|i| when(text(&b, "sid", i), text(&b, "ts", i))));
                known.extend(col::<StringArray>(&b, "sid").iter().flatten().map(str::to_string));
            }
        }
        if !theirs.contains(*name) {
            continue;
        }
        let (first, mut at) = (lost.len(), 0);
        for b in columns(&old.join(&file), &["s", "h", "idx", "sid", "ts", "ts_th", "sources", "machines"]) {
            let copies = parse::merge::Copies::new(&b);
            for i in (0..b.num_rows()).filter(|&i| !has.contains(&key(&b, i))) {
                let from: Vec<&str> = copies.at(i).map(|c| c.0).collect();
                if days.as_ref().is_some_and(|d| !d.keeps(text(&b, "ts_th", i)))
                    || !kinds.is_empty() && !from.iter().any(|p| kinds.iter().any(|k| k == kind(p))) {
                    r.unread += 1;
                    continue;
                }
                let h = col::<Int64Array>(&b, "h").value(i);
                let sid = engine::session_or_named(text(&b, "sid", i), from.iter().min().unwrap_or(&""));
                let when = when(sid, text(&b, "ts", i));
                let files = from.iter().map(|p| {
                    let n = files.len();
                    *files.entry(p.to_string()).or_insert(n)
                }).collect();
                lost.push(Lost { month: m, row: at + i, h, sid: sid.into(), when, files });
            }
            at += b.num_rows();
        }
        // not missing: OUT has the message from another line, another copy of the session
        let asked: HashSet<u64> = lost[first..].iter().map(|l| l.when).collect();
        let near = (0..times.len()).filter(|&i| asked.contains(&times[i]));
        let mut said: HashSet<[u8; 16]> = if asked.is_empty() || times.is_empty() { HashSet::new() }
            else { pick(&out.join(&file), near).flat_map(|b| parse::merge::says(&b)).collect() };
        let mine: Vec<[u8; 16]> = pick(&old.join(&file), lost[first..].iter().map(|l| l.row)).flat_map(|b| parse::merge::says(&today(&b, ""))).collect();
        let mut news = mine.into_iter().map(|k| said.insert(k));
        lost.retain(|l| l.month != m || news.next().unwrap());
    }
    // what to look for in each file the missing rows came from
    let mut want: Vec<HashSet<i64>> = vec![HashSet::new(); files.len()];
    lost.iter().for_each(|l| l.files.iter().for_each(|&f| { want[f].insert(l.h); }));
    let mut paths = vec![String::new(); want.len()];
    files.into_iter().for_each(|(p, f)| paths[f] = p);
    // an archived rollout (.zst) is read whole or not at all, and its offset is its compressed size
    let end = |p: &str| st.get(p).map(|s| if p.ends_with(".zst") { u64::MAX } else { s.ctx.offset });
    let looks = ledger::each_path(&paths, threads, |f, p| if want[f].is_empty() { Look::Gone } else { look(p, &want[f], end(p)) });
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
    // what the files that are gone said of their sessions; and of one that OUT has read, what its lines do not say any more
    let had = state::load_gone(out);
    let mut left = state::load_gone(old);
    for (p, s) in state::load(old) {
        let s = match left.remove(&p) {
            Some(before) => state::then(before, s),
            None => s,
        };
        left.insert(p, s);
    }
    left.retain(|p, s| {
        s.ctx.meta.drop_format_number();
        let here = [had.get(p), st.get(p)].into_iter().flatten().cloned().reduce(state::then);
        if !kinds.is_empty() && !kinds.iter().any(|k| k == kind(p)) {
            false
        } else if let Some(h) = here.as_ref().filter(|_| st.contains_key(p)) {
            s.ctx.meta = std::mem::take(&mut s.ctx.meta).beyond(&h.ctx.meta);
            s.ctx.meta != Default::default()
        } else {
            fs::File::open(p).is_err() && here.is_none_or(|h| state::both(s.clone(), h.clone()).ctx.meta != h.ctx.meta)
        }
    });
    state::drop_copies(&mut left, &[&had, &st]);
    r.files = left.len() as u64;
    if dry_run {
        return Ok(r);
    }
    let agent = crate::agent_for(out, None)?;
    let parts = out.join("_parts");
    let _ = fs::remove_dir_all(&parts);
    let scratch = parse::Scratch(parts.clone());
    for (name, rows) in all.iter().zip(&gone).filter(|x| !x.1.is_empty()) {
        let (file, part) = (format!("{name}.parquet"), parts.join(name));
        fs::create_dir_all(&part).unwrap();
        write_part(&old.join(&file), rows, &agent, &part.join("carry.arrow"));
        parse::merge_month(&parts, name, out, &agent);
    }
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
