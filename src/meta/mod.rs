//! `relic-scan meta` (and the last step of `run`): the month files + _state.tsv -> OUT/meta/files.parquet and
//! OUT/meta/sessions.parquet. A Rust port of agent-relic-v4 `relic4 meta --from-scan` (src/relic4/meta.py): the same
//! columns, the same path rules (sql.py MACROS), with no truth import and no DuckDB.
//!
//!   per month (cached):  every row's sources -> per file:    n_rows, text_rows, rows by type, first_ts, last_ts
//!                                            -> per session: distinct rows, text rows, text messages, first/last ts
//!                        OUT/meta/cache/YYYY-MM.tsv, redone only when YYYY-MM.parquet changed (size or mtime)
//!   whole (every run):   _state.tsv files + the month caches -> files.parquet (one row per file on disk)
//!                        and the files that are gone         -> sessions.parquet (one row per session, copies folded)
//!
//! Every id a row carries is a session, and has one row here. Its files are those with its id in their name, and those whose
//! rows carry it when their name has none (`whose`). A file that is gone has rows in the months still, so its session has its
//! row still (#146): `copies` and `size` count the files on disk and are 0 when there is none; what the file said about the
//! session is in _gone.tsv. A session that only the rows of other files name (those of its subagents) has `n_rows` 0 (#156).
//!
//! It lives in OUT/meta/, not beside the months: `relic4 truth import --from-scan` reads every OUT/*.parquet as a month.
//! One difference from meta.py: a session's counts include rows whose only source file has since been deleted
//! (truth is append-only, so those rows still belong to the session); meta.py drops them as orphans.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use arrow::array::{Array, ArrayRef, BooleanArray, Int64Array, ListBuilder, RecordBatch, StringArray, StringBuilder};
use arrow::datatypes::{Field, Schema};
use parquet::arrow::{ArrowWriter, ProjectionMask};
use parquet::basic::{Compression, ZstdLevel};
use parquet::file::properties::WriterProperties;
use regex::Regex;

use crate::state::FileState;

mod agg;
mod rules;
#[cfg(test)]
mod tests;

pub use agg::*;
pub use rules::*;

// ---------- output ----------

fn utf8(rows: impl Iterator<Item = Option<String>>) -> ArrayRef {
    Arc::new(rows.collect::<StringArray>())
}

fn i64s(rows: impl Iterator<Item = Option<i64>>) -> ArrayRef {
    Arc::new(rows.collect::<Int64Array>())
}

fn lists(rows: impl Iterator<Item = Vec<String>>) -> ArrayRef {
    let mut b = ListBuilder::new(StringBuilder::new());
    for v in rows {
        for x in v {
            b.values().append_value(x);
        }
        b.append(true);
    }
    Arc::new(b.finish())
}

fn int_lists(rows: impl Iterator<Item = Vec<i64>>) -> ArrayRef {
    let mut b = ListBuilder::new(arrow::array::Int64Builder::new());
    for v in rows {
        for x in v {
            b.values().append_value(x);
        }
        b.append(true);
    }
    Arc::new(b.finish())
}

fn write_parquet(p: &Path, cols: Vec<(&str, ArrayRef)>) {
    let schema = Arc::new(Schema::new(cols.iter().map(|(n, a)| Field::new(*n, a.data_type().clone(), true)).collect::<Vec<_>>()));
    let batch = RecordBatch::try_new(schema.clone(), cols.into_iter().map(|(_, a)| a).collect()).unwrap();
    let tmp = crate::parse::Scratch(p.with_extension("parquet.part"));
    let props = WriterProperties::builder().set_compression(Compression::ZSTD(ZstdLevel::try_new(3).unwrap())).build();
    let mut w = ArrowWriter::try_new(fs::File::create(&tmp.0).unwrap(), schema, Some(props)).unwrap();
    w.write(&batch).unwrap();
    w.into_inner().unwrap().sync_all().unwrap();
    fs::rename(&tmp.0, p).unwrap();
}

