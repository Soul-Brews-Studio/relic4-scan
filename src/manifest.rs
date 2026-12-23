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
//!                            nothing and must not `take` first: that gives a changed month a new seal (#149).
//!   file_hash                of a sealed month: blake2b-16 of the file as the last run left it. The keys do not cover what the
//!                            rows say: a text that was replaced, or that a bad disk spoiled, shows only here.
//!
//! A month is read again only when its file changed (size or mtime); the other entries are copied over. Only a run, a carry and a
//! parse change one, so before one of them writes anything it looks at the months as the last one left them (`check`): one that is
//! gone, has fewer rows now or is another file is said, a run has it in its line of the scan log, and one that cannot be read stops
//! it. Then the list is made of the files that are there (`take`), and once more when the new months are in their places (`placed`).
//! Each time it is written in one step, and before the state says that the rows were read: whenever a run is killed, the list has all
//! the rows that no run will read again, and the next one sees by it what is missing.
//!
//! Beside the entries, `lost`: the months that lack rows they had, how many, and when a run found that (loss.rs). No run brings such
//! rows back, and the rows that come later say nothing about them. Only the file that went away does, put back. The entry of such a
//! month has the same as `lacks`: it goes to a store with a copy of the file, and tells there which rows that copy lacks.
//! `relic-scan seals --accept 2026-07` takes such a month as it is.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use arrow::array::{Array, Int64Array, RecordBatch, StringArray};
use parquet::arrow::ProjectionMask;
use serde::{Deserialize, Serialize};

use crate::parse::merge::{open_month, unreadable};

mod check;
mod loss;
pub use check::{check, packed, placed, say, say_unread, settled, take, verify, Changed, Now};
pub use loss::{accept, advice, give_up, lost, still_lack, Lacks, Lost};
pub(crate) use loss::{after_carry, as_list, keep, lack, All, Older, Seen};
use loss::{copy_of, kept};
pub(crate) use check::{announce, as_sealed, before_merge, begin_carry, end_carry, meanwhile, way_on};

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lacks: Option<Lost>,
}

/// Is OUT still the folder that this program has locked? Err: no, and nothing may be written there.
pub type Still<'a> = &'a dyn Fn() -> Result<(), String>;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct File {
    version: u32,
    out: String,
    months: Vec<Entry>,
    /// always written, so that a list without it is one of an older version
    lost: Option<All>,
    /// by month
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    carried: BTreeMap<String, Brought>,
}

/// What older indexes have brought into a month.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Brought {
    /// so many rows that no transcript on disk gave
    rows: u64,
    /// the files that the month had there, by their keys, and those that nobody misses any more: when another index has lost one of
    /// them, its rows are not missing here
    files: BTreeSet<String>,
}

impl File {
    fn lacks(&mut self, lost: All) {
        self.months.iter_mut().for_each(|e| e.lacks = lost.get(&e.month).map(|l| Lost { rows: l.rows, at: l.at, older: l.older, ..Default::default() }));
        self.lost = Some(lost);
    }
}

pub fn path(out: &Path) -> PathBuf {
    out.join("meta").join("months.json")
}

fn load(out: &Path) -> Result<File, String> {
    let p = path(out);
    let bad = |e: &dyn std::fmt::Display| format!("{} cannot be read: {e}", p.display());
    let mut f: File = match fs::read(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(File { lost: Some(kept(out)), ..Default::default() }),
        Err(e) => return Err(bad(&e)),
        Ok(b) => serde_json::from_slice(&b).map_err(|e| bad(&e))?,
    };
    if f.lost.is_none() {
        f.lost = Some(loss::unsaid(out, &f.months));
    }
    Ok(f)
}

/// Has this index read nothing, or does nothing say what it has read? Then a run reads every transcript there is, and the rows of those
/// that are on disk come back.
pub fn anew(out: &Path) -> bool {
    !out.join("_state.tsv").exists() && crate::ledger::is_empty(out)
}

