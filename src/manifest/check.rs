//! The month files against their entries: before a run writes anything (`check`, `take`), before a month is merged (`before_merge`),
//! when the merged ones are in their places (`placed`), before one is sent to a store (`as_sealed`), and for `relic-scan seals
//! --verify` (`verify`).
//!
//! OUT/_unsealed.tsv is there from when a run has a month to put in its place until its state is written, and stays when it does not
//! come that far (it was killed, or the disk was full):
//!
//!   merged  month  rows  bytes  size  time   a month file that this program wrote, said before it is put in its place: no other
//!                                program's work. With the size and time of the file that it was merged from, 0 if there was none
//!   carry   path                 an older index of which only a part is here yet; a `carry` of it that comes to its end ends this

use super::*;
use std::collections::HashSet;

/// What brings rows back that a month has lost. The file has the rows that came in since, and a copy that is put over it has not.
pub(super) const WAY_BACK: &str = "A run reads a transcript again only when it changed, so they do not come back by themselves: make a new index and \
                        `relic-scan carry` this one into it. If you have a copy of the file, put it alone into another folder and carry that \
                        one too (AGENTS.md)";
/// And those that this index never had: an older one had lost them when it was carried into this one.
pub(super) const NOT_ON_DISK: &str = "No transcript that this index has read has them. If you have a copy of the month's file from before they were lost, put it alone into \
                        another folder and `relic-scan carry` that one into this index (AGENTS.md)";

/// Without a state and a ledger it is otherwise.
const ALL_AGAIN: &str = "Nothing here says which transcripts were read, so all of them are read again, and the rows of those that are on disk come back";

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
            WAY_BACK
        } else if self.same_keys || self.had == 0 {
            "It is taken as it is" // what a month that is there again lacks still is counted, and said beside this
        } else {
            "It is taken as it is. A run of an older version that was killed leaves such a file. If you put it back from a copy, the rows \
             that came after the copy are not in it: a new index and `relic-scan carry` of this one bring them back (AGENTS.md)"
        }
    }
}

impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (month, had, now) = (&self.month, rows(self.had), rows(self.now));
        match self {
            c if c.gone => write!(f, "the file of the month {month} is gone, {had} with it"),
            c if c.had == 0 => write!(f, "the file of the month {month} is there again, with {now}"),
            c if c.lost() => write!(f, "the file of the month {month} has {now}, after the last run it had {had}: it was cut or replaced"),
            c if c.same_keys => write!(f, "another program wrote the file of the month {month} again: it has the same {had} by their keys, and their text may differ"),
            _ => write!(f, "the file of the month {month} is not the one that the last run left: it had {had} then, and has {now} now"),
        }
    }
}

/// OUT/_unsealed.tsv.
#[derive(Default)]
struct Left {
    /// in the order they were written
    merged: Vec<Wrote>,
    carries: Vec<String>,
}

struct Wrote {
    month: String,
    rows: u64,
    bytes: u64,
    from: Stamp,
}

fn unsealed(out: &Path) -> PathBuf {
    out.join("_unsealed.tsv")
}

impl Left {
    fn of(out: &Path) -> Left {
        let mut l = Left::default();
        for line in fs::read(unsealed(out)).unwrap_or_default().split(|&b| b == b'\n') {
            match std::str::from_utf8(line).unwrap_or("").split('\t').collect::<Vec<_>>()[..] {
                ["merged", month, rows, bytes, size, time] => l.merged.extend((|| {
                    Some(Wrote { month: month.into(), rows: rows.parse().ok()?, bytes: bytes.parse().ok()?, from: (size.parse().ok()?, time.parse().ok()?) })
                })()),
                ["carry", old] => l.carries.push(old.into()),
                _ => {} // torn by a crash
            }
        }
        l
    }
    /// The note of the month's file, if a run wrote it as it is. A copy of it has another time, so only its size is asked.
    fn wrote(&self, out: &Path, month: &str) -> Option<&Wrote> {
        let (of, f) = (self.merged.iter().filter(|w| w.month == month).collect::<Vec<_>>(), file(out, month));
        let bytes = stamp(&f).ok().filter(|_| !of.is_empty())?.0;
        let rows = open_month(&f).ok()?.metadata().file_metadata().num_rows() as u64;
        of.into_iter().rfind(|w| (w.rows, w.bytes) == (rows, bytes))
    }
    /// Did a run make the month's file of the one that has this entry? It can have fewer rows then: those that say the same are one.
    fn went_on(&self, out: &Path, e: &Entry) -> bool {
        self.wrote(out, &e.month).is_some_and(|w| w.rows >= e.rows || w.from == (e.bytes, e.mtime_ms))
    }
}