/// A file on disk, or one that is gone, in a state it was left in.
struct FileRow {
    path: String,
    home: String,
    on_disk: bool,
    /// the session it is of
    key: Option<Key>,
    /// how new it is, compared with its copies
    age: (Option<i64>, i64),
    /// its first time
    began: Option<i64>,
    size: i64,
    lines: i64,
    last_ms: Option<i64>,
    /// the first id its lines name; of a file whose name says no session, that of its own, which is the last one
    file_sid: Option<String>,
    /// the first id its lines name: another session's when it was resumed from that
    begins: String,
    base: String,
    tier: &'static str,
    engine: &'static str,
    proj: Option<String>,
    parent_sid: Option<String>,
    cat: String,
    agg: Agg,
    meta: crate::engine::SessMeta,
}

/// The month of a file OUT/YYYY-MM.parquet, or `undated`. (A time that a tool wrote in another unit gives a year of more digits.)
/// Any other .parquet there is no month of the index, such as a copy of one that was kept under another name.
pub(crate) fn month_of(name: &str) -> Option<&str> {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let is_month = |m: &str| m.rsplit_once('-').is_some_and(|(y, mm)| mm.len() == 2 && digits(mm) && y.len() >= 4 && digits(y.strip_prefix('-').unwrap_or(y)));
    name.strip_suffix(".parquet").filter(|m| *m == "undated" || is_month(m))
}

/// Are there sums of this month as its file is now? Without them a run reads it.
pub(crate) fn counted(out: &Path, month: &str) -> bool {
    agg::is_of(&out.join("meta/cache").join(format!("{month}.tsv")), &stamp_of(&out.join(format!("{month}.parquet"))))
}

/// What `build` wrote, for the run's summary.
pub struct Summary {
    pub files: i64,
    pub sessions: i64,
    pub rows: i64,
}