/// The list that a run goes on from. One without its months, its state and its ledger is of an index that is gone, and this one
/// begins anew: `rm OUT/*` leaves the folder `meta`.
fn known(out: &Path) -> Result<File, String> {
    if anew(out) && months_in(out).is_empty() { Ok(File::default()) } else { load(out) }
}

/// In one step. `still`: asked last, as reading the months took a while; when another folder is at the path after that, the file that
/// is to be renamed is not in it.
fn write(out: &Path, all: &File, still: Still) -> Result<(), String> {
    let (p, copy) = (path(out), copy_of(out));
    let (body, lost) = (serde_json::to_vec_pretty(all).unwrap(), serde_json::to_vec(&all.lost).unwrap());
    let same = fs::read(&copy).is_ok_and(|had| had == lost);
    if !fs::read(&p).is_ok_and(|had| had == body) {
        let failed = |e: std::io::Error| still().err().unwrap_or_else(|| format!("cannot write {}: {e}", p.display()));
        let _ = crate::make_dir(out, "meta");
        let tmp = crate::parse::Scratch(p.with_extension("json.part"));
        fs::File::create(&tmp.0).and_then(|mut f| f.write_all(&body).and_then(|_| f.sync_all())).map_err(failed)?;
        still()?;
        if !same {
            let _ = fs::remove_file(&copy); // it says what the list says or is not there, whenever this is killed
        }
        fs::rename(&tmp.0, &p).map_err(failed)?;
    }
    if !same && all.lost.as_ref().is_some_and(|l| !l.is_empty()) {
        let _ = crate::vault::write_atomic(&copy, &lost);
    }
    Ok(())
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
pub(crate) type Stamp = (u64, i64);

pub(crate) fn stamp(path: &Path) -> std::io::Result<Stamp> {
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
        updated_at: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(), lacks: None,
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
/// Err: somebody changed a file while it was read, and its rows, its time and its hash would not be of one file.
fn entries(out: &Path, now: &str, old: &[Entry]) -> Result<Vec<Entry>, String> {
    let all = crate::ledger::each_path(&months_in(out), 0, |_, m| {
        let f = file(out, m);
        let is = stamp(&f).ok();
        let prev = old.iter().find(|e| e.month == m);
        let same = prev.filter(|p| is == Some((p.bytes, p.mtime_ms)));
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
        if is == Some((e.bytes, e.mtime_ms)) && is == stamp(&f).ok() { Ok(e) } else { Err(check::meanwhile(&f)) }
    });
    all.into_iter().collect()
}

/// Bring OUT/meta/months.json up to the files that are there, with the rows that are missing by what was `found`. Err: it cannot be
/// written, or a month is not as it was found. `now`: the current Bangkok month; `again`: every transcript was read again (loss.rs).
fn renew(out: &Path, now: &str, found: &[Changed], again: bool, still: Still) -> Result<(), String> {
    let mut all = known(out).unwrap_or_else(|e| {
        let (p, bad) = (path(out), path(out).with_extension("json.bad"));
        eprintln!("seals: {e}. Every seal is made anew, and a month that went away since the last run is not known; the old list is now {}", bad.display());
        let _ = fs::rename(&p, bad);
        File { lost: Some(kept(out)), ..File::default() }
    });
    let before = std::mem::take(&mut all.months);
    all.months = entries(out, now, &before)?;
    check::as_found(out, found, &before, &all.months)?;
    let lost = loss::count(all.lost.take().unwrap_or_default(), found, (&before, &all.months), again);
    all.lacks(lost);
    (all.version, all.out) = (1, out.display().to_string());
    write(out, &all, still)
}

/// The list as a run leaves it, in this month, when nobody misses what the months do not have.
#[cfg(test)]
pub(crate) fn build_at(out: &Path, now: &str) -> Vec<Entry> {
    let found = check(out, false).unwrap_or_default();
    renew(out, now, &found, false, &|| Ok(())).unwrap();
    found.iter().for_each(|c| drop(accept(out, &c.month)));
    settled(out);
    list(out).unwrap()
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
mod loss_tests;
#[cfg(test)]
mod tests;