fn note(out: &Path, lines: &str) {
    let p = unsealed(out);
    let wrote = crate::append_to(&p, lines.as_bytes()).and_then(|_| fs::File::open(&p)?.sync_all());
    wrote.unwrap_or_else(|e| panic!("cannot write {}: {e}", p.display()));
}

/// The months that are to be put in place now: (month, rows, the file that is renamed, size and time of the one that it was merged from).
/// It is on disk before they are.
pub(crate) fn announce<'a>(out: &Path, all: impl Iterator<Item = (&'a str, u64, &'a Path, Option<Stamp>)>) {
    let line = |(month, rows, file, from): (&str, u64, &Path, Option<Stamp>)| match (stamp(file), from.unwrap_or_default()) {
        (Ok((bytes, _)), (size, time)) => format!("merged\t{month}\t{rows}\t{bytes}\t{size}\t{time}\n"),
        (Err(e), _) => panic!("{} cannot be read: {e}. No month was put in its place", file.display()),
    };
    note(out, &all.map(line).collect::<String>());
}

fn name_of(old: &Path) -> String {
    fs::canonicalize(old).unwrap_or(old.into()).to_string_lossy().into_owned()
}

/// From here on a part of an older index can be here without the rest.
pub(crate) fn begin_carry(out: &Path, old: &Path) {
    note(out, &format!("carry\t{}\n", name_of(old)));
}

/// Is the older index not there any more, under the name that it was carried by? After an upgrade this one has its path (AGENTS.md).
fn moved(out: &Path, old: &str) -> bool {
    !Path::new(old).is_dir() || old == name_of(out)
}

/// One that was moved since its carry was cut off is most likely this one.
pub(crate) fn end_carry(out: &Path, old: &Path) {
    clear(out, |c| c != name_of(old) && !moved(out, c));
}

/// The list is as the files are. A carry that did not come to its end is said until one does: rows can be missing here.
pub fn settled(out: &Path) {
    clear(out, |_| true);
}

fn clear(out: &Path, stays: impl Fn(&str) -> bool) {
    let p = unsealed(out);
    let keep: String = Left::of(out).carries.iter().filter(|c| stays(c)).map(|c| format!("carry\t{c}\n")).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if keep.is_empty() {
        let _ = fs::remove_file(p);
    } else if fs::read(&p).is_ok_and(|had| had != keep.as_bytes()) {
        let tmp = crate::parse::Scratch(p.with_extension("tsv.part"));
        let _ = fs::write(&tmp.0, keep).and_then(|_| fs::rename(&tmp.0, p));
    }
}

/// Is the file packed in a way that the program was built without? It is not damaged then.
pub fn packed(why: &str) -> bool {
    why.contains("Disabled feature at compile time")
}

/// Why the system does not give what is in the file, if it does not. That says nothing about what is in it.
fn closed(p: &Path) -> Option<String> {
    let r = fs::File::open(p).and_then(|mut f| std::io::copy(&mut f, &mut std::io::sink()));
    r.err().filter(|e| e.kind() != std::io::ErrorKind::NotFound).map(|e| e.to_string())
}

/// That a month file cannot be read, and what to do about it.
pub(crate) fn way_on(p: &Path, why: &dyn std::fmt::Display) -> String {
    let (why, p) = (why.to_string(), (p, p.display()));
    if packed(&why) {
        return format!("{} cannot be read as a month: {why}. It is packed in a way that this program does not read: write it again with zstd (AGENTS.md)", p.1);
    }
    if let Some(e) = closed(p.0) {
        return format!("{} cannot be read: {e}. That is no damage, and nothing is to be put back: give this user the right to read it, or bring its disk back", p.1);
    }
    format!("{} cannot be read as a month: {why}. Put it back from a copy. Without one, move it out of this folder, make a new index and `relic-scan \
             carry` this one into it: that brings back the rows whose transcripts are still on disk (AGENTS.md)", p.1)
}

/// That a file has other content than it was sealed with, and nobody wrote it, by its size and time: a disk that goes bad, for one. It
/// can be read, so it stays where it is: moved out of the folder, `carry` would not have its rows.
fn spoiled(p: &Path) -> String {
    format!("{} is not what was sealed, though its size and time are as they were. Put it back from a copy. Without one leave it where it is, make \
             a new index and `relic-scan carry` this one into it: only the rows that no transcript on disk gives are taken from it (AGENTS.md)", p.display())
}

/// The months as the last run left them, before anything is written: those that lost rows, because their file is gone or was
/// replaced by a smaller one, and those whose file another program wrote. The merge makes a new file for a row that comes in, and
/// `take` a new seal for whatever is there, so this is asked first. Err: a month file cannot be read, and a run would stop in its
/// middle. `deep`: a file that the run is going to read is read now, though its size and time are as they were.
pub fn check(out: &Path, deep: bool) -> Result<Vec<Changed>, String> {
    compare(out, deep, false).map_err(|e| format!("{e}. Nothing was written"))
}