/// Build OUT/meta/files.parquet and OUT/meta/sessions.parquet from the month files, the state and _gone.tsv.
pub fn build(out: &Path, agent: &str, st: &HashMap<String, FileState>, threads: usize) -> Summary {
    let t0 = Instant::now();
    let dir = out.join("meta");
    let cache = dir.join("cache");
    crate::make_dir(out, "meta/cache").unwrap_or_else(|e| panic!("cannot make {}: {e}", cache.display()));
    let months = crate::manifest::months_in(out);
    // a month's cache is redone only when its month file changed since the cache was written
    let n = if threads == 0 { std::thread::available_parallelism().map(|x| x.get()).unwrap_or(8) } else { threads };
    let next = AtomicUsize::new(0);
    let aggs: Mutex<BTreeMap<String, MonthAgg>> = Mutex::default();
    let redone = AtomicUsize::new(0);
    std::thread::scope(|sc| {
        for _ in 0..n.min(months.len()).max(1) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(m) = months.get(i) else { break };
                let src = out.join(format!("{m}.parquet"));
                let cp = cache.join(format!("{m}.tsv"));
                let stamp = stamp_of(&src);
                let a = match load_cache(&cp, &stamp, agent) {
                    Some(a) => a,
                    None => {
                        let a = month_agg(&src);
                        save_cache(&cp, &stamp, agent, &a);
                        redone.fetch_add(1, Ordering::Relaxed);
                        a
                    }
                };
                aggs.lock().unwrap().insert(m.clone(), a);
            });
        }
    });
    let aggs = aggs.into_inner().unwrap();
    let t_months = t0.elapsed().as_secs_f64();
    // drop the caches of months that no longer exist
    for e in fs::read_dir(&cache).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.strip_suffix(".tsv").is_none_or(|m| !aggs.contains_key(m)) {
            let _ = fs::remove_file(e.path());
        }
    }

    // files: one row per file in the state, its rows summed over every month
    let mut per_file: HashMap<&str, Agg> = HashMap::new();
    for a in aggs.values() {
        for (p, x) in &a.files {
            let e = per_file.entry(p.as_str()).or_default();
            e.add(x);
            e.says(&x.sid, p);
        }
    }
    let gone = crate::state::load_gone(out);
    let left_at = |p: &str| gone.get(p).map(Vec::as_slice).unwrap_or_default();
    // the state it was left in, when it was deleted or rewritten, that is of the session it is of now
    let before = |p: &str, s: &FileState| left_at(p).iter().rposition(|g| g.is_one_with(s, p));
    // the lines that files with messages begin with
    let states = st.iter().chain(gone.iter().flat_map(|(p, of)| of.iter().map(move |s| (p, s))));
    let firsts: HashSet<i64> = states.filter(|(p, _)| per_file.contains_key(p.as_str())).map(|(_, s)| s.ctx.first).filter(|&h| h != 0).collect();
    // `s`: the state the file is in, or was left in; None when it was gone before _gone.tsv was kept: its rows say what they can
    let row = |p: &str, s: Option<&FileState>, on_disk: bool| {
        let old = s.filter(|_| on_disk).and_then(|s| before(p, s)).map(|i| &left_at(p)[i]);
        // the two as one: its lines of today say what the session is called, those that are gone only what no line says any more
        let all = match (old, s) {
            (Some(a), Some(b)) => Some(crate::state::then(a.clone(), b.clone())),
            _ => s.cloned(),
        };
        // a copy the ledger recognised was not read: its rows are of the file it copies, and so is what it says of its session
        // when an older version left nothing of that
        let copied = s.and_then(|s| s.copy_of.as_deref());
        let agg = per_file.get(p).or_else(|| per_file.get(copied?)).cloned().unwrap_or_default();
        let mut meta = all.as_ref().map(|s| s.ctx.meta.clone()).unwrap_or_default();
        if let Some(of) = copied.filter(|_| meta == Default::default()) {
            meta = st.get(of).or_else(|| left_at(of).last()).map(|s| s.ctx.meta.clone()).unwrap_or_default();
        }
        meta.drop_format_number();
        // what the file says of its session; one that was emptied says it no more, its rows do
        let said = |of: &dyn Fn(&FileState) -> String| [s, old].into_iter().flatten().map(of).chain([agg.sid.clone()]).find(|x| !x.is_empty()).unwrap_or_default();
        let begins = said(&|s| s.ctx.session.clone());
        // a file that was read on from a known version has rows only from there on
        let began = all.as_ref().and_then(|s| s.ctx.oldest_ms).or_else(|| crate::engine::parse_iso(agg.first_ts.as_deref()?));
        let (tier, engine, proj) = (tier_of(p), engine_of(p), proj_of(p));
        let sid = if let Of::Rows(_) = whose(p, tier) { said(&|s| s.session_of(p).to_string()) } else { begins.clone() };
        // in a place that no agent gives a transcript, only one that holds messages is one, or that begins as one does: its messages
        // are known from another file
        let key = key_of(whose(p, tier), &sid).filter(|_| tier != "other" || agg.n_rows > 0 || s.is_some_and(|s| firsts.contains(&s.ctx.first)));
        FileRow {
            path: p.to_string(), home: home_of(p), on_disk, key, age: s.map(FileState::age).unwrap_or_default(), began,
            size: s.map_or(0, |s| s.size as i64), lines: s.map_or(0, |s| s.ctx.lines), last_ms: all.and_then(|s| s.ctx.last_ms),
            file_sid: Some(sid).filter(|x| !x.is_empty()), begins,
            base: base_of(p).to_string(), tier, engine, cat: cat_of(engine, proj.as_deref()), proj, parent_sid: parent_of(p), agg, meta,
        }
    };
    let mut paths: Vec<&String> = st.keys().collect();
    paths.sort();
    let files: Vec<FileRow> = paths.iter().map(|p| row(p, st.get(*p), true)).collect();
    // the files that are gone, once for each session that one held; and those that nothing is known of but their rows
    let mut left: Vec<FileRow> = gone.iter().flat_map(|(p, of)| {
        let now = st.get(p).and_then(|s| before(p, s));
        of.iter().enumerate().filter(move |x| Some(x.0) != now).map(|(_, s)| row(p, Some(s), false)).collect::<Vec<_>>()
    }).chain(per_file.keys().filter(|p| !st.contains_key(**p) && !gone.contains_key(**p)).map(|p| row(p, None, false))).collect();
    left.sort_by(|a, b| a.path.cmp(&b.path));
    // the newest line of any content a file had: its rows are here
    let newest = |f: &FileRow| f.last_ms.max(per_file.get(f.path.as_str()).and_then(|a| crate::engine::parse_iso(a.last_ts.as_deref()?)));
    let mut fcols = vec![
        ("agent", utf8(files.iter().map(|_| Some(agent.to_string())))),
        ("path", utf8(files.iter().map(|f| Some(f.path.clone())))),
        ("home", utf8(files.iter().map(|f| Some(f.home.clone())))),
        ("size", i64s(files.iter().map(|f| Some(f.size)))),
        ("lines", i64s(files.iter().map(|f| Some(f.lines)))),
        ("last_ms", i64s(files.iter().map(newest))),
        ("file_sid", utf8(files.iter().map(|f| f.file_sid.clone()))),
        ("base", utf8(files.iter().map(|f| Some(f.base.clone())))),
        ("tier", utf8(files.iter().map(|f| Some(f.tier.to_string())))),
        ("engine", utf8(files.iter().map(|f| Some(f.engine.to_string())))),
        ("proj", utf8(files.iter().map(|f| f.proj.clone()))),
        ("parent_sid", utf8(files.iter().map(|f| f.parent_sid.clone()))),
        ("cat", utf8(files.iter().map(|f| Some(f.cat.clone())))),
        ("n_rows", i64s(files.iter().map(|f| Some(f.agg.n_rows)))),
        ("text_rows", i64s(files.iter().map(|f| Some(f.agg.text_rows)))),
        ("first_ts", utf8(files.iter().map(|f| f.agg.first_ts.clone()))),
        ("last_ts", utf8(files.iter().map(|f| f.agg.last_ts.clone()))),
    ];
    for (j, n) in TYPES.iter().enumerate() {
        fcols.push((n, i64s(files.iter().map(|f| Some(f.agg.by[j])))));
    }
    write_parquet(&dir.join("files.parquet"), fcols);

    // sessions: one row for each, every copy folded; counts from the month aggregates
    struct Sess<'a> {
        base: String,
        tier: &'static str,
        engine: &'static str,
        last_ms: Option<i64>,
        copies: i64,
        size: i64,
        proj: Option<&'a str>,
        file_sid: Option<&'a str>,
        parent_sid: Option<&'a str>,
        agg: Agg,
        months: BTreeSet<&'a str>,
        meta: crate::engine::SessMeta,
        /// the first time of the copy that says where it began
        began: Option<i64>,
        age: (Option<i64>, i64),
        usage: Usage,
    }
    impl<'a> Sess<'a> {
        fn of(base: &str, tier: &'static str, engine: &'static str) -> Sess<'a> {
            Sess {
                base: base.into(), tier: if tier == "other" { "main" } else { tier }, engine, last_ms: None, copies: 0, size: 0, proj: None,
                file_sid: None, parent_sid: None, agg: Agg::default(), months: BTreeSet::new(), meta: Default::default(), began: None,
                age: Default::default(), usage: Usage::default(),
            }
        }
        /// One more file of it. The copy that was written to last says what the session is called now, and the one that began
        /// first where that was.
        fn add(&mut self, f: &'a FileRow) {
            self.last_ms = self.last_ms.max(f.last_ms);
            if f.on_disk {
                self.copies += 1;
                self.size = self.size.max(f.size);
            }
            self.proj = self.proj.or(f.proj.as_deref());
            self.file_sid = self.file_sid.or(f.file_sid.as_deref());
            self.parent_sid = self.parent_sid.or(f.parent_sid.as_deref());
            let mine = std::mem::take(&mut self.meta);
            // one without a time, or that does not say where, is behind the others
            let at = f.began.filter(|_| !f.meta.cwd.is_empty());
            let earlier = at.is_some_and(|at| self.began.is_none_or(|b| at < b));
            let first = if earlier { &f.meta } else { &mine };
            self.meta = crate::engine::SessMeta { title: String::new(), branch: String::new(), version: String::new(), ..first.clone() };
            self.began = if earlier { at } else { self.began };
            let (older, newer) = if f.age > self.age { (mine, f.meta.clone()) } else { (f.meta.clone(), mine) };
            self.meta.take(older);
            self.meta.take(newer);
            self.age = self.age.max(f.age);
        }
    }
    // a file where the agent puts it tells of its session before one that someone copied or renamed, and one on disk before one
    // that is gone
    let mut of_sessions: Vec<&FileRow> = files.iter().chain(&left).filter(|f| f.key.is_some()).collect();
    let rank = |f: &FileRow| ["main", "subagent", "workflow-agent", "other"].iter().position(|t| *t == f.tier);
    of_sessions.sort_by_key(|f| (rank(f), !f.on_disk)); // stable: by path
    let mut ss: HashMap<&Key, Sess> = HashMap::new();
    // the rows without an id in a file whose others have one are of the same session
    let mut named: HashMap<&str, &Key> = HashMap::new();
    for f in of_sessions {
        let k = f.key.as_ref().expect("a file of a session");
        ss.entry(k).or_insert_with(|| Sess::of(&f.base, f.tier, f.engine)).add(f);
        if let Of::Rows(name) = whose(&f.path, f.tier) {
            named.entry(name).or_insert(k);
        }
    }
    let of = |k: &'_ Key| -> Option<&Key> { if let Key::File(name) = k { named.get(name.as_str()).copied() } else { None } };
    // every id a row carries is a session here. The rows of a Claude subagent carry the id of the one it works for, and that one's
    // own file may never have been seen: Claude Code deletes it after a time, but not the folder beside it (#156)
    let mut said: BTreeMap<&str, (Named, BTreeSet<&str>)> = BTreeMap::new();
    for (m, a) in &aggs {
        for (id, n) in &a.sids {
            let e = said.entry(id).or_default();
            e.0.add(id, &n.path, n.first_ts.as_deref(), n.last_ts.as_deref());
            e.1.insert(m);
        }
    }
    let ids: Vec<(Key, &(Named, BTreeSet<&str>))> = said.iter().map(|(id, n)| (Key::Id(id.to_string()), n)).collect();
    let mut by_path: HashMap<&str, &FileRow> = HashMap::new();
    // the files that begin with rows of a session and are not its own: those at work for it, or resumed from it. Those on disk first
    let mut at_work: HashMap<&str, Vec<&FileRow>> = HashMap::new();
    for f in files.iter().chain(&left) {
        by_path.entry(&f.path).or_insert(f);
        if !f.begins.is_empty() && !matches!(&f.key, Some(Key::Id(own)) if *own == f.begins) {
            at_work.entry(&f.begins).or_default().push(f);
        }
    }
    let others = |k: &Key, n: &Named| match k {
        Key::Id(id) if at_work.contains_key(id.as_str()) => at_work[id.as_str()].clone(),
        _ => by_path.get(n.path.as_str()).copied().into_iter().collect(),
    };
    let mut lone: HashSet<&Key> = HashSet::new(); // no file of its own
    for (k, (n, _)) in &ids {
        let (Key::Id(id), false, Some(f)) = (k, ss.contains_key(k), others(k, n).first().copied()) else { continue };
        lone.insert(k);
        // of rows in a file that holds another session now, and nothing was kept of the first
        let task = matches!(whose(&f.path, f.tier), Of::Rows(_)) && f.tier != "main" && f.tier != "other";
        let mut s = Sess::of(&format!("{id}.jsonl"), if task { f.tier } else { "main" }, f.engine);
        (s.proj, s.file_sid, s.parent_sid) = (f.proj.as_deref(), Some(id.as_str()), f.parent_sid.as_deref().filter(|_| task));
        ss.insert(k, s);
    }
    let mut usages = Usages::default();
    for (m, a) in &aggs {
        for (k, x) in &a.sessions {
            if let Some(e) = ss.get_mut(of(k).unwrap_or(k)) {
                e.agg.add(x);
                e.months.insert(m.as_str());
            }
        }
        usages.add(a, |k| of(k).unwrap_or(k));
    }
    for (k, e) in ss.iter_mut() {
        e.usage = usages.sum.remove(*k).unwrap_or_default();
        e.last_ms = e.last_ms.max(e.agg.last_ts.as_deref().and_then(crate::engine::parse_iso));
    }
    // when a session without a message of its own was, the rows of others say; and what no file of its own says, theirs do: where it
    // began, and with which version it ran last if they were at work for it (one that was resumed from it went on for itself). What
    // it was called, none does
    for (k, (n, months)) in &ids {
        let Some(s) = ss.get_mut(k).filter(|s| s.agg.n_rows == 0 || lone.contains(k)) else { continue };
        if s.agg.n_rows == 0 {
            (s.agg.first_ts, s.agg.last_ts, s.months) = (n.first_ts.clone(), n.last_ts.clone(), months.clone());
            s.last_ms = s.last_ms.max(n.last_ts.as_deref().and_then(crate::engine::parse_iso));
        }
        let mut by = others(k, n);
        by.retain(|f| !matches!(whose(&f.path, f.tier), Of::Rows(_)) || matches!(k, Key::Id(id) if *id == f.begins));
        by.sort_by_key(|f| (f.agg.first_ts.is_none(), &f.agg.first_ts));
        let said = |by: &[&FileRow]| {
            let mut all = Sess::of("", "", "");
            by.iter().for_each(|f| all.add(f));
            all.meta
        };
        let cwd = said(&by).cwd;
        by.retain(|f| !matches!(f.tier, "main" | "other") || matches!(whose(&f.path, f.tier), Of::Nobody));
        let m = crate::engine::SessMeta { cwd, title: String::new(), ..said(&by) }.beyond(&s.meta, false);
        s.meta.take(crate::engine::SessMeta { cwd: m.cwd, branch: m.branch, version: m.version, ..Default::default() });
    }
    // a file that is gone and gave no row, of a session that no row names, is nothing to look for
    ss.retain(|k, s| s.copies > 0 || s.agg.n_rows > 0 || matches!(k, Key::Id(id) if said.contains_key(id.as_str())));
    let mut rows: Vec<(&Key, Sess)> = ss.into_iter().collect();
    rows.sort_by(|(k, a), (l, b)| {
        let (x, y) = (&a.agg.first_ts, &b.agg.first_ts);
        (x.is_none(), x, &a.base, k).cmp(&(y.is_none(), y, &b.base, l))
    });
    let ranked: Vec<(Vec<String>, Vec<i64>)> = rows.iter().map(|r| r.1.usage.ranked()).collect();
    let cats: Vec<String> = rows.iter().map(|(_, s)| cat_of(s.engine, s.proj)).collect();
    let mut scols = vec![
        ("base", utf8(rows.iter().map(|r| Some(r.1.base.clone())))),
        ("tier", utf8(rows.iter().map(|r| Some(r.1.tier.to_string())))),
        ("sid", utf8(rows.iter().map(|r| if let Key::Id(id) = r.0 { Some(id.clone()) } else { None }))),
        ("parent_sid", utf8(rows.iter().map(|(_, s)| s.parent_sid.or(if s.tier != "main" { s.file_sid } else { None }).map(str::to_string)))),
        ("engine", utf8(rows.iter().map(|r| Some(r.1.engine.to_string())))),
        ("proj", utf8(rows.iter().map(|r| r.1.proj.map(str::to_string)))),
        ("cat", utf8(cats.iter().map(|c| Some(c.clone())))),
        ("probe", Arc::new(cats.iter().map(|c| Some(c == "probe (automated)")).collect::<BooleanArray>())),
        ("first_ts", utf8(rows.iter().map(|r| r.1.agg.first_ts.clone()))),
        ("last_ts", utf8(rows.iter().map(|r| r.1.agg.last_ts.clone()))),
        ("last_ms", i64s(rows.iter().map(|r| r.1.last_ms))),
        ("copies", i64s(rows.iter().map(|r| Some(r.1.copies)))),
        ("machines", i64s(rows.iter().map(|_| Some(1)))),
        ("agents", lists(rows.iter().map(|_| vec![agent.to_string()]))),
        ("size", i64s(rows.iter().map(|r| Some(r.1.size)))),
        ("n_rows", i64s(rows.iter().map(|r| Some(r.1.agg.n_rows)))),
        ("text_rows", i64s(rows.iter().map(|r| Some(r.1.agg.text_rows)))),
        ("text_msgs", i64s(rows.iter().map(|r| Some(r.1.agg.text_msgs)))),
        ("months", lists(rows.iter().map(|r| r.1.months.iter().map(|m| m.to_string()).collect()))),
        ("cwd", utf8(rows.iter().map(|r| Some(r.1.meta.cwd.clone()).filter(|x| !x.is_empty())))),
        ("title", utf8(rows.iter().map(|r| Some(r.1.meta.title.clone()).filter(|x| !x.is_empty())))),
        ("branch", utf8(rows.iter().map(|r| Some(r.1.meta.branch.clone()).filter(|x| !x.is_empty())))),
        ("version", utf8(rows.iter().map(|r| Some(r.1.meta.version.clone()).filter(|x| !x.is_empty())))),
        ("via", utf8(rows.iter().map(|r| Some(r.1.meta.via.clone()).filter(|x| !x.is_empty())))),
        ("chat", utf8(rows.iter().map(|r| Some(r.1.meta.chat.clone()).filter(|x| !x.is_empty())))),
        ("from_user", utf8(rows.iter().map(|r| Some(r.1.meta.from_user.clone()).filter(|x| !x.is_empty())))),
        // the models that answered (most answers first) and their answer counts; tokens summed over the session's API
        // responses, each once (NULL-free: 0 when the transcript records none)
        ("models", lists(ranked.iter().map(|r| r.0.clone()))),
        ("model_msgs", int_lists(ranked.iter().map(|r| r.1.clone()))),
        ("in_tokens", i64s(rows.iter().map(|r| Some(r.1.usage.inp)))),
        ("out_tokens", i64s(rows.iter().map(|r| Some(r.1.usage.out)))),
        ("cache_read_tokens", i64s(rows.iter().map(|r| Some(r.1.usage.cache_read)))),
        ("cache_write_tokens", i64s(rows.iter().map(|r| Some(r.1.usage.cache_write)))),
    ];
    for (j, n) in TYPES.iter().enumerate() {
        scols.push((n, i64s(rows.iter().map(|r| Some(r.1.agg.by[j])))));
    }
    write_parquet(&dir.join("sessions.parquet"), scols);
    let probe = cats.iter().filter(|c| *c == "probe (automated)").count();
    eprintln!("meta: {} months ({} re-aggregated) in {:.1}s · {} files · {} sessions ({} probe, {} with no file on disk) · {:.1}s -> {}/meta/",
              months.len(), redone.load(Ordering::Relaxed), t_months, files.len(), rows.len(), probe, rows.iter().filter(|r| r.1.copies == 0).count(),
              t0.elapsed().as_secs_f64(), out.display());
    Summary { files: files.len() as i64, sessions: rows.len() as i64, rows: rows.iter().map(|r| r.1.agg.n_rows).sum() }
}

