//! The month files against their entries: before a run writes anything (`check`), before a month is merged (`before_merge`) or
//! sent to a store (`as_sealed`), and for `relic-scan seals --verify` (`verify`).
//!
//! OUT/_unsealed.tsv holds what a run is about to change, and goes when the run has renewed the entries. One that did not come to
//! its end (it was killed, or the disk was full) leaves it, and the next run goes by it:
//!
//!   merged  month  rows  bytes  mtime_ms   a month file as this program wrote it: not damage, nor another program's work
//!   placed                                 all of those above are in their places
//!   found   month  had   now    kind       what `check` had found (1: gone, 2: the same keys): the next run says it again, and
//!                                          puts it into the scan log

use super::*;
use std::collections::{HashMap, HashSet};

/// A month file that is not the one that the last run left: the rows it had then, and has now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    pub month: String,
    pub had: u64,
    pub now: u64,
    #[serde(default)]
    pub gone: bool,
    /// another file with the same rows, by their keys: packed anew, or with other text
    #[serde(default)]
    pub same_keys: bool,
}

impl Changed {
    /// Are rows missing? If not, another program wrote the file, or it was put back from a copy.
    pub fn lost(&self) -> bool {
        self.now < self.had
    }
    /// What to do about it.
    pub fn advice(&self) -> &'static str {
        if self.lost() {
            "A run reads a transcript again only when it changed, so they do not come back by themselves: put the file back from a copy, \
             then make a new index and `relic-scan carry` this one into it; without a copy, only the second step (AGENTS.md)"
        } else if self.same_keys {
            "It is taken as it is"
        } else {
            "It is taken as it is. If you put it back from a copy, the rows that came after the copy are not in it: a new index and \
             `relic-scan carry` of this one bring them back (AGENTS.md)"
        }
    }
}

impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (month, had, now) = (&self.month, rows(self.had), rows(self.now));
        match self {
            c if c.gone => write!(f, "the file of the month {month} is gone, {had} with it"),
            c if c.lost() => write!(f, "the file of the month {month} has {now}, after the last run it had {had}: it was cut or replaced"),
            c if c.same_keys => write!(f, "another program wrote the file of the month {month} again: it has the same {had} by their keys, and their text may differ"),
            _ => write!(f, "the file of the month {month} is not the one that the last run left: it had {had} then, and has {now} now"),
        }
    }
}

/// A month as a run wrote it.
struct Merged {
    rows: u64,
    stamp: (u64, i64),
    placed: bool,
}

/// OUT/_unsealed.tsv.
#[derive(Default)]
struct Left {
    merged: HashMap<String, Merged>,
    found: Vec<Changed>,
}

fn unsealed(out: &Path) -> PathBuf {
    out.join("_unsealed.tsv")
}

impl Left {
    fn of(out: &Path) -> Left {
        let mut l = Left::default();
        for line in fs::read(unsealed(out)).unwrap_or_default().split(|&b| b == b'\n') {
            let c: Vec<&str> = std::str::from_utf8(line).unwrap_or("").split('\t').collect();
            if c[0] == "placed" {
                l.merged.values_mut().for_each(|m| m.placed = true);
            }
            let [what, month, a, b, last] = c[..] else { continue }; // a line torn by a crash
            let (Ok(a), Ok(b), Ok(last)) = (a.parse(), b.parse(), last.parse()) else { continue };
            match what {
                "merged" => drop(l.merged.insert(month.into(), Merged { rows: a, stamp: (b, last), placed: false })),
                "found" => l.found.push(Changed { month: month.into(), had: a, now: b, gone: last & 1 != 0, same_keys: last & 2 != 0 }),
                _ => {}
            }
        }
        l
    }
    /// Is this the file that the run wrote?
    fn wrote(&self, month: &str, now: (u64, i64)) -> bool {
        self.merged.get(month).is_some_and(|w| w.stamp == now)
    }
}

