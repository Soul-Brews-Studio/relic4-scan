use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::ledger::{self, Chain, Ledger};
use crate::state::{self, FileState};

/// How many lines of each file an index has read, also of those that are gone. A row of another line is none that it can have lost.
#[derive(Default)]
pub(super) struct Knew {
    lines: HashMap<String, i64>,
    /// in a home that moved since, a file has another path and still begins with the same line
    first: HashMap<i64, i64>,
}

impl Knew {
    pub(super) fn of(dir: &Path) -> Knew {
        let mut k = Knew::default();
        let gone = state::load_gone(dir).into_iter().flat_map(|(p, of)| of.into_iter().map(move |s| (p.clone(), s)));
        for (p, s) in gone.chain(state::load(dir)) {
            let n = s.ctx.lines;
            if s.ctx.first != 0 {
                k.first.entry(s.ctx.first).and_modify(|x| *x = n.max(*x)).or_insert(n);
            }
            k.lines.entry(p).and_modify(|x| *x = n.max(*x)).or_insert(n);
        }
        k
    }
    /// `now`: how this program has left the file, if it has read it.
    pub(super) fn has(&self, (path, line): (&str, &str), now: Option<&FileState>) -> bool {
        let read = self.lines.get(path).or_else(|| self.first.get(&now?.ctx.first));
        read.zip(line.parse().ok()).is_some_and(|(n, line): (_, i64)| line <= *n)
    }
}

/// Which of these versions the files of an index (`st`) begin with now, whatever they are called: how many lines, and their chain.
pub(super) fn still(versions: &Ledger, st: &HashMap<String, FileState>, threads: usize) -> HashSet<(i64, Chain)> {
    let files: Vec<String> = st.iter().filter(|(_, s)| versions.by_first.contains_key(&s.ctx.first)).map(|(p, _)| p.clone()).collect();
    ledger::each_path(&files, threads, |_, p| {
        let mut v = vec![];
        ledger::begins_with(versions, p, &mut |x, _| v.push((x.lines, x.chain)));
        v
    }).into_iter().flatten().collect()
}

/// A file is known by the time of its last line, and a line above it can be newer: of an answer that was written before it was done. In
/// 984 real transcripts that was less than a second. A day is as good as sure, also at the end of a month.
const NEWER_ABOVE_MS: i64 = 86_400_000;

fn until(v: &ledger::Version) -> i64 {
    v.last_ms.map_or(i64::MAX, |t| t.saturating_add(NEWER_ABOVE_MS))
}

/// Until when the last of the transcripts goes that OLD had read, of those that can have a line at `since` or later, and that no file
/// of this index (`st`) begins with: deleted, cut back, or not one that it reads. None when there is no such one.
pub(super) fn no_more(old: &Path, st: &HashMap<String, FileState>, since: i64, threads: usize) -> Option<i64> {
    if !ledger::exists(old) {
        return Some(i64::MAX); // nobody knows
    }
    let versions = ledger::load_of(old, |v| until(v) >= since);
    let still = still(&versions, st, threads);
    versions.by_first.values().flatten().filter(|v| !still.contains(&(v.lines, v.chain))).map(until).max()
}
