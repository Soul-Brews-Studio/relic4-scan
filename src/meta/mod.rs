//! `relic-scan meta` (and the last step of `run`): the month files + _state.tsv -> OUT/meta/files.parquet and
//! OUT/meta/sessions.parquet. A Rust port of agent-relic-v4 `relic4 meta --from-scan` (src/relic4/meta.py): the same
//! columns, the same path rules (sql.py MACROS), with no truth import and no DuckDB.
//!
//!   per month (cached):  every row's sources -> per file:    n_rows, text_rows, rows by type, first_ts, last_ts
//!                                            -> per session: distinct rows, text rows, text messages, first/last ts
//!                        OUT/meta/cache/YYYY-MM.tsv, redone only when YYYY-MM.parquet changed (size or mtime)
//!   whole (every run):   _state.tsv files + the month caches -> files.parquet (one row per file on disk)
//!                        and the files that are gone         -> sessions.parquet (one row per file NAME, copies folded)
//!
//! A file that is gone has rows in the months still, so its session has its row still (#146): `copies` and `size` count the
//! files on disk and are 0 when there is none; what the file said about the session is in _gone.tsv. A session that only the
//! rows of other files name (those of its subagents) has a row as well (#156), and so has one whose file has a name or place
//! that no agent gives it: every id a row carries is a session.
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
    let tmp = p.with_extension("parquet.part");
    let props = WriterProperties::builder().set_compression(Compression::ZSTD(ZstdLevel::try_new(3).unwrap())).build();
    let mut w = ArrowWriter::try_new(fs::File::create(&tmp).unwrap(), schema, Some(props)).unwrap();
    w.write(&batch).unwrap();
    w.into_inner().unwrap().sync_all().unwrap();
    fs::rename(tmp, p).unwrap();
}

struct FileRow {
    path: String,
    home: String,
    /// 1 on disk, 0 gone
    copies: i64,
    size: i64,
    lines: i64,
    last_ms: Option<i64>,
    file_sid: Option<String>,
    base: String,
    tier: &'static str,
    engine: &'static str,
    proj: Option<String>,
    parent_sid: Option<String>,
    cat: String,
    agg: Agg,
    meta: crate::engine::SessMeta,
}