/// What this run found (`check`), before it changes anything.
pub(crate) fn note(out: &Path, all: &[Changed]) {
    let lines: String = all.iter().map(|c| format!("found\t{}\t{}\t{}\t{}\n", c.month, c.had, c.now, u8::from(c.gone) + 2 * u8::from(c.same_keys))).collect();
    if !lines.is_empty() && let Err(e) = crate::append_to(&unsealed(out), lines.as_bytes()) {
        eprintln!("seals: cannot write {}: {e}", unsealed(out).display());
    }
}

/// The months that are to be put in place now: (month, rows, the file that is renamed). It is on disk before they are.
pub(crate) fn announce<'a>(out: &Path, all: impl Iterator<Item = (&'a str, u64, &'a Path)>) {
    let p = unsealed(out);
    let lines = all.map(|(month, rows, file)| stamp(file).map(|(bytes, ms)| format!("merged\t{month}\t{rows}\t{bytes}\t{ms}\n"))).collect::<Result<String, _>>();
    let wrote = lines.and_then(|l| crate::append_to(&p, l.as_bytes())).and_then(|_| fs::File::open(&p)?.sync_all());
    wrote.unwrap_or_else(|e| panic!("cannot write {}: {e}", p.display()));
}

/// They are all in their places.
pub(crate) fn placed(out: &Path) {
    let _ = crate::append_to(&unsealed(out), b"placed\n"); // without it a month that goes is not missed until the next run
}

/// The entries are written: nothing is left to say.
pub(crate) fn settled(out: &Path) {
    let _ = fs::remove_file(unsealed(out));
}

/// Did the last run put months in place, and not come to its end?
pub(crate) fn unended(out: &Path) -> bool {
    !Left::of(out).merged.is_empty()
}

/// Is the file packed in a way that the program was built without? It is not damaged then.
pub fn packed(why: &str) -> bool {
    why.contains("Disabled feature at compile time")
}

/// That a month file cannot be read, and what to do about it.
pub(crate) fn way_on(p: &Path, why: &dyn std::fmt::Display) -> String {
    let why = why.to_string();
    let way = if packed(&why) {
        "It is packed in a way that this program does not read: write it again with zstd (AGENTS.md)"
    } else {
        "Put it back from a copy. Without one, move it out of this folder, make a new index and `relic-scan carry` this one into it: that \
         brings back the rows whose transcripts are still on disk (AGENTS.md)"
    };
    format!("{} cannot be read as a month: {why}. {way}", p.display())
}

