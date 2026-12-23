//! The months that lack rows they had. What is missing is counted from what a run `found`. It is kept until the file that went away is
//! there again, and each run, Health and `relic-scan seals --verify` say it until then.

use super::*;

pub(super) type All = BTreeMap<String, Lost>;

/// How many rows a month had and has no more, and when a run found that (unix seconds). Two files of a month for which both are the same
/// lack the same rows: `at` is another one as soon as somebody else changes the file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lost {
    pub rows: u64,
    pub at: i64,
    /// the keys of the file that went away, if they are known: when it is back, nothing is missing
    #[serde(skip_serializing_if = "String::is_empty")]
    pub keys: String,
    /// a run has put rows into the month since, so that file alone is not all of it any more
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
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
    all.retain(|m, l| l.keys.is_empty() || !months.iter().any(|e| e.month == *m && e.keys == l.keys));
    all
}

/// What was `found` counted in: rows that went away are missing, and a file that was put there has some of them again. `was`: the rows
/// and keys that the list has of the month; `is`: the keys it has now.
fn count_in(lost: &mut All, found: &[Changed], was: &dyn Fn(&Changed) -> (u64, String), is: &dyn Fn(&str) -> String) {
    for c in found.iter().filter(|c| !c.same_keys) {
        let (rows, keys) = was(c);
        let by_run = c.had != rows; // it has put its rows into the month, and then somebody changed that
        let l = lost.entry(c.month.clone()).or_insert_with(|| Lost { keys: if by_run { String::new() } else { keys }, ..Default::default() });
        l.more |= by_run;
        l.at = chrono::Utc::now().timestamp();
        let back = !l.keys.is_empty() && is(&c.month) == l.keys;
        l.rows = match (l.rows + c.had).checked_sub(c.now) {
            _ if back && !l.more => 0,
            Some(n) if n > 0 || l.more || l.keys.is_empty() => n,
            _ => l.rows, // another file: that it has as many rows does not say that it has these
        };
        if back {
            l.keys.clear(); // what is still missing is not of the file that is there
        }
    }
    lost.retain(|_, l| l.rows > 0);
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
        l.rows = match again {
            _ if !is.is_empty() && is == l.keys => 0,
            true => (l.rows + had).saturating_sub(has),
            false => l.rows,
        };
        l.more = true;
    }
    lost.retain(|_, l| l.rows > 0);
    lost
}

/// A month that lacks rows it had, and when a run found that (unix seconds).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Lacks {
    pub month: String,
    pub rows: u64,
    pub at: i64,
}

impl Lacks {
    pub fn advice(&self) -> &'static str {
        check::WAY_BACK
    }
}

impl std::fmt::Display for Lacks {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let day = chrono::DateTime::from_timestamp(self.at, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string());
        write!(f, "the month {} lacks {} that it had (found on {})", self.month, rows(self.rows), day.unwrap_or_default())
    }
}

fn lacks(out: &Path, mut lost: All, found: &[Changed]) -> Vec<Lacks> {
    count_in(&mut lost, found, &|c| (c.had, String::new()), &|m| read_month(&file(out, m), m, None).map_or(String::new(), |e| e.keys));
    lost.into_iter().map(|(month, l)| Lacks { month, rows: l.rows, at: l.at }).collect()
}

fn of(list: Result<File, String>, out: &Path) -> All {
    list.map_or_else(|_| kept(out), |f| f.lost.unwrap_or_default())
}

/// The months that lack rows they had. Their transcripts count as read, so no run brings the rows back. A file that somebody has put
/// back since the last run counts with what it has.
pub fn lost(out: &Path) -> Vec<Lacks> {
    let known = of(load(out), out);
    if known.is_empty() {
        return vec![];
    }
    let found: Vec<Changed> = check(out, false).unwrap_or_default().into_iter().filter(|c| known.contains_key(&c.month)).collect();
    lacks(out, known, &found)
}

/// What the months lack besides what was `found` missing now.
pub fn still_lack(out: &Path, found: &[Changed]) -> Vec<Lacks> {
    let mut all = lacks(out, of(known(out), out), found);
    all.retain(|l| !found.iter().any(|c| c.month == l.month && c.lost() && c.had - c.now == l.rows));
    all
}

/// Take a month as it is: what it lacks is gone for good, and nobody is to say so any more. The rows that were missed.
pub fn accept(out: &Path, month: &str) -> Result<u64, String> {
    let mut all = load(out)?;
    let l = all.lost.as_mut().and_then(|l| l.remove(month)).ok_or(format!("the month {month} is not one that lacks rows"))?;
    all.months.iter_mut().filter(|e| e.month == month).for_each(|e| e.lacks = None);
    write(out, &all, &|| Ok(())).map(|_| l.rows)
}
