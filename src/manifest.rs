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
//!                            `relic-scan seals --verify` reads each month again and checks it against its seal. It writes
//!                            nothing and must not `build` first: that gives a changed month a new seal (#149).
//!   file_hash                of a sealed month: blake2b-16 of the file as the last run left it. The keys do not cover what the
//!                            rows say: a text that was replaced, or that a bad disk spoiled, shows only here.
//!
//! A month is read again only when its file changed (size or mtime); the other entries are copied over. Only a run, a carry and a
//! parse change one, so before one of them writes anything it looks at the months as the last one left them (`check`): one that is
//! gone, has fewer rows now or is another file is said and goes into the scan log, and one that cannot be read stops it. Then the list
//! is made of the files that are there (`take`), and once more when the new months are in their places (`placed`). Each time it is
//! written in one step, and before the state says that the rows were read: whenever a run is killed, the list has all the rows that
//! no run will read again, and the next one sees by it what is missing.
//!
//! Beside the entries, `lost`: the months that lack rows they had, how many, and since when. No run brings such rows back, and the
//! rows that come later say nothing about them. Only a file that somebody puts back does.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use arrow::array::{Array, Int64Array, RecordBatch, StringArray};
use parquet::arrow::ProjectionMask;
use serde::{Deserialize, Serialize};

use crate::parse::merge::{open_month, unreadable};

mod check;
pub use check::{check, lost, packed, placed, say, settled, take, verify, Changed, Lacks, Now};
pub(crate) use check::{announce, as_sealed, before_merge, begin_carry, end_carry, way_on};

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

/// Rows that a month had and has no more, and when that was found (unix seconds).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Lost {
    rows: u64,
    at: i64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    version: u32,
    out: String,
    months: Vec<Entry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    lost: BTreeMap<String, Lost>,
}

pub fn path(out: &Path) -> PathBuf {
    out.join("meta").join("months.json")
}

fn load(out: &Path) -> Result<File, String> {
    let p = path(out);
    match fs::read(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
        Err(e) => Err(format!("{} cannot be read: {e}", p.display())),
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{} cannot be read: {e}", p.display())),
    }
}

/// The months with their seals, as the last run left them; none before the first run. Err: the file is there and cannot be read.
pub fn list(out: &Path) -> Result<Vec<Entry>, String> {
    load(out).map(|f| f.months)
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
pub(crate) fn stamp(path: &Path) -> std::io::Result<(u64, i64)> {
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

fn file(out: &Path, month: &str) -> PathBuf {
    out.join(format!("{month}.parquet"))
}

/// The month files in OUT, by month.
pub fn months_in(out: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(out).into_iter().flatten().flatten().filter(|e| e.path().is_file())
        .filter_map(|e| crate::meta::month_of(&e.file_name().to_string_lossy()).map(str::to_string)).collect();
    names.sort();
    names
}

/// An entry for every month file in OUT, and a seal for each that is closed. `now`: the current Bangkok month; `old`: the entries before.
fn entries(out: &Path, now: &str, old: &[Entry]) -> Vec<Entry> {
    crate::ledger::each_path(&months_in(out), 0, |_, m| {
        let f = file(out, m);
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
    })
}

/// Bring OUT/meta/months.json up to the files that are there, with the rows that are missing by what was `found`. Err: it cannot be
/// written. `now`: the current Bangkok month.
fn renew(out: &Path, now: &str, found: &[Changed]) -> Result<Vec<Entry>, String> {
    let p = path(out);
    let mut all = load(out).unwrap_or_else(|e| {
        let bad = p.with_extension("json.bad");
        eprintln!("seals: {e}. Every seal is made anew, and a month that was gone is not known; the old list is now {}", bad.display());
        let _ = fs::rename(&p, bad);
        File::default()
    });
    all.months = entries(out, now, &all.months);
    for c in found {
        let l = all.lost.entry(c.month.clone()).or_insert_with(|| Lost { rows: 0, at: chrono::Utc::now().timestamp() });
        l.rows = (l.rows + c.had).saturating_sub(c.now); // a file that was put back has some of them again
    }
    all.lost.retain(|_, l| l.rows > 0);
    (all.version, all.out) = (1, out.display().to_string());
    let body = serde_json::to_vec_pretty(&all).unwrap();
    if fs::read(&p).is_ok_and(|had| had == body) {
        return Ok(all.months);
    }
    let _ = crate::make_dir(out, "meta");
    let tmp = crate::parse::Scratch(p.with_extension("json.part"));
    let wrote = fs::File::create(&tmp.0).and_then(|mut f| f.write_all(&body).and_then(|_| f.sync_all())).and_then(|_| fs::rename(&tmp.0, &p));
    wrote.map(|_| all.months).map_err(|e| format!("cannot write {}: {e}", p.display()))
}

/// The list as a run leaves it that found nothing, in this month.
#[cfg(test)]
pub(crate) fn build_at(out: &Path, now: &str) -> Vec<Entry> {
    let all = renew(out, now, &[]).unwrap();
    settled(out);
    all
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

pub fn rows(n: u64) -> String {
    format!("{} row{}", crate::num(n), if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests;