/// The months as the last run left them, before anything is written: those that lost rows, because their file is gone or was
/// replaced by a smaller one, and those whose file another program wrote. The merge makes a new file for a row that comes in, and
/// `entries` a new seal for whatever is there, so this is asked first. Err: a month file cannot be read, and a run would stop in its
/// middle. `deep`: a file that the run is going to read is read now, though its size and time are as they were.
pub fn check(out: &Path, deep: bool) -> Result<Vec<Changed>, String> {
    let had = list(out).unwrap_or_default(); // a list that cannot be read: `entries` says so
    let left = Left::of(out);
    let mut names: Vec<String> = had.iter().map(|e| e.month.clone()).chain(left.merged.keys().cloned()).chain(months_in(out)).collect();
    names.sort();
    names.dedup();
    let look = |m: &str| -> Result<Option<Changed>, String> {
        let f = file(out, m);
        let bad = |why: String| format!("{}. Nothing was written", way_on(&f, &why));
        // a month that a run has put in place since then is no more what its entry says: a copy from before it lacks rows
        let wrote = left.merged.get(m).filter(|w| w.placed).map(|w| w.rows);
        let e = had.iter().find(|e| e.month == m).filter(|_| wrote.is_none());
        let had = wrote.or(e.map(|e| e.rows));
        let changed = |now, gone, same_keys| had.map(|had| Changed { month: m.into(), had, now, gone, same_keys });
        if !f.is_file() {
            return Ok(changed(0, true, false).filter(Changed::lost));
        }
        let now = stamp(&f).map_err(|e| bad(e.to_string()))?;
        if had.is_none() || left.wrote(m, now) || e.is_some_and(|e| now == (e.bytes, e.mtime_ms)) {
            // no run has sealed it, or it is as it was left: is it read before the run ends?
            let read = had.is_none() || e.is_some_and(|e| e.sealed && e.file_hash.is_empty()) || !crate::meta::counted(out, m);
            return if deep && read { read_whole(&f).map(|_| None) } else { open_month(&f).map(|_| None) }.map_err(bad);
        }
        let hash = e.map(|e| e.file_hash.as_str()).filter(|h| !h.is_empty());
        if let Some(hash) = hash && hash_of(&f).map_err(bad)? == hash {
            return Ok(None);
        }
        let n = read_whole(&f).map_err(bad)?;
        let same_keys = match e {
            Some(e) => read_month(&f, m, None).map_err(bad)?.keys == e.keys,
            None => had == Some(n),
        };
        // without a hash the rows alone say whether it is the same
        Ok(changed(n, false, same_keys).filter(|_| !same_keys || hash.is_some()))
    };
    let mut all: Vec<Changed> = vec![];
    for x in crate::ledger::each_path(&names, 0, |_, m| look(m)) {
        all.extend(x?);
    }
    // what the run before this one had found: its merge can have made a new file since
    for f in left.found {
        match all.iter_mut().find(|c| c.month == f.month) {
            Some(c) if c.had < f.had => *c = f,
            Some(_) => {}
            None if f.lost() && rows_of(out, &f.month) >= f.had => {} // it was put back
            None => all.push(f),
        }
    }
    all.sort_by(|a, b| a.month.cmp(&b.month));
    Ok(all)
}

/// The rows that a month file says it has, 0 when there is none that can be read.
fn rows_of(out: &Path, month: &str) -> u64 {
    open_month(&file(out, month)).map_or(0, |b| b.metadata().file_metadata().num_rows() as u64)
}

/// The months that lost rows, as the runs of this index found them (the scan log), and still have fewer. Their transcripts have
/// been read, so no run brings the rows back; and a copy of such a month elsewhere is better than its file here.
pub fn still_lost(out: &Path) -> Vec<Changed> {
    let mut all: HashMap<String, Changed> = HashMap::new();
    for e in crate::scanlog::read(out).unwrap_or_default() {
        let of: Vec<Changed> = serde_json::from_value(e["months_changed"].clone()).unwrap_or_default();
        for c in of.into_iter().filter(Changed::lost) {
            let most = all.entry(c.month.clone()).or_insert_with(|| c.clone());
            if most.had < c.had {
                *most = c;
            }
        }
    }
    let mut all: Vec<Changed> = all.into_values().filter(|c| rows_of(out, &c.month) < c.had).collect();
    all.sort_by(|a, b| a.month.cmp(&b.month));
    all
}

/// Before a month is merged: is its file the one that the last run left, so that a part of it can go along unread? Err: it is not,
/// though its size and time are, as when a disk goes bad: the merge would seal the damage.
pub(crate) fn before_merge(out: &Path, month: &str) -> Result<bool, String> {
    let sealed = list(out).ok().and_then(|l| l.into_iter().find(|e| e.month == month && !e.file_hash.is_empty()));
    let (f, Some(e)) = (file(out, month), sealed) else { return Ok(true) };
    if !f.is_file() {
        return Ok(false); // `check` has said so
    }
    let same = hash_of(&f).map_err(|e| way_on(&f, &e))? == e.file_hash;
    if !same && stamp(&f).is_ok_and(|now| now == (e.bytes, e.mtime_ms)) {
        return Err(way_on(&f, &"its content is not what was sealed, though its size and time are"));
    }
    Ok(same)
}

