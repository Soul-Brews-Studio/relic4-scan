//! OUT/meta/months.json: one entry per month file, so a hub (relic5) can tell a month it holds from one that changed.
//!
//!   rows, first_ts, max_ts   what the month file holds now
//!   keys                     blake2b-16 over every row's (s, h, idx) in file order: equal manifests, equal rows
//!   late_rows                rows this run added that sit at or before the month's previous newest time. A transcript
//!                            only grows at its end, so this is normally 0; more means an import, a mirror of another
//!                            machine, or a file whose past changed (the ledger's "past changed")
//!   late_total               late_rows summed over every run since the manifest began
//!   sealed                   the month is before the current Bangkok month: no new line can be written into it
//!   sealed_at, sealed_rows,  the seal: when a closed month was first seen, with its rows and key hash then. The month file
//!   sealed_keys, resealed    is made read-only. If it changes later (a late row), it is sealed again and `resealed` counts it.
//!                            `relic-scan seals --verify` reads each sealed month again and checks it against its seal. It
//!                            writes nothing and must not `build` first: that gives a changed month a new seal (#149).
//!   file_hash                of a sealed month: blake2b-16 of the file as the last run left it. The keys do not cover what the
//!                            rows say: a text that was replaced, or that a bad disk spoiled, shows only here.
//!
//! A month is read again only when its file changed (size or mtime); the other entries are copied over. Only a run changes one,
//! so before a run writes anything it looks at the months as the last one left them (`check`): one that is gone, or has fewer
//! rows now, is said and goes into the scan log, and one that cannot be read stops the run.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use arrow::array::{Array, Int64Array, RecordBatch, StringArray};
use parquet::arrow::ProjectionMask;
use serde::{Deserialize, Serialize};

use crate::parse::merge::{open_month, unreadable};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub month: String,
    pub rows: u64,
    pub first_ts: String,
    pub max_ts: String,
    pub keys: String,
    pub bytes: u64,
    pub mtime_ms: i64,
    pub late_rows: u64,
    pub late_total: u64,
    pub sealed: bool,
    pub sealed_at: String,
    pub sealed_rows: u64,
    pub sealed_keys: String,
    pub resealed: u64,
    pub file_hash: String,
    pub updated_at: String,
}

