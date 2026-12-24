//! The months that lack rows they had. What is missing is counted from what a run `found`. It is kept until the files that went away are
//! there again, and each run, Health and `relic-scan seals --verify` say it until then. What an older index had lost is missing in the
//! one it is carried into as well, but for what came back from the transcripts.
//!
//! Rows are counted here, and no list says which ones are missing. So a count can be too high: what may be another row than a lost one
//! does not count as one that came back. It is too low when other lines stand in a file that was read before; but at least 1 stays.

use super::*;

pub(crate) type All = BTreeMap<String, Lost>;

/// How many rows a month had and has no more, and when a run found that (unix seconds).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lost {
    pub rows: u64,
    pub at: i64,
    /// the files that went away with them, by their keys, or `?` and a time for one of which no list had the keys. When all of them are
    /// back, nothing is missing
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// a run has put rows into the month since: what is there now is not only a part of these files
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// how many of them were never here: an older index that was carried into this one had lost them
    #[serde(skip_serializing_if = "none")]
    pub older: u64,
}

impl Lost {
    /// A copy of the month that lacks what `there` says has none of the rows that are missing here.
    pub(crate) fn within(&self, there: &Lost) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| there.files.contains(f)) && self.rows <= there.rows
    }
    /// The file with these keys is there again. Is it the last one of those that went away?
    fn back(&mut self, keys: &str) -> bool {
        let had = self.files.len();
        self.files.retain(|f| f != keys);
        had > 0 && self.files.is_empty()
    }
    fn went(&mut self, file: String) {
        if !self.files.contains(&file) {
            self.files.push(file);
        }
    }
}

fn none(n: &u64) -> bool {
    *n == 0
}

/// Leave out the months that lack nothing. No more can be missing from before than is missing at all.
fn settle(lost: &mut All) {
    lost.retain(|_, l| {
        l.older = l.older.min(l.rows);
        l.rows > 0
    });
}

/// OUT/_lost.json: `lost` once more. An older version that writes the list leaves out what it does not know, and this file alone.
pub(super) fn copy_of(out: &Path) -> PathBuf {
    out.join("_lost.json")
}