/// OUT/meta/jsonl.parquet: every .jsonl the scan saw, one row each. place = home (an agent home; parsed into the
/// months unless the sniff called it not-transcript) | vault (in a ψ vault) | other (anywhere else under the roots).
pub fn jsonl(out: &Path, r: &crate::scan::ScanResult, st: &HashMap<String, FileState>) {
    let t0 = Instant::now();
    let dir = out.join("meta");
    crate::make_dir(out, "meta").unwrap_or_else(|e| panic!("cannot make {}: {e}", dir.display()));
    let mut all: Vec<(&crate::scan::FileEntry, &str)> = r.files.iter().map(|f| (f, "home"))
        .chain(r.loose.iter().map(|f| (f, f.kind.as_str()))).collect();
    all.sort_by(|a, b| a.0.path.cmp(&b.0.path));
    let home = |f: &crate::scan::FileEntry, place: &str| (place == "home").then(|| f.home.clone());
    write_parquet(&dir.join("jsonl.parquet"), vec![
        ("path", utf8(all.iter().map(|(f, _)| Some(f.path.clone())))),
        ("place", utf8(all.iter().map(|(_, p)| Some(p.to_string())))),
        ("home", utf8(all.iter().map(|(f, p)| home(f, p)))),
        ("home_kind", utf8(all.iter().map(|(f, p)| (*p == "home").then(|| f.kind.clone())))),
        ("origin", utf8(all.iter().map(|(f, p)| (*p == "home").then(|| crate::scan::origin(&f.home).to_string())))),
        ("vault", utf8(all.iter().map(|(f, _)| crate::scan::vault_of(&f.path).map(str::to_string)))),
        ("agent", utf8(all.iter().map(|(f, _)| Some(f.agent.clone()).filter(|a| !a.is_empty() && a != "-")))),
        ("verdict", utf8(all.iter().map(|(f, _)| Some(f.verdict.clone())))),
        ("tier", utf8(all.iter().map(|(f, _)| Some(tier_of(&f.path).to_string())))),
        ("size", i64s(all.iter().map(|(f, _)| Some(f.size as i64)))),
        ("mtime_ms", i64s(all.iter().map(|(f, _)| Some(f.mtime)))),
        ("parsed", Arc::new(all.iter().map(|(f, _)| Some(st.contains_key(&f.path))).collect::<BooleanArray>())),
    ]);
    let n = |p: &str| all.iter().filter(|x| x.1 == p).count();
    let vaults: BTreeSet<&str> = r.loose.iter().filter(|f| f.kind == "vault").map(|f| f.home.as_str()).collect();
    eprintln!("meta: jsonl {} (home {} · ψ vault {} in {} vaults · other {}) in {:.1}s -> {}/meta/jsonl.parquet",
              all.len(), n("home"), n("vault"), vaults.len(), n("other"), t0.elapsed().as_secs_f64(), out.display());
}

