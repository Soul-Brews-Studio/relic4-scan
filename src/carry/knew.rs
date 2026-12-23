use std::collections::HashMap;
use std::path::Path;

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