/// What `check` found, to the one who runs this. `again`: every transcript will be read (`anew`).
pub fn say(who: &str, found: &[Changed], again: bool) {
    found.iter().for_each(|c| eprintln!("{who}: {c}. {}", if again && c.lost() { ALL_AGAIN } else { c.advice() }));
}

/// The list as the files are, before a run changes one: what `check` found missing is kept in it, whatever becomes of the run.
/// `now`: the older index that is being carried, if one is.
pub fn take(out: &Path, who: &str, found: &[Changed], now: Option<&Path>, still: Still) -> Result<(), String> {
    let left = Left::of(out);
    if anew(out) && months_in(out).is_empty() && let Some(n) = list(out).ok().map(|l| l.len()).filter(|&n| n > 0) {
        eprintln!("{who}: the list of {n} months in {} is of an index that is gone, with its months, state and ledger: this one begins anew", path(out).display());
    }
    renew(out, &bangkok_month(), found, anew(out), still)?;
    if !left.merged.is_empty() {
        eprintln!("{who}: the last run did not come to its end; this one goes on from what it wrote");
    }
    let now = now.map(name_of);
    for old in left.carries {
        match moved(out, &old) {
            true if now.is_none() => eprintln!("{who}: `relic-scan carry {old}` into this index did not come to its end, and the older index is not there any more: \
                rows of it can be missing here. If you moved it, give the carry again with its new path; if it is gone for good, take its line out of {}", unsealed(out).display()),
            false if now.as_ref() != Some(&old) => eprintln!("{who}: `relic-scan carry {old}` into this index did not come to its end: give it again"),
            _ => {}
        }
    }
    settled(out);
    Ok(())
}

/// The months of this run are in their places: the list as they are now. What somebody else did to a month while it was at work.
/// Err: the list cannot be written, or a month not be read; the state must not say then that the rows of this run were read. `again`:
/// this run has read every transcript there is, as it knew of none.
pub fn placed(out: &Path, who: &str, again: bool, still: Still) -> Result<Vec<Changed>, String> {
    let found = compare(out, false, true)?;
    renew(out, &bangkok_month(), &found, again, still)?;
    say(who, &found, false);
    Ok(found)
}