/// OUT/YYYY-MM.parquet for a month written as YYYY-MM, if that file exists.
pub fn month_file(out: &Path, m: &str) -> Option<std::path::PathBuf> {
    let ok = m.len() == 7 && m.as_bytes()[4] == b'-' && m.bytes().enumerate().all(|(i, b)| i == 4 || b.is_ascii_digit());
    let p = out.join(format!("{m}.parquet"));
    (ok && p.is_file()).then_some(p)
}

/// Every month file in OUT, oldest first: {month, bytes, modified_ms} (for the Export view's list of months), and the months that
/// lack rows (for Health): {month, rows, at, older} and what to say of each. The page can be of an index that is not the default one,
/// and is read in another folder than the server's.
pub fn months(out: &Path) -> serde_json::Value {
    let mut v: Vec<(String, u64, i64)> = std::fs::read_dir(out).into_iter().flatten().flatten().filter_map(|e| {
        let n = e.file_name().to_string_lossy().to_string();
        let m = n.strip_suffix(".parquet")?.to_string();
        month_file(out, &m)?;
        let md = e.metadata().ok()?;
        let t = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
        Some((m, md.len(), t))
    }).collect();
    v.sort();
    let at = std::path::absolute(out).unwrap_or(out.into());
    let lost: Vec<serde_json::Value> = crate::manifest::lost(out).into_iter().map(|l| {
        let of = std::slice::from_ref(&l);
        let says: Vec<String> = [l.to_string()].into_iter().chain(crate::manifest::advice(of).map(str::to_string)).chain(crate::manifest::give_up(&at, of)).collect();
        serde_json::json!({"month": l.month, "rows": l.rows, "at": l.at, "older": l.older, "says": says.join(". ")})
    }).collect();
    serde_json::json!({"out": out.display().to_string(), "lost": lost, "months": v.iter().map(|(m, b, t)| serde_json::json!({"month": m, "bytes": b, "modified_ms": t})).collect::<Vec<_>>()})
}