pub(super) fn kept(out: &Path) -> All {
    fs::read(copy_of(out)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// For a list that does not say what is lost: one that an older version wrote since, one of a store (there the entries say it), or one
/// that came back with its months from a backup, and then the copy tells of a file that is there.
pub(super) fn unsaid(out: &Path, months: &[Entry]) -> All {
    let mut all: All = months.iter().filter_map(|e| Some((e.month.clone(), e.lacks.clone()?))).chain(kept(out)).collect();
    all.retain(|m, l| !matches!(&l.files[..], [f] if months.iter().any(|e| e.month == *m && e.keys == *f)));
    all
}

/// What was `found` counted in: rows that went away are missing, and a file that was put there has some of them again. `was`: the rows
/// and keys that the list has of the month; `is`: the keys it has now.
fn count_in(lost: &mut All, found: &[Changed], was: &dyn Fn(&Changed) -> (u64, String), is: &dyn Fn(&str) -> String) {
    let now = chrono::Utc::now();
    for c in found.iter().filter(|c| !c.same_keys) {
        let (rows, keys) = was(c);
        let by_run = c.had != rows; // it has put its rows into the month, and then somebody changed that
        let l = lost.entry(c.month.clone()).or_default();
        let first = l.files.is_empty();
        l.more |= by_run;
        l.at = now.timestamp();
        l.back(&is(&c.month));
        // of what somebody else put there since, nobody misses a row
        if c.had > 0 && (first || l.more) {
            l.went(if by_run || keys.is_empty() { format!("?{}", now.timestamp_millis()) } else { keys });
        }
        l.rows = match (l.rows + c.had).checked_sub(c.now) {
            _ if l.files.is_empty() => 0,
            Some(n) if n > 0 => n,
            _ => l.rows, // another file: that it has as many rows does not say that it has these
        };
    }
    settle(lost);
}

/// What is missing when the list is made anew, from the entries `before` to those `now`. `again`: every transcript was read again, so
/// what a run has put into a month since is what came back, and not only what is new.
pub(super) fn count(mut lost: All, found: &[Changed], (before, now): (&[Entry], &[Entry]), again: bool) -> All {
    let of = |all: &[Entry], m: &str| all.iter().find(|e| e.month == m).map_or((0, String::new()), |e| (e.rows, e.keys.clone()));
    count_in(&mut lost, found, &|c| of(before, &c.month), &|m| of(now, m).1);
    for (m, l) in lost.iter_mut().filter(|(m, _)| !found.iter().any(|c| c.month == **m && !c.same_keys)) {
        let ((had, was), (has, is)) = (of(before, m), of(now, m));
        if was == is {
            continue;
        }
        l.rows = match (l.back(&is), again) {
            (true, _) => 0,
            (_, true) => (l.rows + had).saturating_sub(has),
            _ => l.rows,
        };
        l.more = true;
    }
    settle(&mut lost);
    lost
}

/// What a carry has seen of a month that lacks rows.
#[derive(Default)]
pub(crate) struct Seen {
    /// rows that are here and not in OLD, though it had read their lines: it had them, and lost them
    pub here: u64,
    /// rows that came over from OLD now, of lines that this index had read: it lacked them
    pub came: u64,
    /// each transcript that OLD had read and that can have rows of the month is still there, as far as it had read it
    pub whole: bool,
}

/// What the list of an older index says to one that it is carried into.
pub(crate) struct Older {
    /// its month files, by their keys
    files: BTreeMap<String, String>,
    /// the months with rows that came from an index before it: they can be of transcripts that it has never read
    brought: BTreeSet<String>,
}

impl Older {
    pub(crate) fn of(old: &Path) -> Older {
        let all = load(old).unwrap_or_default();
        let is = |e: &&Entry| !e.keys.is_empty() && stamp(&file(old, &e.month)).is_ok_and(|now| now == (e.bytes, e.mtime_ms));
        let keys = |m: &str| match all.months.iter().find(|e| e.month == m).filter(is) {
            Some(e) => Some(e.keys.clone()),
            None => read_month(&file(old, m), m, None).ok().map(|e| e.keys),
        };
        let files = months_in(old).into_iter().filter_map(|m| keys(&m).map(|k| (m, k))).collect();
        Older { files, brought: all.carried.into_iter().filter(|(_, b)| b.rows > 0).map(|(m, _)| m).collect() }
    }
}

/// What the months lack after a carry: what they lacked before it (`lost`, all of it by an earlier carry), and what the older index had
/// lost (`theirs`). As many rows as were lost can still be others: only the files say that nothing is missing, or the transcripts, if
/// the rows were of these.
pub(crate) fn after_carry(out: &Path, mut lost: All, theirs: All, old: &Older, of: &dyn Fn(&str) -> Seen) -> All {
    for (m, l) in &mut lost {
        let all = old.files.get(m).is_some_and(|f| l.back(f));
        l.rows = if all { 0 } else { l.rows.saturating_sub(of(m).came).max(1) };
    }
    settle(&mut lost);
    let here = known(out).unwrap_or_default().carried;
    let all_in = |a: &[String], b: &[String]| a.iter().all(|f| b.contains(f));
    for (m, mut t) in theirs {
        let seen = of(&m);
        let whole = seen.whole && t.older == 0 && !old.brought.contains(&m);
        if whole && lost.get(&m).is_some_and(|l| all_in(&l.files, &t.files)) {
            lost.remove(&m);
        }
        t.files.retain(|f| !here.get(&m).is_some_and(|h| h.files.contains(f)));
        if whole || t.files.is_empty() {
            continue;
        }
        let rows = t.rows.saturating_sub(seen.here).max(1);
        let l = lost.entry(m).or_default();
        (l.rows, l.at) = match (all_in(&l.files, &t.files), all_in(&t.files, &l.files)) {
            (true, true) => (l.rows.min(rows), l.at), // the same loss, given once more
            (true, false) => (rows, t.at),
            (false, true) => (l.rows, l.at),
            _ => (l.rows + rows, l.at.max(t.at)),
        };
        t.files.into_iter().for_each(|f| l.went(f));
    }
    lost.values_mut().for_each(|l| (l.more, l.older) = (true, l.rows));
    lost
}

/// A month that lacks rows, and when a run found that (unix seconds). `older`: so many of them were never here (see `Lost`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Lacks {
    pub month: String,
    pub rows: u64,
    pub at: i64,
    pub older: u64,
}

impl Lacks {
    /// This index had rows that are missing, and not only an older one.
    pub fn had(&self) -> bool {
        self.rows > self.older
    }
}

impl std::fmt::Display for Lacks {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let day = chrono::DateTime::from_timestamp(self.at, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string());
        let what = match (self.rows - self.older, self.older) {
            (_, 0) => format!("{} that it had", rows(self.rows)),
            (0, n) => format!("up to {} that an older index had lost", rows(n)),
            (had, n) => format!("{} that it had, and up to {} that an older index had lost", rows(had), rows(n)),
        };
        write!(f, "the month {} lacks {what} (found on {})", self.month, day.unwrap_or_default())
    }
}

