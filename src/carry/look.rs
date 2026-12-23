use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::atomic::AtomicU64;

use crate::{engine, parse};

/// What a file holds today of the lines that rows came from.
pub(super) enum Look {
    Gone,
    /// the wanted lines the file holds: up to where OUT has read it, and after that
    Holds(HashSet<i64>, HashSet<i64>),
}

/// `end`: the byte OUT has read the file to; 0 of a file that it has not met.
pub(super) fn look(path: &str, want: &HashSet<i64>, end: u64) -> Look {
    if fs::File::open(path).is_err() {
        return Look::Gone;
    }
    let (mut read, mut unread, mut at) = (HashSet::new(), HashSet::new(), 0);
    parse::each_line(path, 0, 8 << 20, &AtomicU64::new(0), &mut |line| {
        // a last line that was read before its "\n" was written has the hash without it
        let found = [line, line.strip_suffix(b"\n").unwrap_or(line)].map(engine::key).into_iter().filter(|h| want.contains(h));
        if at < end { read.extend(found) } else { unread.extend(found) }
        at += line.len() as u64;
        read.len() < want.len() && unread.len() < want.len()
    });
    Look::Holds(read, unread)
}

/// The folder in which most of some files are.
#[derive(Default)]
pub(super) struct Folders(HashMap<String, u64>);

impl Folders {
    pub(super) fn add(&mut self, file: &str) {
        let dir = file.rsplit_once('/').map_or("", |x| x.0);
        match self.0.get_mut(dir) {
            Some(n) => *n += 1,
            None => { self.0.insert(dir.into(), 1); }
        }
    }
    pub(super) fn most(self) -> Option<String> {
        self.0.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|x| x.0)
    }
}