impl Entry {
    fn file(&self, out: &Path) -> PathBuf {
        out.join(format!("{}.parquet", self.month))
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    version: u32,
    out: String,
    months: Vec<Entry>,
}

/// The months with their seals, as the last run left them; none before the first run. Err: the file is there and cannot be read.
pub fn list(out: &Path) -> Result<Vec<Entry>, String> {
    let p = out.join("meta").join("months.json");
    match fs::read(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(format!("{} cannot be read: {e}", p.display())),
        Ok(b) => serde_json::from_slice::<File>(&b).map(|f| f.months).map_err(|e| format!("{} cannot be read: {e}", p.display())),
    }
}

fn why(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Read a month file through, every column: its rows.
fn read_whole(path: &Path) -> Result<u64, String> {
    let mut rows = 0;
    for b in open_month(path)?.with_batch_size(256).build().map_err(why)? {
        rows += b.map_err(why)?.num_rows() as u64;
    }
    Ok(rows)
}

fn hash_of(path: &Path) -> Result<String, String> {
    let (mut f, mut st, mut buf) = (fs::File::open(path).map_err(why)?, blake2b_simd::Params::new().hash_length(16).to_state(), vec![0u8; 1 << 20]);
    loop {
        match f.read(&mut buf).map_err(why)? {
            0 => return Ok(hex(st.finalize().as_bytes())),
            n => st.update(&buf[..n]),
        };
    }
}

/// Size and time of a file, as its entry has them.
fn stamp(path: &Path) -> std::io::Result<(u64, i64)> {
    let md = fs::metadata(path)?;
    let ms = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0);
    Ok((md.len(), ms))
}

fn col<'a, T: 'static>(b: &'a RecordBatch, name: &str) -> Result<&'a T, String> {
    let c = b.column_by_name(name).ok_or(format!("no column {name}"))?;
    c.as_any().downcast_ref::<T>().ok_or_else(|| format!("the column {name} is of the type {}", c.data_type()))
}

/// The month file's entry, read from the file; `prev` is what the manifest held before.
fn read_month(path: &Path, month: &str, prev: Option<&Entry>) -> Result<Entry, String> {
    let b = open_month(path)?;
    let cols = ["s", "h", "idx", "ts"].iter().map(|n| b.schema().index_of(n)).collect::<Result<Vec<_>, _>>().map_err(why)?;
    let mask = ProjectionMask::roots(b.parquet_schema(), cols);
    let rd = b.with_projection(mask).with_batch_size(65_536).build().map_err(why)?;
    let mut st = blake2b_simd::Params::new().hash_length(16).to_state();
    let (mut rows, mut upto_prev) = (0u64, 0u64);
    let (mut first, mut max) = (String::new(), String::new());
    let before = prev.map(|p| p.max_ts.as_str()).filter(|t| !t.is_empty());
    for batch in rd {
        let batch = batch.map_err(why)?;
        let (s, ts) = (col::<StringArray>(&batch, "s")?, col::<StringArray>(&batch, "ts")?);
        let (h, idx) = (col::<Int64Array>(&batch, "h")?, col::<Int64Array>(&batch, "idx")?);
        for i in 0..batch.num_rows() {
            rows += 1;
            st.update(s.value(i).as_bytes()).update(&h.value(i).to_le_bytes()).update(&idx.value(i).to_le_bytes());
            if ts.is_null(i) || ts.value(i).is_empty() {
                continue; // a row with no time (the month "undated")
            }
            let t = ts.value(i);
            if first.is_empty() || t < first.as_str() {
                first = t.to_string();
            }
            if t > max.as_str() {
                max = t.to_string();
            }
            if before.is_some_and(|p| t <= p) {
                upto_prev += 1;
            }
        }
    }
    let prev_rows = prev.map(|p| p.rows).unwrap_or(0);
    // rows now at or before the old newest time, minus the rows the old manifest held: what arrived out of order
    let late = if prev.is_some() && before.is_some() { upto_prev.saturating_sub(prev_rows) } else { 0 };
    let (bytes, mtime_ms) = stamp(path).map_err(why)?;
    Ok(Entry {
        month: month.to_string(), rows, first_ts: first, max_ts: max, keys: hex(&st.finalize().as_bytes()[..16]),
        bytes, mtime_ms, late_rows: late, late_total: prev.map(|p| p.late_total).unwrap_or(0) + late,
        sealed: false, sealed_at: String::new(), sealed_rows: 0, sealed_keys: String::new(), resealed: 0, file_hash: String::new(),
        updated_at: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The current Bangkok month, "YYYY-MM".
pub(crate) fn bangkok_month() -> String {
    (chrono::Utc::now() + chrono::Duration::hours(7)).format("%Y-%m").to_string()
}

/// The month files in OUT, by month.
fn months_in(out: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(out).into_iter().flatten().flatten()
        .filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".parquet").map(str::to_string))
        .filter(|m| crate::meta::month_file(out, m).is_some() || m == "undated").collect();
    names.sort();
    names
}

/// Write OUT/meta/months.json for every month file in OUT. `now` is the current Bangkok month (a parameter for tests).
pub fn build_at(out: &Path, now: &str) -> Vec<Entry> {
    let path = out.join("meta").join("months.json");
    let old = list(out).unwrap_or_else(|e| {
        let bad = path.with_extension("json.bad");
        eprintln!("seals: {e}. Every seal is made anew, and a month that was gone is not known; the old list is now {}", bad.display());
        let _ = fs::rename(&path, bad);
        vec![]
    });
    let entries = crate::ledger::each_path(&months_in(out), 0, |_, m| {
        let f = out.join(format!("{m}.parquet"));
        let prev = old.iter().find(|e| e.month == m);
        let same = prev.filter(|p| stamp(&f).is_ok_and(|s| s == (p.bytes, p.mtime_ms)));
        let mut e = match same {
            Some(p) => Entry { late_rows: 0, ..p.clone() },
            None => read_month(&f, m, prev).unwrap_or_else(|e| unreadable(&f, &e)),
        };
        e.sealed = m < now && m != "undated";
        seal(&mut e, prev, &f);
        if !e.sealed {
            e.file_hash.clear();
        } else if same.is_none() || e.file_hash.is_empty() {
            // the first one is made of a file that can be read whole, or damage would pass for what was sealed
            let first = prev.is_none_or(|p| p.file_hash.is_empty());
            e.file_hash = if first { read_whole(&f) } else { Ok(0) }.and_then(|_| hash_of(&f)).unwrap_or_else(|why| {
                eprintln!("seals: {} is damaged: {why}. Put it back from a copy if you have one (`relic-scan seals --verify`)", f.display());
                String::new()
            });
        }
        e
    });
    let _ = fs::create_dir_all(out.join("meta"));
    let tmp = crate::parse::Scratch(path.with_extension("json.part"));
    let body = serde_json::to_vec_pretty(&File { version: 1, out: out.display().to_string(), months: entries.clone() }).unwrap();
    let wrote = fs::File::create(&tmp.0).and_then(|mut f| f.write_all(&body).and_then(|_| f.sync_all())).and_then(|_| fs::rename(&tmp.0, &path));
    if let Err(e) = wrote {
        eprintln!("seals: cannot write {}: {e} (the next run tries again)", path.display());
    }
    entries
}

/// A closed month gets its seal the first time it is seen closed; a seal that no longer matches the file is renewed and
/// counted; an open month has none. The file of a sealed month is made read-only.
fn seal(e: &mut Entry, prev: Option<&Entry>, file: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if !e.sealed {
        (e.sealed_at, e.sealed_rows, e.sealed_keys, e.resealed) = (String::new(), 0, String::new(), 0);
        return;
    }
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    match prev.filter(|p| !p.sealed_at.is_empty()) {
        Some(p) if p.sealed_keys == e.keys => {
            (e.sealed_at, e.sealed_rows, e.sealed_keys, e.resealed) = (p.sealed_at.clone(), p.sealed_rows, p.sealed_keys.clone(), p.resealed);
        }
        Some(p) => (e.sealed_at, e.sealed_rows, e.sealed_keys, e.resealed) = (now, e.rows, e.keys.clone(), p.resealed + 1),
        None => (e.sealed_at, e.sealed_rows, e.sealed_keys, e.resealed) = (now, e.rows, e.keys.clone(), 0),
    }
    if let Ok(md) = fs::metadata(file) {
        let mut perm = md.permissions();
        if perm.mode() & 0o222 != 0 {
            perm.set_mode(perm.mode() & !0o222);
            let _ = fs::set_permissions(file, perm);
        }
    }
}

/// A month as it is now, against its entry.
#[derive(Clone, Debug, PartialEq)]
pub enum Now {
    /// it has no seal yet, and can be read
    Open,
    Matches,
    /// the rows match; the seal is of a version that kept no hash of the file, so it does not cover their text
    Rows,
    /// it holds other rows than it was sealed with: this many
    Changed(u64),
    /// the same rows with other text or columns
    Text,
    /// the file cannot be read as a month
    Damaged(String),
    Gone,
}

impl Now {
    pub fn is_bad(&self) -> bool {
        !matches!(self, Now::Open | Now::Matches | Now::Rows)
    }
}

/// Is the month's file, if it has a seal, still the one that the last run left? A seal without a hash (the last run was of an
/// older version, or found the file damaged) says no more than that the file could be read.
pub(crate) fn as_sealed(out: &Path, month: &str) -> bool {
    let sealed = list(out).ok().and_then(|l| l.into_iter().find(|e| e.month == month && !e.sealed_at.is_empty()));
    sealed.is_none_or(|e| if e.file_hash.is_empty() { read_whole(&e.file(out)).is_ok() } else { hash_of(&e.file(out)).is_ok_and(|h| h == e.file_hash) })
}

/// Read every month again and compare it with its entry as the last run recorded it. Writes nothing. A run that is at work
/// writes a month before its entry.
pub fn verify(out: &Path) -> Result<Vec<(Entry, Now)>, String> {
    let all = list(out)?;
    let names: Vec<String> = all.iter().map(|e| e.month.clone()).collect();
    let now = crate::ledger::each_path(&names, 0, |i, _| {
        let (e, f) = (&all[i], all[i].file(out));
        let look = || -> Result<Now, String> {
            if e.sealed_at.is_empty() {
                return read_whole(&f).map(|_| Now::Open);
            }
            if !e.file_hash.is_empty() && hash_of(&f)? == e.file_hash {
                return Ok(Now::Matches);
            }
            let n = read_month(&f, &e.month, None)?;
            read_whole(&f)?;
            Ok(if n.keys != e.sealed_keys { Now::Changed(n.rows) } else if e.file_hash.is_empty() { Now::Rows } else { Now::Text })
        };
        if f.is_file() { look().unwrap_or_else(Now::Damaged) } else { Now::Gone }
    });
    Ok(all.into_iter().zip(now).collect())
}

pub fn rows(n: u64) -> String {
    format!("{} row{}", crate::num(n), if n == 1 { "" } else { "s" })
}

/// A month that lost rows since the last run: how many it had, and has.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lost {
    pub month: String,
    pub had: u64,
    pub now: u64,
}

impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (month, had) = (&self.month, rows(self.had));
        match self.now {
            0 => write!(f, "the file of the month {month} is gone, {had} with it"),
            n => write!(f, "the file of the month {month} has {}, after the last run it had {had}: it was cut or replaced", rows(n)),
        }
    }
}