/// What to do about them.
pub fn advice(lost: &[Lacks]) -> impl Iterator<Item = &'static str> {
    [(true, check::WAY_BACK), (false, check::NOT_ON_DISK)].into_iter().filter(|(had, _)| lost.iter().any(|l| l.had() == *had)).map(|w| w.1)
}

/// And when nothing brings them back.
pub fn give_up(out: &Path, lost: &[Lacks]) -> Option<String> {
    let l = lost.first()?;
    Some(format!("If they are gone for good, `relic-scan seals --accept {}{}` takes the month as it is", l.month, crate::out_flag(out)))
}

pub(crate) fn as_list(lost: All) -> Vec<Lacks> {
    lost.into_iter().map(|(month, l)| Lacks { month, rows: l.rows, at: l.at, older: l.older }).collect()
}

/// What the months lack by the `list` and by what was `found`.
fn lacks(out: &Path, list: Result<File, String>, found: &[Changed]) -> All {
    let (mut lost, months) = list.map_or_else(|_| (kept(out), vec![]), |f| (f.lost.unwrap_or_default(), f.months));
    let was = |c: &Changed| months.iter().find(|e| e.month == c.month).map_or((c.had, String::new()), |e| (e.rows, e.keys.clone()));
    count_in(&mut lost, found, &was, &|m| read_month(&file(out, m), m, None).map_or(String::new(), |e| e.keys));
    lost
}

/// The months that lack rows. Their transcripts count as read or are gone, so no run brings the rows back. A file that somebody has put
/// back since the last run counts with what it has.
pub fn lost(out: &Path) -> Vec<Lacks> {
    let all = load(out);
    let known = all.as_ref().map_or_else(|_| kept(out), |f| f.lost.clone().unwrap_or_default());
    if known.is_empty() {
        return vec![];
    }
    let found: Vec<Changed> = check(out, false).unwrap_or_default().into_iter().filter(|c| known.contains_key(&c.month)).collect();
    as_list(lacks(out, all, &found))
}

/// What the months lack, with what was `found` missing now.
pub(crate) fn lack(out: &Path, found: &[Changed]) -> All {
    lacks(out, known(out), found)
}

/// What the months lack besides what was `found` missing now.
pub fn still_lack(out: &Path, found: &[Changed]) -> Vec<Lacks> {
    let mut all = as_list(lack(out, found));
    all.retain(|l| !found.iter().any(|c| c.month == l.month && c.lost() && c.had - c.now == l.rows));
    all
}

/// Write down what the months lack after a carry, and what it has brought: the files of the older index, and `rows` into each month.
pub(crate) fn keep(out: &Path, lost: All, old: Older, rows: &dyn Fn(&str) -> u64) -> Result<(), String> {
    let mut all = load(out)?;
    for (m, keys) in old.files {
        let n = rows(&m);
        let b = all.carried.entry(m).or_default();
        b.files.insert(keys);
        b.rows += n;
    }
    all.lacks(lost);
    write(out, &all, &|| Ok(()))
}

/// Take a month as it is: what it lacks is gone for good, and nobody is to say so any more. The rows that were missed.
pub fn accept(out: &Path, month: &str) -> Result<u64, String> {
    let mut all = load(out)?;
    let l = all.lost.as_mut().and_then(|l| l.remove(month)).ok_or(format!("the month {month} is not one that lacks rows"))?;
    all.months.iter_mut().filter(|e| e.month == month).for_each(|e| e.lacks = None);
    all.carried.entry(month.into()).or_default().files.extend(l.files.iter().cloned());
    write(out, &all, &|| Ok(())).map(|_| l.rows)
}