/// `after`: when the months of a run are in their places. Their rows count as read from then on, before that only those of the list do.
fn compare(out: &Path, deep: bool, after: bool) -> Result<Vec<Changed>, String> {
    let (all, left) = (known(out).unwrap_or_default(), Left::of(out)); // a list that cannot be read: `renew` says so
    let lost = all.lost.unwrap_or_default();
    let mut names: Vec<String> = all.months.iter().map(|e| e.month.clone()).chain(months_in(out)).collect();
    names.extend(left.merged.iter().filter(|_| after).map(|w| w.month.clone()));
    names.sort();
    names.dedup();
    let look = |m: &str| -> Result<Option<Changed>, String> {
        let f = file(out, m);
        let bad = |why: String| way_on(&f, &why);
        let mine = left.merged.iter().rfind(|w| after && w.month == m).map(|w| w.rows);
        let e = all.months.iter().find(|e| e.month == m && mine.is_none());
        // one that went away, and is missed since: what is there now has come back
        let had = mine.or(e.map(|e| e.rows)).or(lost.contains_key(m).then_some(0));
        let changed = |now, gone, same_keys| had.map(|had| Changed { month: m.into(), had, now, gone, same_keys });
        if !fs::metadata(&f).map_or_else(|e| crate::state::is_there(&e), |md| md.is_file()) {
            return Ok(changed(0, true, false).filter(Changed::lost));
        }
        let now = stamp(&f).map_err(|e| bad(e.to_string()))?;
        let by_run = || match e {
            Some(e) => left.went_on(out, e),
            None => left.wrote(out, m).is_some_and(|w| Some(w.rows) >= had),
        };
        if had.is_none() || e.is_some_and(|e| now == (e.bytes, e.mtime_ms)) || by_run() {
            // no run has sealed it, or it is as one left it: is it read before the run ends?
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
        // without a hash only its size says that it is another file with the same rows
        Ok(changed(n, false, same_keys).filter(|_| !same_keys || hash.is_some() || e.is_some_and(|e| e.bytes != now.0)))
    };
    crate::ledger::each_path(&names, 0, |_, m| look(m)).into_iter().filter_map(Result::transpose).collect()
}

/// That somebody changed a month under the hands of a run. The next one begins with what is there then, and says what is missing.
pub(crate) fn meanwhile(f: &Path) -> String {
    let what = if f.exists() { "was changed by another program" } else { "went away" };
    format!("{} {what} while this run was at work: run again", f.display())
}

/// Is each month in the list that is made `now` as it was `found`? What somebody did to one since would pass for what a run left.
pub(super) fn as_found(out: &Path, found: &[Changed], before: &[Entry], now: &[Entry]) -> Result<(), String> {
    let (left, of) = (Left::of(out), |m: &str| now.iter().find(|e| e.month == m));
    let is = |m: &str, rows: u64| if of(m).map_or(0, |e| e.rows) == rows { Ok(()) } else { Err(meanwhile(&file(out, m))) };
    found.iter().try_for_each(|c| is(&c.month, c.now))?;
    for e in before.iter().filter(|e| !found.iter().any(|c| c.month == e.month)) {
        if of(&e.month).is_none_or(|n| n.keys != e.keys && left.wrote(out, &e.month).is_none()) {
            return Err(meanwhile(&file(out, &e.month)));
        }
    }
    Ok(())
}

/// The list of an index that a program reads and does not make anew, when it cannot be read.
pub fn say_unread(who: &str, out: &Path) {
    if let Err(e) = list(out) {
        eprintln!("{who}: {e}. Whether a month is gone or lacks rows is not known");
    }
}

/// Before a month is merged: its file is the one of the list, and a part of it can go along unread. Its size and time, by which `publish`
/// knows it again; none if there is no file. Err: somebody changed it since this run began, or it is another one though its size and time
/// are the same: the merge would seal that.
pub(crate) fn before_merge(out: &Path, month: &str) -> Result<Option<Stamp>, String> {
    let entry = list(out).ok().and_then(|l| l.into_iter().find(|e| e.month == month));
    let f = file(out, month);
    let now = match stamp(&f) {
        Err(e) if crate::state::is_there(&e) => return Err(way_on(&f, &e)),
        s => s.ok(),
    };
    let Some(e) = entry else {
        // `take` has made the list of all the months that were there
        return if now.is_some() && path(out).exists() { Err(meanwhile(&f)) } else { Ok(now) };
    };
    if now != Some((e.bytes, e.mtime_ms)) {
        return Err(meanwhile(&f));
    }
    if !e.file_hash.is_empty() && hash_of(&f).map_err(|e| way_on(&f, &e))? != e.file_hash {
        return Err(match read_whole(&f) {
            _ if stamp(&f).ok() != now => meanwhile(&f),
            Ok(_) => spoiled(&f),
            Err(e) => way_on(&f, &e),
        });
    }
    Ok(now)
}

/// Is the month's file, if it has a seal, still the one that was sealed? If not, why, and who says more or helps.
pub(crate) fn as_sealed(out: &Path, month: &str) -> Result<(), String> {
    let f = file(out, month);
    let or = |why: &str| match Left::of(out).wrote(out, month) {
        Some(_) => Err("a run wrote it and has not sealed it yet (`relic-scan run` does)".to_string()),
        None if why.is_empty() => Ok(()),
        None => Err(format!("{why} (`relic-scan seals --verify` says more)")),
    };
    let Some(e) = list(out)?.into_iter().find(|e| e.month == month && !e.sealed_at.is_empty()) else { return or("") };
    if !e.file_hash.is_empty() {
        return if hash_of(&f)? == e.file_hash { Ok(()) } else { or("it is not the file that was sealed") };
    }
    // the seal of an older version covers the rows, and not what they say
    read_whole(&f)?;
    if read_month(&f, month, None)?.keys == e.sealed_keys { Ok(()) } else { or("its rows are not those that were sealed") }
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
    /// it holds other rows or other text, this many, under the size and time that the last run left: no run notices that before it
    /// merges the month
    Spoiled(u64),
    /// the file cannot be read as a month
    Damaged(String),
    /// the system does not give what is in it: no right to read it, a disk that is not there
    Closed(String),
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
            if !e.file_hash.is_empty() && hash_of(&f)? == e.file_hash {
                return Ok(Now::Matches);
            }
            let n = read_month(&f, m, None)?;
            read_whole(&f)?;
            let open = e.sealed_at.is_empty();
            Ok(match n.keys == if open { &e.keys } else { &e.sealed_keys }.as_str() {
                true if open => Now::Open,
                true if e.file_hash.is_empty() => Now::Rows,
                _ if stamp(&f).is_ok_and(|s| s == (e.bytes, e.mtime_ms)) => Now::Spoiled(n.rows),
                _ if left.went_on(out, e) => Now::Unsealed(n.rows),
                _ if !known.contains(m) => Now::Unknown(n.rows),
                false => Now::Changed(n.rows),
                true => Now::Text,
            })
        };
        if !fs::metadata(&f).map_or_else(|e| crate::state::is_there(&e), |md| md.is_file()) {
            return Now::Gone;
        }
        look().unwrap_or_else(|why| match closed(&f) {
            Some(e) if !packed(&why) => Now::Closed(e),
            _ => Now::Damaged(why),
        })
    });
    Ok(all.into_iter().zip(now).collect())
}