/// Every OUT/*.parquet is a month, as `relic4 truth import --from-scan` reads them: YYYY-MM, and `undated`.
pub(crate) fn month_of(name: &str) -> Option<&str> {
    name.strip_suffix(".parquet").filter(|m| !m.is_empty() && !m.starts_with('.'))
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
    fs::create_dir_all(&cache).unwrap();
    let mut months: Vec<String> = fs::read_dir(out).unwrap().flatten()
        .filter_map(|e| month_of(&e.file_name().to_string_lossy()).map(str::to_string)).collect();
    months.sort();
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
    // the state a file was left in when it was deleted or rewritten, and then the one it is in, as one: its lines of today
    // say what the session is called, those that are gone only what no line says any more. A name that is not a session's (an
    // omp task's) can come to hold another one, which has nothing from the first
    let left_in = |p: &str| {
        let of = |s: &FileState| Some(crate::engine::session_in_name(p)).filter(|id| !id.is_empty()).unwrap_or(&s.ctx.session).to_string();
        match (gone.get(p), st.get(p)) {
            (Some(a), Some(b)) if of(a) == of(b) => Some(crate::state::then(a.clone(), b.clone())),
            (a, b) => b.or(a).cloned(),
        }
    };
    let said = |p: &str| {
        let mut m = left_in(p).map(|s| s.ctx.meta).unwrap_or_default();
        m.drop_format_number();
        m
    };
    // `s`: the state the file was left in, None when it was gone before _gone.tsv was kept: its rows say what they can
    let row = |p: &str, s: Option<&FileState>, on_disk: bool| {
        // a copy the ledger recognised was not read: its rows, and what it says about its session, are of the file it copies
        let copied = s.and_then(|s| s.copy_of.as_deref());
        let agg = per_file.get(p).or_else(|| per_file.get(copied?)).cloned().unwrap_or_default();
        let engine = engine_of(p);
        let proj = proj_of(p);
        let sid = s.map(|s| &s.ctx.session).filter(|x| !x.is_empty()).unwrap_or(&agg.sid).clone();
        FileRow {
            path: p.to_string(), home: home_of(p), copies: on_disk as i64, size: s.filter(|_| on_disk).map_or(0, |s| s.size as i64),
            lines: s.map_or(0, |s| s.ctx.lines),
            // the newest line of any content it had: its rows are here
            last_ms: left_in(p).and_then(|s| s.ctx.last_ms).max(per_file.get(p).and_then(|a| crate::engine::parse_iso(a.last_ts.as_deref()?))),
            file_sid: Some(sid).filter(|x| !x.is_empty()),
            base: base_of(p).to_string(), tier: tier_of(p), engine, cat: cat_of(engine, proj.as_deref()), proj, parent_sid: parent_of(p),
            meta: Some(said(p)).filter(|m| *m != Default::default()).or_else(|| Some(said(copied?))).unwrap_or_default(),
            agg,
        }
    };
    let mut paths: Vec<&String> = st.keys().collect();
    paths.sort();
    let files: Vec<FileRow> = paths.iter().map(|p| row(p, st.get(*p), true)).collect();
    // the files that are gone but have rows
    let mut paths: Vec<&str> = per_file.keys().copied().filter(|p| !st.contains_key(*p)).collect();
    paths.sort();
    let left: Vec<FileRow> = paths.iter().map(|p| row(p, gone.get(*p), false)).collect();
    let mut fcols = vec![
        ("agent", utf8(files.iter().map(|_| Some(agent.to_string())))),
        ("path", utf8(files.iter().map(|f| Some(f.path.clone())))),
        ("home", utf8(files.iter().map(|f| Some(f.home.clone())))),
        ("size", i64s(files.iter().map(|f| Some(f.size)))),
        ("lines", i64s(files.iter().map(|f| Some(f.lines)))),
        ("last_ms", i64s(files.iter().map(|f| f.last_ms))),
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

    // sessions: one row per file NAME (name_of) and tier, every copy folded; counts from the month aggregates
    struct Sess<'a> {
        base: &'a str,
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
        meta_ms: Option<i64>,
        usage: Usage,
    }
    impl<'a> Sess<'a> {
        fn of(f: &'a FileRow) -> Sess<'a> {
            Sess {
                base: &f.base, engine: f.engine, last_ms: None, copies: 0, size: 0, proj: None, file_sid: None, parent_sid: None,
                agg: Agg::default(), months: BTreeSet::new(), meta: Default::default(), meta_ms: None, usage: Usage::default(),
            }
        }
        /// One more copy of its file.
        fn add(&mut self, f: &'a FileRow) {
            self.last_ms = self.last_ms.max(f.last_ms);
            self.copies += f.copies;
            self.size = self.size.max(f.size);
            self.proj = self.proj.or(f.proj.as_deref());
            self.file_sid = self.file_sid.or(f.file_sid.as_deref());
            self.parent_sid = self.parent_sid.or(f.parent_sid.as_deref());
            self.hear(&f.meta, f.last_ms);
        }
        /// The copy that was written to last says what the session is called now; the first cwd of any copy is kept.
        fn hear(&mut self, m: &crate::engine::SessMeta, ms: Option<i64>) {
            let mine = std::mem::take(&mut self.meta);
            self.meta = crate::engine::SessMeta { title: String::new(), branch: String::new(), version: String::new(), ..mine.clone() };
            let (older, newer) = if ms > self.meta_ms { (mine, m.clone()) } else { (m.clone(), mine) };
            self.meta.take(older);
            self.meta.take(newer);
            self.meta_ms = self.meta_ms.max(ms);
        }
    }
    let mut ss: HashMap<(&str, &str), Sess> = HashMap::new();
    for f in files.iter().chain(&left) {
        ss.entry((name_of(&f.path, f.tier), f.tier)).or_insert_with(|| Sess::of(f)).add(f);
    }
    // a file that is gone and stands in no row, because another copy has the same messages, may have said more than that one
    let mut unread: Vec<&String> = gone.keys().filter(|p| !st.contains_key(*p) && !per_file.contains_key(p.as_str())).collect();
    unread.sort();
    for p in unread {
        let tier = tier_of(p);
        if let Some(e) = ss.get_mut(&(name_of(p, tier), tier)) {
            e.hear(&said(p), gone[p].ctx.last_ms);
        }
    }
    let mut usages = Usages::default();
    for (m, a) in &aggs {
        for ((base, tier), x) in &a.sessions {
            if let Some(e) = ss.get_mut(&(base.as_str(), tier.as_str())) {
                e.agg.add(x);
                e.months.insert(m.as_str());
            }
        }
        usages.add(a);
    }
    for (k, e) in ss.iter_mut() {
        e.usage = usages.sum.remove(&(k.0.to_string(), k.1.to_string())).unwrap_or_default();
    }
    // every id a row carries is a session here
    let mut others: Vec<(&str, Sess)> = ss.extract_if(|k, _| k.1 == "other").map(|(k, s)| (k.0, s)).collect();
    let known: HashSet<String> = ss.iter().filter_map(|((_, tier), s)| sid_of(s.base, tier, s.file_sid)).collect();
    // a file with a name or in a place that no agent gives it (a chat of Grok Bot, a copy someone named) is a session's when no
    // other file is, and the copy with the most rows tells of it
    others.sort_by(|a, b| b.1.agg.n_rows.cmp(&a.1.agg.n_rows).then(a.0.cmp(b.0)));
    let mut odd: BTreeMap<String, Sess> = BTreeMap::new();
    for (_, s) in others.into_iter().filter(|(_, s)| s.agg.n_rows > 0) {
        let Some(id) = sid_of(s.base, "other", s.file_sid).filter(|id| !known.contains(id)) else { continue };
        if let Some(e) = odd.get_mut(&id) {
            e.copies += s.copies;
            e.size = e.size.max(s.size);
            e.last_ms = e.last_ms.max(s.last_ms);
            e.hear(&s.meta, s.meta_ms);
        } else {
            odd.insert(id, s);
        }
    }
    // the rows of a Claude subagent carry the id of the session it works for, and that one's own file may never have been seen:
    // Claude Code deletes it after a time, but not the folder beside it (#156)
    let mut lone: BTreeMap<&str, (Named, BTreeSet<&str>)> = BTreeMap::new();
    for (m, a) in &aggs {
        for (id, n) in a.sids.iter().filter(|x| !known.contains(x.0) && !odd.contains_key(x.0)) {
            let e = lone.entry(id).or_default();
            e.0.add(id, &n.path, n.first_ts.as_deref(), n.last_ts.as_deref());
            e.1.insert(m);
        }
    }
    let bases: Vec<String> = lone.keys().map(|id| format!("{id}.jsonl")).collect();
    let by_path: HashMap<&str, &FileRow> = if lone.is_empty() { HashMap::new() } else { left.iter().chain(&files).map(|f| (f.path.as_str(), f)).collect() };
    let named = lone.iter().zip(&bases).filter_map(|((id, (n, months)), base)| {
        // where it ran and with which version, a file of its rows says; what it was called, none does
        let f = by_path.get(n.path.as_str())?;
        // the rows of an omp subagent carry its own id: its file holds another one's transcript now
        let task = f.tier == "subagent" && f.engine != "claude";
        let meta = crate::engine::SessMeta { cwd: f.meta.cwd.clone(), branch: f.meta.branch.clone(), version: f.meta.version.clone(), ..Default::default() };
        Some((base.as_str(), if task { "subagent" } else { "main" }, Sess {
            base, engine: f.engine, last_ms: n.last_ts.as_deref().and_then(crate::engine::parse_iso), copies: 0, size: 0, proj: f.proj.as_deref(),
            file_sid: Some(id), parent_sid: f.parent_sid.as_deref().filter(|_| task), agg: Agg { first_ts: n.first_ts.clone(), last_ts: n.last_ts.clone(), ..Default::default() },
            months: months.clone(), meta, meta_ms: None, usage: Usage::default(),
        }))
    });
    let mut all: Vec<(&str, &str, Sess)> = named.chain(odd.into_values().map(|s| (s.base, "main", s))).chain(ss.into_iter().map(|(k, s)| (k.0, k.1, s))).collect();
    all.sort_by(|a, b| {
        let (x, y) = (&a.2.agg.first_ts, &b.2.agg.first_ts);
        (x.is_none(), x, a.0).cmp(&(y.is_none(), y, b.0)).then(a.1.cmp(b.1))
    });
    let rows: Vec<(&str, &str, &Sess)> = all.iter().map(|(_, tier, s)| (s.base, *tier, s)).collect();
    let ranked: Vec<(Vec<String>, Vec<i64>)> = rows.iter().map(|r| r.2.usage.ranked()).collect();
    let cats: Vec<String> = rows.iter().map(|(_, _, s)| cat_of(s.engine, s.proj)).collect();
    let mut scols = vec![
        ("base", utf8(rows.iter().map(|r| Some(r.0.to_string())))),
        ("tier", utf8(rows.iter().map(|r| Some(r.1.to_string())))),
        ("sid", utf8(rows.iter().map(|(base, tier, s)| sid_of(base, tier, s.file_sid)))),
        ("parent_sid", utf8(rows.iter().map(|(_, tier, s)| {
            s.parent_sid.or(if *tier != "main" { s.file_sid } else { None }).map(str::to_string)
        }))),
        ("engine", utf8(rows.iter().map(|r| Some(r.2.engine.to_string())))),
        ("proj", utf8(rows.iter().map(|r| r.2.proj.map(str::to_string)))),
        ("cat", utf8(cats.iter().map(|c| Some(c.clone())))),
        ("probe", Arc::new(cats.iter().map(|c| Some(c == "probe (automated)")).collect::<BooleanArray>())),
        ("first_ts", utf8(rows.iter().map(|r| r.2.agg.first_ts.clone()))),
        ("last_ts", utf8(rows.iter().map(|r| r.2.agg.last_ts.clone()))),
        ("last_ms", i64s(rows.iter().map(|r| r.2.last_ms))),
        ("copies", i64s(rows.iter().map(|r| Some(r.2.copies)))),
        ("machines", i64s(rows.iter().map(|_| Some(1)))),
        ("agents", lists(rows.iter().map(|_| vec![agent.to_string()]))),
        ("size", i64s(rows.iter().map(|r| Some(r.2.size)))),
        ("n_rows", i64s(rows.iter().map(|r| Some(r.2.agg.n_rows)))),
        ("text_rows", i64s(rows.iter().map(|r| Some(r.2.agg.text_rows)))),
        ("text_msgs", i64s(rows.iter().map(|r| Some(r.2.agg.text_msgs)))),
        ("months", lists(rows.iter().map(|r| r.2.months.iter().map(|m| m.to_string()).collect()))),
        ("cwd", utf8(rows.iter().map(|r| Some(r.2.meta.cwd.clone()).filter(|x| !x.is_empty())))),
        ("title", utf8(rows.iter().map(|r| Some(r.2.meta.title.clone()).filter(|x| !x.is_empty())))),
        ("branch", utf8(rows.iter().map(|r| Some(r.2.meta.branch.clone()).filter(|x| !x.is_empty())))),
        ("version", utf8(rows.iter().map(|r| Some(r.2.meta.version.clone()).filter(|x| !x.is_empty())))),
        ("via", utf8(rows.iter().map(|r| Some(r.2.meta.via.clone()).filter(|x| !x.is_empty())))),
        ("chat", utf8(rows.iter().map(|r| Some(r.2.meta.chat.clone()).filter(|x| !x.is_empty())))),
        ("from_user", utf8(rows.iter().map(|r| Some(r.2.meta.from_user.clone()).filter(|x| !x.is_empty())))),
        // the models that answered (most answers first) and their answer counts; tokens summed over the session's API
        // responses, each once (NULL-free: 0 when the transcript records none)
        ("models", lists(ranked.iter().map(|r| r.0.clone()))),
        ("model_msgs", int_lists(ranked.iter().map(|r| r.1.clone()))),
        ("in_tokens", i64s(rows.iter().map(|r| Some(r.2.usage.inp)))),
        ("out_tokens", i64s(rows.iter().map(|r| Some(r.2.usage.out)))),
        ("cache_read_tokens", i64s(rows.iter().map(|r| Some(r.2.usage.cache_read)))),
        ("cache_write_tokens", i64s(rows.iter().map(|r| Some(r.2.usage.cache_write)))),
    ];
    for (j, n) in TYPES.iter().enumerate() {
        scols.push((n, i64s(rows.iter().map(|r| Some(r.2.agg.by[j])))));
    }
    write_parquet(&dir.join("sessions.parquet"), scols);
    let probe = cats.iter().filter(|c| *c == "probe (automated)").count();
    eprintln!("meta: {} months ({} re-aggregated) in {:.1}s · {} files · {} sessions ({} probe, {} with no file on disk) · {:.1}s -> {}/meta/",
              months.len(), redone.load(Ordering::Relaxed), t_months, files.len(), rows.len(), probe, rows.iter().filter(|r| r.2.copies == 0).count(),
              t0.elapsed().as_secs_f64(), out.display());
    Summary { files: files.len() as i64, sessions: rows.len() as i64, rows: rows.iter().map(|r| r.2.agg.n_rows).sum() }
}

/// OUT/meta/jsonl.parquet: every .jsonl the scan saw, one row each. place = home (an agent home; parsed into the
/// months unless the sniff called it not-transcript) | vault (in a ψ vault) | other (anywhere else under the roots).
pub fn jsonl(out: &Path, r: &crate::scan::ScanResult, st: &HashMap<String, FileState>) {
    let t0 = Instant::now();
    let dir = out.join("meta");
    fs::create_dir_all(&dir).unwrap();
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

/// Every month file in OUT, oldest first: {month, bytes, modified_ms} (for the Export view's list of months), and the rows of each
/// month as the last run left them (for Health: a month that lost rows and has them again).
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
    let rows: serde_json::Map<_, _> = crate::manifest::list(out).unwrap_or_default().into_iter().map(|e| (e.month, e.rows.into())).collect();
    serde_json::json!({"out": out.display().to_string(), "rows": rows, "months": v.iter().map(|(m, b, t)| serde_json::json!({"month": m, "bytes": b, "modified_ms": t})).collect::<Vec<_>>()})
}
