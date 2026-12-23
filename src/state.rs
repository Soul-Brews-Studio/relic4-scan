//! out/_state.tsv: where every file was left, so the next run reads only what is new.
//!
//!   new        not in the state                       -> parse from 0
//!   grown      same inode, size > offset, same prefix -> parse from offset with the saved ctx
//!   rewritten  other inode, size < offset, or the   (st_dev is not compared: it moves across macOS reboots, #93)
//!              first or the last bytes that were read    -> parse from 0 again (old rows stay: truth is append-only; the
//!              changed; any other archive (.zst),           old state goes to _gone.tsv, unless the file still begins with
//!              which is read whole                          all it held)
//!   unchanged  size == offset                         -> nothing read
//!   gone       in the state, not on disk              -> moved to _gone.tsv (its rows and its session stay, #146)
//!   not met    on disk, but not where this run looked -> as it was (another --root or --kind, --exclude, a closed folder)
//! The two checks read at most 4 KB each, and only for files whose size changed.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;

use crate::parse::Ctx;

pub const PREFIX: u64 = 4096;

#[derive(Clone, Debug)]
pub struct FileState {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub ctx: Ctx,
    pub prefix_len: u64,
    pub prefix_hash: i64,
    /// of the last bytes before ctx.offset, as many as the prefix; None in a state from before v26.12.24
    pub tail_hash: Option<i64>,
    /// a copy the ledger recognised (same lines as a version read elsewhere): that file's path; its rows are there
    pub copy_of: Option<String>,
}

impl FileState {
    /// The state of a file that has been read, or recognised, up to ctx.offset.
    pub fn of(path: &str, (dev, ino, size): (u64, u64, u64), ctx: Ctx, copy_of: Option<String>) -> FileState {
        let (f, n) = (fs::File::open(path).ok(), ctx.offset.min(PREFIX));
        let at = |from| hash_at(f.as_ref()?, from, n);
        FileState { dev, ino, size, prefix_len: n, prefix_hash: at(0).unwrap_or(0), tail_hash: at(ctx.offset - n), ctx, copy_of }
    }

    /// Does the file still begin with what was read of it? A session that was cut back and went on begins as before and can
    /// be longer than it was: the end of what was read tells, and an older state at least says where a line ended.
    pub fn is_start_of(&self, path: &str) -> bool {
        let Ok(f) = fs::File::open(path) else { return false };
        let (end, n) = (self.ctx.offset, self.ctx.offset.min(PREFIX));
        hash_at(&f, 0, self.prefix_len) == Some(self.prefix_hash) && match self.tail_hash {
            Some(h) => hash_at(&f, end - n, n) == Some(h),
            None => end == 0 || hash_at(&f, end - 1, 1) == Some(crate::engine::key(b"\n")),
        }
    }
}

/// Two states a file was left in as one: `b`, the later one, with what only `a` says of the session. The first folder stays
/// (where the session began); the title, branch and version are the newest there are.
pub fn then(a: FileState, mut b: FileState) -> FileState {
    let mut m = a.ctx.meta;
    m.take(b.ctx.meta);
    b.ctx.meta = m;
    b.ctx.last_ms = b.ctx.last_ms.max(a.ctx.last_ms);
    b
}

/// The same for states of two indexes, where only what they say themselves tells which is the later one: it goes on longer.
pub fn both(a: FileState, b: FileState) -> FileState {
    let end = |s: &FileState| (s.ctx.last_ms, s.ctx.lines);
    if end(&a) > end(&b) { then(b, a) } else { then(a, b) }
}

/// No file has this path any more. One that may not be looked at is not gone, only closed to us.
pub fn is_gone(path: &str) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    fs::metadata(path).is_err_and(|e| matches!(e.kind(), NotFound | NotADirectory))
}

fn hash_at(f: &fs::File, at: u64, len: u64) -> Option<i64> {
    let mut buf = vec![0u8; len as usize];
    f.read_exact_at(&mut buf, at).ok()?;
    Some(crate::engine::key(&buf))
}

pub fn load(out: &Path) -> HashMap<String, FileState> {
    read(&out.join("_state.tsv"))
}

/// out/_gone.tsv, in the same columns: the last state of every file that some run found deleted or rewritten. What it said
/// about its session (folder, title, branch, version) is in no row of the months, so it is kept here. A path can be in both.
pub fn load_gone(out: &Path) -> HashMap<String, FileState> {
    read(&out.join("_gone.tsv"))
}