/// The months as the last run left them, before anything is written: those that lost rows, because their file is gone or was
/// replaced by a smaller one. The merge makes a new file for a row that comes in, and `build` a new seal for whatever is there, so
/// this is asked first. Err: a month file cannot be read, and a run would stop in the middle.
pub fn check(out: &Path) -> Result<Vec<Lost>, String> {
    let had = list(out).unwrap_or_default(); // a list that cannot be read: `build` says so
    let mut names: Vec<String> = had.iter().map(|e| e.month.clone()).chain(months_in(out)).collect();
    names.sort();
    names.dedup();
    let now = crate::ledger::each_path(&names, 0, |_, m| -> Result<Option<Lost>, String> {
        let f = out.join(format!("{m}.parquet"));
        let bad = |e: String| format!("{} cannot be read as a month: {e}. Nothing was written. Put the file back from a copy. Without one, move it \
                                       away, make a new index and `relic-scan carry` this one into it: that brings back the rows whose \
                                       transcripts are still on disk (AGENTS.md)", f.display());
        let Some(e) = had.iter().find(|e| e.month == m) else { return open_month(&f).map(|_| None).map_err(bad) };
        let lost = |now: u64| (now < e.rows).then(|| Lost { month: m.into(), had: e.rows, now });
        if !f.is_file() {
            return Ok(lost(0));
        }
        let as_left = stamp(&f).is_ok_and(|s| s == (e.bytes, e.mtime_ms)) || !e.file_hash.is_empty() && hash_of(&f).is_ok_and(|h| h == e.file_hash);
        if as_left { Ok(None) } else { read_whole(&f).map(lost).map_err(bad) }
    });
    now.into_iter().filter_map(|x| x.transpose()).collect()
}