/// Is the month's file, if it has a seal, still the one that was sealed? If not, why, and who says more or helps.
pub(crate) fn as_sealed(out: &Path, month: &str) -> Result<(), String> {
    let f = file(out, month);
    if stamp(&f).is_ok_and(|now| Left::of(out).wrote(month, now)) {
        return Err("a run wrote it and has not sealed it yet (`relic-scan run` does)".into());
    }
    let sealed = list(out)?.into_iter().find(|e| e.month == month && !e.sealed_at.is_empty());
    let Some(e) = sealed else { return Ok(()) };
    if !e.file_hash.is_empty() {
        return if hash_of(&f)? == e.file_hash { Ok(()) } else { Err("it is not the file that was sealed (`relic-scan seals --verify` says more)".into()) };
    }
    // the seal of an older version covers the rows, and not what they say
    read_whole(&f)?;
    if read_month(&f, month, None)?.keys == e.sealed_keys { Ok(()) } else { Err("its rows are not those that were sealed (`relic-scan seals --verify` says more)".into()) }
}

/// A month as it is now, against its entry.
#[derive(Clone, Debug, PartialEq)]
pub enum Now {
    /// it has no seal yet, and is as the last run left it
    Open,
    Matches,
    /// the rows match; the seal is of a version that kept no hash of the file, so it does not cover their text
    Rows,
    /// it holds other rows than the last run left: this many
    Changed(u64),
    /// the same rows with other text or columns
    Text,
    /// the file cannot be read as a month
    Damaged(String),
    Gone,
    /// a run wrote it and did not come to its end (or is at work): the next one seals it
    Unsealed(u64),
    /// no run knows the file yet: the next one takes it in
    Unknown(u64),
}

impl Now {
    /// Nothing is missing, and nothing to be done.
    pub fn is_right(&self) -> bool {
        matches!(self, Now::Open | Now::Matches | Now::Rows)
    }
    pub fn is_bad(&self) -> bool {
        !self.is_right() && !matches!(self, Now::Unsealed(_) | Now::Unknown(_))
    }
}

/// Read every month again and compare it with its entry as the last run recorded it. Writes nothing.
pub fn verify(out: &Path) -> Result<Vec<(Entry, Now)>, String> {
    let mut all = list(out)?;
    let known: HashSet<String> = all.iter().map(|e| e.month.clone()).collect();
    all.extend(months_in(out).into_iter().filter(|m| !known.contains(m)).map(|month| Entry { month, ..Default::default() }));
    let left = Left::of(out);
    let names: Vec<String> = all.iter().map(|e| e.month.clone()).collect();
    let now = crate::ledger::each_path(&names, 0, |i, m| {
        let (e, f) = (&all[i], file(out, m));
        let look = || -> Result<Now, String> {
            // once a run has put its month in place the seal is of a file from before
            let placed = left.merged.get(m).filter(|w| w.placed);
            if placed.is_none() && !e.file_hash.is_empty() && hash_of(&f)? == e.file_hash {
                return Ok(Now::Matches);
            }
            let n = read_month(&f, m, None)?;
            read_whole(&f)?;
            let open = e.sealed_at.is_empty();
            Ok(match n.keys == if open { &e.keys } else { &e.sealed_keys }.as_str() {
                _ if left.wrote(m, stamp(&f).map_err(why)?) || placed.is_some_and(|w| w.rows == n.rows) => Now::Unsealed(n.rows),
                _ if placed.is_some() => Now::Changed(n.rows),
                _ if !known.contains(m) => Now::Unknown(n.rows),
                false => Now::Changed(n.rows),
                true if open => Now::Open,
                true if e.file_hash.is_empty() => Now::Rows,
                true => Now::Text,
            })
        };
        if f.is_file() { look().unwrap_or_else(Now::Damaged) } else { Now::Gone }
    });
    Ok(all.into_iter().zip(now).collect())
}