fn read(p: &Path) -> HashMap<String, FileState> {
    let mut m = HashMap::new();
    let Ok(f) = fs::File::open(p) else { return m };
    for line in BufReader::new(f).lines().skip(1).map_while(Result::ok) {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() < 10 {
            continue;
        }
        let num = |i: usize| c[i].parse::<i64>().unwrap_or(0);
        // columns 10-12 (first, chain, copy_of) came with the ledger; an older state has none and is seeded once
        m.insert(c[0].to_string(), FileState {
            dev: num(1) as u64, ino: num(2) as u64, size: num(3) as u64,
            ctx: Ctx { offset: num(4) as u64, lines: num(5), session: c[6].to_string(), last_ms: c[7].parse().ok(),
                       first: c.get(10).and_then(|x| x.parse().ok()).unwrap_or(0),
                       chain: c.get(11).and_then(|x| crate::ledger::unhex(x)).unwrap_or_default(),
                       model: c.get(13).map(|x| x.to_string()).unwrap_or_default(),
                       meta: crate::engine::SessMeta {
                           cwd: c.get(14).map(|x| x.to_string()).unwrap_or_default(), title: c.get(15).map(|x| x.to_string()).unwrap_or_default(),
                           branch: c.get(16).map(|x| x.to_string()).unwrap_or_default(), version: c.get(17).map(|x| x.to_string()).unwrap_or_default(),
                           via: c.get(18).map(|x| x.to_string()).unwrap_or_default(), chat: c.get(19).map(|x| x.to_string()).unwrap_or_default(),
                           from_user: c.get(20).map(|x| x.to_string()).unwrap_or_default() } },
            prefix_len: num(8) as u64, prefix_hash: num(9), tail_hash: c.get(21).and_then(|x| x.parse().ok()),
            copy_of: c.get(12).filter(|x| !x.is_empty()).map(|x| x.to_string()),
        });
    }
    m
}

/// The state is written LAST: a crash re-reads, h folds it.
pub fn save(out: &Path, m: &HashMap<String, FileState>) {
    write(out, "_state.tsv", m);
}

/// Without the copies the ledger recognised whose original is known, in one of these states or in `left` itself: the rows of
/// such a copy, and all it said, are that file's.
pub fn drop_copies(left: &mut HashMap<String, FileState>, states: &[&HashMap<String, FileState>]) {
    let copies: Vec<String> = left.iter().filter(|(_, s)| {
        s.copy_of.as_ref().is_some_and(|o| left.contains_key(o) || states.iter().any(|m| m.contains_key(o)))
    }).map(|(p, _)| p.clone()).collect();
    copies.iter().for_each(|p| { left.remove(p); });
}

/// These files are gone, or their content is; `st` has the others. A file can go twice, and the second time say less than the
/// first: nothing that is known of it is forgotten. `fold`: how the state it was left in before and this one become one.
pub fn keep_gone(out: &Path, mut left: HashMap<String, FileState>, st: &HashMap<String, FileState>, fold: fn(FileState, FileState) -> FileState) {
    let mut gone = load_gone(out);
    drop_copies(&mut left, &[&gone, st]);
    if left.is_empty() {
        return;
    }
    for (p, s) in left {
        let s = match gone.remove(&p) {
            Some(before) => fold(before, s),
            None => s,
        };
        gone.insert(p, s);
    }
    write(out, "_gone.tsv", &gone);
}

fn write(out: &Path, name: &str, m: &HashMap<String, FileState>) {
    let tmp = out.join(format!("{name}.part"));
    let mut w = std::io::BufWriter::new(fs::File::create(&tmp).unwrap());
    writeln!(w, "path\tdev\tino\tsize\toffset\tlines\tsession\tlast_ms\tprefix_len\tprefix_hash\tfirst\tchain\tcopy_of\tmodel\tcwd\ttitle\tbranch\tversion\tvia\tchat\tfrom_user\ttail_hash").unwrap();
    let mut keys: Vec<&String> = m.keys().collect();
    keys.sort();
    for k in keys {
        let s = &m[k];
        writeln!(w, "{k}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", s.dev, s.ino, s.size, s.ctx.offset, s.ctx.lines,
                 s.ctx.session, s.ctx.last_ms.map(|x| x.to_string()).unwrap_or_default(), s.prefix_len, s.prefix_hash, s.ctx.first,
                 crate::ledger::hex(&s.ctx.chain), s.copy_of.as_deref().unwrap_or(""), s.ctx.model,
                 tsv(&s.ctx.meta.cwd), tsv(&s.ctx.meta.title), tsv(&s.ctx.meta.branch), tsv(&s.ctx.meta.version),
                 tsv(&s.ctx.meta.via), tsv(&s.ctx.meta.chat), tsv(&s.ctx.meta.from_user), s.tail_hash.map(|x| x.to_string()).unwrap_or_default()).unwrap();
    }
    // on disk before the rename, so a power cut can never leave a state that points past what was written
    w.into_inner().unwrap().sync_all().unwrap();
    fs::rename(tmp, out.join(name)).unwrap();
}

/// A value for a state column: tab and line breaks become spaces (a title can hold any text).
fn tsv(s: &str) -> String {
    s.chars().map(|c| if matches!(c, '\t' | '\n' | '\r') { ' ' } else { c }).collect()
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