pub fn build(out: &Path) -> Vec<Entry> {
    build_at(out, &bangkok_month())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::tests::{lines, month_rows, tmp};

    #[test]
    fn manifest_follows_the_months_and_flags_late_rows() {
        let d = tmp("manifest");
        let (src, out) = (d.join("s.jsonl"), d.join("out"));
        let sp = src.to_str().unwrap().to_string();
        let job = |ctx| crate::parse::Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx };
        fs::write(&src, lines(2, 10)).unwrap();
        let c1 = crate::parse::run(vec![job(Default::default())], &out, "t@x", 2, false, false, None)[&sp].clone();
        // first: an open month has no seal, so the build after it seals anew, at the time it runs
        assert!(!build_at(&out, "2026-07").iter().find(|e| e.month == "2026-07").unwrap().sealed, "the current month is open");
        let a = build_at(&out, "2026-08");
        let m = a.iter().find(|e| e.month == "2026-07").unwrap();
        assert_eq!(m.rows as usize, month_rows(&out.join("2026-07.parquet")).len());
        assert!(m.sealed && m.late_rows == 0 && !m.max_ts.is_empty() && m.first_ts <= m.max_ts);
        // same file again: the entry is copied, not read
        let again = build_at(&out, "2026-08");
        assert_eq!(again, a);
        // the file grows at its end: new rows, none late
        fs::write(&src, lines(2, 10) + &lines(3, 10)).unwrap();
        crate::parse::run(vec![job(c1.clone())], &out, "t@x", 2, false, false, None);
        let b = build_at(&out, "2026-08");
        let n = b.iter().find(|e| e.month == "2026-07").unwrap();
        assert!(n.rows > m.rows && n.max_ts > m.max_ts && n.keys != m.keys && n.late_rows == 0, "{n:?}");
        // another file holding an older day arrives: its rows sit before the newest time, so they are late
        let old = d.join("o.jsonl");
        fs::write(&old, lines(1, 6)).unwrap();
        let op = old.to_str().unwrap().to_string();
        let j2 = crate::parse::Job { path: op.clone(), size: fs::metadata(&old).unwrap().len(), verdict: String::new(), ctx: Default::default() };
        crate::parse::run(vec![j2], &out, "t@x", 2, false, false, None);
        let c = build_at(&out, "2026-08");
        let l = c.iter().find(|e| e.month == "2026-07").unwrap();
        assert!(l.rows > n.rows && l.late_rows > 0 && l.late_total == l.late_rows, "{l:?}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_closed_month_is_sealed_once_and_a_late_row_reseals_it() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp("seal");
        let (src, out) = (d.join("s.jsonl"), d.join("out"));
        let sp = src.to_str().unwrap().to_string();
        let job = |ctx| crate::parse::Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx };
        fs::write(&src, lines(2, 10)).unwrap();
        let c1 = crate::parse::run(vec![job(Default::default())], &out, "t@x", 2, false, false, None)[&sp].clone();
        // while 2026-07 is the current month it has no seal
        let open = build_at(&out, "2026-07");
        assert!(open.iter().all(|e| e.sealed_at.is_empty()), "{open:?}");
        // the month closes: it is sealed with its rows and keys, and its file is read-only
        let a = build_at(&out, "2026-08");
        let m = a.iter().find(|e| e.month == "2026-07").unwrap();
        assert!(!m.sealed_at.is_empty() && m.sealed_rows == m.rows && m.sealed_keys == m.keys && m.resealed == 0, "{m:?}");
        assert_eq!(fs::metadata(out.join("2026-07.parquet")).unwrap().permissions().mode() & 0o222, 0, "read-only");
        // seen again: the same seal, not a new one
        let b = build_at(&out, "2026-08");
        assert_eq!(b.iter().find(|e| e.month == "2026-07").unwrap().sealed_at, m.sealed_at);
        let states = || verify(&out).unwrap().into_iter().filter(|v| v.1 != Now::Open).map(|v| v.1).collect::<Vec<_>>();
        assert_eq!(states(), [Now::Matches]);
        // a late row (the file grows into a closed month): the seal no longer matches, and is renewed once
        fs::write(&src, lines(2, 10) + &lines(3, 10)).unwrap();
        crate::parse::run(vec![job(c1)], &out, "t@x", 2, false, false, None);
        assert!(matches!(states()[..], [Now::Changed(n)] if n > m.rows), "the old seal must see the change: {:?}", states());
        let c = build_at(&out, "2026-08");
        let n = c.iter().find(|e| e.month == "2026-07").unwrap();
        assert!(n.resealed == 1 && n.sealed_rows == n.rows && n.sealed_rows > m.sealed_rows, "{n:?}");
        assert_eq!(states(), [Now::Matches]);
        // the file is cut off, then gone: until the next `build` its seal says so
        let f = out.join("2026-07.parquet");
        let all = fs::read(&f).unwrap();
        let put = |b: &[u8]| {
            let _ = fs::remove_file(&f);
            fs::write(&f, b).unwrap();
        };
        put(&all[..all.len() / 2]);
        assert!(matches!(states()[..], [Now::Damaged(_)]), "{:?}", states());
        assert!(check(&out).unwrap_err().contains("2026-07.parquet cannot be read as a month"));
        fs::remove_file(&f).unwrap();
        assert_eq!(states(), [Now::Gone]);
        assert_eq!(check(&out).unwrap(), [Lost { month: "2026-07".into(), had: n.rows, now: 0 }]);
        // put back as it was, at another time: nothing to say
        put(&all);
        assert_eq!((states(), check(&out)), (vec![Now::Matches], Ok(vec![])));
        fs::remove_file(&f).unwrap();
        build_at(&out, "2026-08");
        assert!(check(&out).unwrap().is_empty() && states().is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    /// The month file written again, each batch as `f` makes it.
    fn rewrite(p: &Path, f: impl Fn(RecordBatch) -> RecordBatch) {
        let all: Vec<RecordBatch> = open_month(p).unwrap().build().unwrap().map(|b| f(b.unwrap())).collect();
        let _ = fs::remove_file(p);
        let mut w = parquet::arrow::ArrowWriter::try_new(fs::File::create(p).unwrap(), all[0].schema(), None).unwrap();
        all.iter().for_each(|b| w.write(b).unwrap());
        w.close().unwrap();
    }

    /// The seal covers what the rows say, and a month that another tool wrote with other types is told as such (#149).
    #[test]
    fn a_seal_sees_other_text_and_other_types() {
        use arrow::array::{ArrayRef, Int32Array, LargeStringArray};
        use arrow::datatypes::{DataType, Field, Schema};
        let d = tmp("seal-text");
        let (src, out) = (d.join("s.jsonl"), d.join("out"));
        fs::write(&src, lines(2, 10)).unwrap();
        crate::parse::run(vec![crate::parse::Job { path: src.display().to_string(), size: 1, verdict: String::new(), ctx: Default::default() }], &out, "t@x", 2, false, false, None);
        let f = out.join("2026-07.parquet");
        let had = build_at(&out, "2026-08").remove(0);
        let state = || verify(&out).unwrap().remove(0).1;
        let replace = |name: &str, make: &dyn Fn(&StringArray) -> ArrayRef| rewrite(&f, |b| {
            let at = b.schema().index_of(name).unwrap();
            let mut cols = b.columns().to_vec();
            cols[at] = make(col::<StringArray>(&b, name).unwrap());
            let fields: Vec<_> = b.schema().fields().iter().zip(&cols).map(|(f, c)| f.as_ref().clone().with_data_type(c.data_type().clone())).collect();
            RecordBatch::try_new(std::sync::Arc::new(Schema::new(fields)), cols).unwrap()
        });
        assert_eq!(state(), Now::Matches);
        replace("text", &|t| std::sync::Arc::new(t.iter().map(|x| x.map(|x| format!("not {x}"))).collect::<StringArray>()));
        assert_eq!((state(), check(&out)), (Now::Text, Ok(vec![])));
        // the next run takes it as it is; a seal of a version before has no hash
        assert_eq!(build_at(&out, "2026-08")[0].sealed_at, had.sealed_at, "the same rows, the same seal");
        assert_eq!(state(), Now::Matches);
        let p = out.join("meta/months.json");
        let old: serde_json::Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
        let mut bare = old.clone();
        bare["months"][0].as_object_mut().unwrap().remove("file_hash");
        fs::write(&p, bare.to_string()).unwrap();
        assert_eq!(state(), Now::Rows);
        assert_eq!(build_at(&out, "2026-08")[0].file_hash, old["months"][0]["file_hash"].as_str().unwrap(), "made once for a month that is not read again");
        // strings of another type, as other tools write them: the same in the file, and the next run goes on with them
        for name in ["s", "sid", "text"] {
            replace(name, &|s| std::sync::Arc::new(LargeStringArray::from_iter(s.iter())));
        }
        assert_eq!((state(), check(&out)), (Now::Text, Ok(vec![])));
        let late = d.join("late.jsonl");
        fs::write(&late, lines(4, 1)).unwrap();
        crate::parse::run(vec![crate::parse::Job { path: late.display().to_string(), size: 1, verdict: String::new(), ctx: Default::default() }], &out, "t@x", 2, false, false, None);
        assert_eq!(build_at(&out, "2026-08")[0].rows, had.rows + 5, "its line without a time is in both files");
        // a damaged text: no hash is made of it, so it does not pass for what was sealed
        let good = fs::read(&f).unwrap();
        let text = open_month(&f).unwrap().metadata().row_group(0).columns().iter().find(|c| c.column_path().string() == "text").unwrap().byte_range();
        let mut bad = good.clone();
        bad[(text.0 + text.1 / 2) as usize..(text.0 + text.1) as usize].fill(0xff);
        let put = |b: &[u8]| {
            let _ = fs::remove_file(&f);
            fs::write(&f, b).unwrap();
        };
        put(&bad);
        assert!(!as_sealed(&out, "2026-07") && check(&out).unwrap_err().contains("2026-07.parquet cannot be read as a month"));
        fs::remove_file(&p).unwrap();
        assert_eq!(build_at(&out, "2026-08")[0].file_hash, "");
        assert!(matches!(state(), Now::Damaged(_)));
        put(&good);
        build_at(&out, "2026-08");
        assert!(state() == Now::Matches && as_sealed(&out, "2026-07") && as_sealed(&out, "2026-09"));
        // numbers of another type are another file
        rewrite(&f, |b| {
            let at = b.schema().index_of("h").unwrap();
            let (mut cols, mut fields) = (b.columns().to_vec(), b.schema().fields().to_vec());
            cols[at] = std::sync::Arc::new(Int32Array::from(vec![7; b.num_rows()]));
            fields[at] = std::sync::Arc::new(Field::new("h", DataType::Int32, false));
            RecordBatch::try_new(std::sync::Arc::new(Schema::new(fields)), cols).unwrap()
        });
        assert!(matches!(state(), Now::Damaged(e) if e == "the column h is of the type Int32") && check(&out).is_err());
        put(&good);
        rewrite(&f, |b| b.project(&(0..b.num_columns()).filter(|&i| b.schema().field(i).name() != "body").collect::<Vec<_>>()).unwrap());
        assert!(matches!(state(), Now::Damaged(e) if e == "it has no column body") && check(&out).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    /// A month that lost rows by another hand than a run's is told before a run seals what is left; an open month too. A list of
    /// seals that cannot be read is said and kept (#149).
    #[test]
    fn a_month_that_lost_rows_is_told_once() {
        let d = tmp("seal-lost");
        let (src, out) = (d.join("s.jsonl"), d.join("out"));
        fs::write(&src, lines(2, 10)).unwrap();
        crate::parse::run(vec![crate::parse::Job { path: src.display().to_string(), size: 1, verdict: String::new(), ctx: Default::default() }], &out, "t@x", 2, false, false, None);
        let f = out.join("2026-07.parquet");
        for now in ["2026-08", "2026-07"] {
            let rows = build_at(&out, now)[0].rows;
            rewrite(&f, |b| b.slice(0, 3));
            let lost = Lost { month: "2026-07".into(), had: rows, now: 3 };
            assert_eq!(check(&out).unwrap(), std::slice::from_ref(&lost));
            assert!(lost.to_string().contains("has 3 rows"), "{lost}");
            assert_eq!(build_at(&out, now)[0].rows, 3);
            assert_eq!(check(&out).unwrap(), []);
            rewrite(&f, |b| arrow::compute::concat_batches(&b.schema(), [&b, &b]).unwrap());
            assert_eq!(check(&out).unwrap(), [], "more rows: a run that did not come to its end");
        }
        fs::remove_file(&f).unwrap();
        fs::create_dir_all(&f).unwrap();
        assert_eq!(verify(&out).unwrap()[0].1, Now::Gone, "no file, though the month is open");
        fs::remove_dir(&f).unwrap();
        let p = out.join("meta/months.json");
        let all = fs::read(&p).unwrap();
        fs::write(&p, &all[..all.len() / 2]).unwrap();
        assert!(list(&out).unwrap_err().contains("months.json cannot be read") && verify(&out).is_err());
        build_at(&out, "2026-08");
        assert_eq!(fs::read(p.with_extension("json.bad")).unwrap(), all[..all.len() / 2]);
        assert_eq!(list(&out).unwrap(), []);
        let _ = fs::remove_dir_all(&d);
    }
}
