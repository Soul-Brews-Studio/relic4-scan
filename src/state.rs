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
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileExt, MetadataExt};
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
    /// of the last bytes before ctx.offset, as many as the prefix; None in a state that an older version left
    pub tail_hash: Option<i64>,
    /// a copy the ledger recognised (same lines as a version read elsewhere): that file's path; its rows are there
    pub copy_of: Option<String>,
}

/// The states of files that are gone, by path; the newest last. A name that is not a session's (an omp task's, a chat's) can
/// come to hold another one, so a path has one state for each session it has held.
pub type Gone = HashMap<String, Vec<FileState>>;

impl FileState {
    /// The session of a file left in this state: the one it is named for. When its name says none, the last one that the lines of a
    /// Claude file name: one that someone renamed can still begin with the lines of the session it was resumed from. The first one in
    /// any other agent's file. "" when nothing says it.
    pub fn session_of<'a>(&'a self, path: &'a str) -> &'a str {
        [crate::engine::session_named(path), &self.ctx.last_session, &self.ctx.session].into_iter().find(|id| !id.is_empty()).unwrap_or("")
    }
    /// Two states of the file at `path` are of one session, as far as they say: one that was emptied says nothing.
    pub fn is_one_with(&self, o: &FileState, path: &str) -> bool {
        let (a, b) = (self.session_of(path), o.session_of(path));
        a == b || a.is_empty() || b.is_empty()
    }
    /// An older version left it, and noted only the first session of a file whose name says none.
    pub fn asks_whose(&self, path: &str) -> bool {
        self.tail_hash.is_none() && self.ctx.last_session.is_empty() && !self.ctx.session.is_empty()
            && crate::engine::engine_of(path) == "claude" && crate::engine::session_named(path).is_empty()
    }
    /// Does this state, of the file at `path`, say of the session all that `o` says, the state of the one at `its`?
    fn covers(&self, path: &str, o: &FileState, its: &str) -> bool {
        self.session_of(path) == o.session_of(its) && self.ctx.last_ms >= o.ctx.last_ms && both(o.clone(), self.clone()).ctx.meta == self.ctx.meta
    }
    /// How new a file is, compared with other copies of it: its newest line, and how many it has.
    pub fn age(&self) -> (Option<i64>, i64) {
        (self.ctx.newest_ms.or(self.ctx.last_ms), self.ctx.lines)
    }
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
            // (or it is the same file, and as long: its last line had no end)
            None => end == 0 || hash_at(&f, end - 1, 1) == Some(crate::engine::key(b"\n")) || f.metadata().is_ok_and(|m| (m.ino(), m.len()) == (self.ino, end)),
        }
    }
}

/// Two states a file was left in as one: `b`, the later one, with what only `a` says of the session. The first folder stays
/// (where the session began), and with it the first line; the title, branch and version are the newest there are. It is as new as
/// `b` was, when the file was put back to an older version too, but was at work as long as both. It says more than either file
/// did, so it is no other file's copy.
pub fn then(a: FileState, mut b: FileState) -> FileState {
    b.ctx.newest_ms = b.age().0.or(a.age().0);
    let mut m = a.ctx.meta;
    if !m.cwd.is_empty() {
        (b.ctx.first, b.ctx.oldest_ms) = (a.ctx.first, a.ctx.oldest_ms);
    }
    if b.ctx.session.is_empty() {
        (b.ctx.session, b.ctx.last_session) = (a.ctx.session, a.ctx.last_session); // it was emptied
    }
    m.take(b.ctx.meta);
    b.ctx.meta = m;
    b.ctx.last_ms = b.ctx.last_ms.max(a.ctx.last_ms);
    b.copy_of = None;
    b
}

/// The same for states of two indexes, where only what they say themselves tells which is the later one: it goes on longer.
pub fn both(a: FileState, b: FileState) -> FileState {
    if a.age() > b.age() { then(b, a) } else { then(a, b) }
}

/// Add a state to those of its path: into the one of its session, or beside those of others.
pub fn put(gone: &mut Gone, path: &str, s: FileState, fold: fn(FileState, FileState) -> FileState) {
    let of = gone.entry(path.to_string()).or_default();
    let s = match of.iter().rposition(|a| a.is_one_with(&s, path)) {
        Some(i) => fold(of.remove(i), s),
        None => s,
    };
    of.push(s);
}

/// No file has this path any more. One that may not be looked at is not gone, only closed to us.
pub fn is_gone(path: &str) -> bool {
    fs::metadata(path).is_err_and(|e| !is_there(&e))
}

/// A file that cannot be had for this reason can be there all the same.
pub fn is_there(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    !matches!(e.kind(), NotFound | NotADirectory)
}

/// Does the file have a whole line from this byte on?
pub fn has_more(path: &str, from: u64) -> bool {
    let (Ok(mut f), mut line) = (fs::File::open(path), vec![]) else { return false };
    f.seek(SeekFrom::Start(from)).is_ok() && BufReader::new(f).read_until(b'\n', &mut line).is_ok() && line.ends_with(b"\n")
}

fn hash_at(f: &fs::File, at: u64, len: u64) -> Option<i64> {
    if len > PREFIX {
        return None; // a damaged number
    }
    let mut buf = vec![0u8; len as usize];
    f.read_exact_at(&mut buf, at).ok()?;
    Some(crate::engine::key(&buf))
}

pub fn load(out: &Path) -> HashMap<String, FileState> {
    read(&out.join("_state.tsv")).into_iter().collect()
}

/// out/_gone.tsv, in the same columns: the last state of every file that some run found deleted or rewritten. What it said
/// about its session (folder, title, branch, version) is in no row of the months, so it is kept here. A path can be in both, and
/// here once for each session it has held.
pub fn load_gone(out: &Path) -> Gone {
    let mut m = Gone::new();
    read(&out.join("_gone.tsv")).into_iter().for_each(|(p, s)| m.entry(p).or_default().push(s));
    m
}

/// The state files that are there and cannot be opened, and why.
pub fn unreadable(out: &Path) -> impl Iterator<Item = (std::path::PathBuf, std::io::Error)> {
    ["_state.tsv", "_gone.tsv"].map(|n| out.join(n)).into_iter()
        .filter_map(|p| Some(p.clone()).zip(fs::File::open(p).err().filter(|e| e.kind() != std::io::ErrorKind::NotFound)))
}

/// Before a run writes: such a file would be written anew from nothing, so it is kept under another name.
pub fn keep_unreadable(out: &Path) {
    for (p, why) in unreadable(out) {
        // beside one that was kept before
        let names = std::iter::once(String::new()).chain((2..).map(|n: u32| n.to_string()));
        let bad = names.map(|n| std::path::PathBuf::from(format!("{}.bad{n}", p.display()))).find(|b| fs::symlink_metadata(b).is_err()).expect("a free name");
        eprintln!("run: {} cannot be read: {why}. {}", p.display(), match fs::rename(&p, &bad) {
            Ok(()) => format!("It is now {}, and a new one is made", bad.display()),
            Err(e) => format!("It cannot be moved away either: {e}"),
        });
    }
}

/// The files of a state file, in its order. A line that is damaged is left out, and the others hold: every version writes all of
/// them anew, so one that has not as many columns as most lost a tab or got one, and its values stand in the wrong places.
fn read(p: &Path) -> Vec<(String, FileState)> {
    let (mut m, mut damaged) = (vec![], 0);
    let Ok(all) = fs::read(p) else { return m };
    let lines = || all.split(|&b| b == b'\n');
    let columns = |l: &[u8]| memchr::memchr_iter(b'\t', l).count() + 1;
    let mut widths: HashMap<usize, usize> = HashMap::new();
    lines().filter(|l| !l.is_empty()).for_each(|l| *widths.entry(columns(l)).or_default() += 1);
    // the first line names the columns: it tells which of two is damaged, when there is one more
    let named = lines().next().map_or(0, columns);
    let width = widths.into_iter().max_by_key(|&(w, n)| (n, w == columns(COLUMNS.as_bytes()), w == named)).map_or(0, |x| x.0);
    for l in lines().skip(1).filter(|l| !l.is_empty()) {
        let c: Vec<&str> = std::str::from_utf8(l).unwrap_or("").trim_end_matches('\r').split('\t').collect();
        if c.len() != width || width < 10 {
            damaged += 1;
            continue;
        }
        let num = |i: usize| c[i].parse::<i64>().unwrap_or(0);
        // columns 10-12 (first, chain, copy_of) came with the ledger; an older state has none and is seeded once
        m.push((c[0].to_string(), FileState {
            dev: num(1) as u64, ino: num(2) as u64, size: num(3) as u64,
            ctx: Ctx { offset: num(4) as u64, lines: num(5), session: c[6].to_string(), last_ms: c[7].parse().ok(),
                       first: c.get(10).and_then(|x| x.parse().ok()).unwrap_or(0),
                       chain: c.get(11).and_then(|x| crate::ledger::unhex(x)).unwrap_or_default(),
                       model: c.get(13).map(|x| x.to_string()).unwrap_or_default(),
                       meta: crate::engine::SessMeta {
                           cwd: c.get(14).map(|x| x.to_string()).unwrap_or_default(), title: c.get(15).map(|x| x.to_string()).unwrap_or_default(),
                           branch: c.get(16).map(|x| x.to_string()).unwrap_or_default(), version: c.get(17).map(|x| x.to_string()).unwrap_or_default(),
                           via: c.get(18).map(|x| x.to_string()).unwrap_or_default(), chat: c.get(19).map(|x| x.to_string()).unwrap_or_default(),
                           from_user: c.get(20).map(|x| x.to_string()).unwrap_or_default() },
                       last_session: c.get(22).map(|x| x.to_string()).unwrap_or_default(), newest_ms: c.get(23).and_then(|x| x.parse().ok()),
                       oldest_ms: c.get(24).and_then(|x| x.parse().ok()) },
            prefix_len: num(8) as u64, prefix_hash: num(9), tail_hash: c.get(21).and_then(|x| x.parse().ok()),
            copy_of: c.get(12).filter(|x| !x.is_empty()).map(|x| x.to_string()),
        }));
    }
    if damaged > 0 {
        eprintln!("{} has {damaged} damaged line{}: left out", p.display(), if damaged == 1 { "" } else { "s" });
    }
    m
}

/// After the month files: a run that dies between them and this reads the same lines again, and they fold by their hash.
pub fn save(out: &Path, m: &HashMap<String, FileState>) {
    write(out, "_state.tsv", m.iter().collect());
}

/// A copy that an older version left under a name of its own says only whose lines it begins with: it is of the session of the file
/// that it copies, the one that the ledger named or one with the same lines, as the last state of that says.
pub fn as_its_original(left: &mut Gone, st: &HashMap<String, FileState>) {
    let ask: Vec<(String, usize)> = left.iter().flat_map(|(p, of)| of.iter().enumerate().filter(|x| x.1.asks_whose(p)).map(|x| (p.clone(), x.0))).collect();
    if ask.is_empty() {
        return;
    }
    let says = |p: &str, s: &FileState| (!s.asks_whose(p)).then(|| s.session_of(p).to_string());
    let states = left.iter().flat_map(|(p, of)| of.iter().map(move |s| (p, s))).chain(st).filter(|x| x.1.ctx.first != 0);
    let same: HashMap<_, String> = states.filter_map(|(p, s)| Some(((s.ctx.lines, s.ctx.chain), says(p, s)?))).collect();
    for (p, i) in ask {
        let s = &left[&p][i];
        let of = |o: &String| says(o, st.get(o).or_else(|| left.get(o)?.last())?);
        if let Some(whose) = s.copy_of.as_ref().and_then(of).or_else(|| same.get(&(s.ctx.lines, s.ctx.chain)).cloned()) {
            left.get_mut(&p).expect("a file of these")[i].ctx.last_session = whose;
        }
    }
}

/// Without the copies the ledger recognised whose original, in `st`, or when it is gone in `gone` or in `left` itself, says all that
/// they say: their rows are that file's. (What a path held before the file that is there now is said only while nothing newer is.)
/// One whose path held more of the session before stays: it was put back to this, and this is its end.
pub fn drop_copies(left: &mut Gone, gone: &Gone, st: &HashMap<String, FileState>) {
    let known = |p: &str, s: &FileState| s.copy_of.as_ref().is_some_and(|o| {
        let was = [gone.get(o), left.get(o)].into_iter().flatten().flatten().filter(|_| !st.contains_key(o));
        was.chain(st.get(o)).any(|x| x.covers(o, s, p))
            && !gone.get(p).is_some_and(|of| of.iter().any(|g| g.is_one_with(s, p)))
    });
    let copies: Vec<(String, usize)> = left.iter().flat_map(|(p, of)| of.iter().enumerate().filter(|x| known(p, x.1)).map(|x| (p.clone(), x.0))).collect();
    for (p, i) in copies.into_iter().rev() {
        left.get_mut(&p).expect("a file of these").remove(i);
    }
    left.retain(|_, of| !of.is_empty());
}

/// These files are gone, or their content is; `st` has the others. A file can go twice, and the second time say less than the
/// first: nothing that is known of it is forgotten. `fold`: how the state it was left in before and this one become one.
pub fn keep_gone(out: &Path, mut left: Gone, st: &HashMap<String, FileState>, fold: fn(FileState, FileState) -> FileState) {
    let mut gone = load_gone(out);
    as_its_original(&mut left, st);
    drop_copies(&mut left, &gone, st);
    if left.is_empty() {
        return;
    }
    for (p, of) in left {
        of.into_iter().for_each(|s| put(&mut gone, &p, s, fold));
    }
    write(out, "_gone.tsv", gone.iter().flat_map(|(p, of)| of.iter().map(move |s| (p, s))).collect());
}

/// A new one goes to the end: relic5 and older versions read them by their place.
const COLUMNS: &str = "path\tdev\tino\tsize\toffset\tlines\tsession\tlast_ms\tprefix_len\tprefix_hash\tfirst\tchain\tcopy_of\tmodel\tcwd\ttitle\t\
                       branch\tversion\tvia\tchat\tfrom_user\ttail_hash\tlast_session\tnewest_ms\toldest_ms";

fn write(out: &Path, name: &str, mut files: Vec<(&String, &FileState)>) {
    let tmp = crate::parse::Scratch(out.join(format!("{name}.part")));
    let stop = |e: std::io::Error| -> ! { panic!("cannot write {}: {e}. It is as it was: give the same command again", out.join(name).display()) };
    let mut w = std::io::BufWriter::new(fs::File::create(&tmp.0).unwrap_or_else(|e| stop(e)));
    writeln!(w, "{COLUMNS}").unwrap_or_else(|e| stop(e));
    files.sort_by_key(|x| x.0); // stable: the states of one path stay in their order
    for (k, s) in files {
        let num = |x: Option<i64>| x.map(|x| x.to_string()).unwrap_or_default();
        writeln!(w, "{k}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", s.dev, s.ino, s.size, s.ctx.offset, s.ctx.lines,
                 tsv(&s.ctx.session), num(s.ctx.last_ms), s.prefix_len, s.prefix_hash, s.ctx.first,
                 crate::ledger::hex(&s.ctx.chain), s.copy_of.as_deref().unwrap_or(""), tsv(&s.ctx.model),
                 tsv(&s.ctx.meta.cwd), tsv(&s.ctx.meta.title), tsv(&s.ctx.meta.branch), tsv(&s.ctx.meta.version),
                 tsv(&s.ctx.meta.via), tsv(&s.ctx.meta.chat), tsv(&s.ctx.meta.from_user), num(s.tail_hash),
                 tsv(&s.ctx.last_session), num(s.ctx.newest_ms), num(s.ctx.oldest_ms)).unwrap_or_else(|e| stop(e));
    }
    // on disk before the rename, so a power cut can never leave a state that points past what was written
    w.into_inner().map_err(|e| e.into_error()).and_then(|f| f.sync_all()).and_then(|_| fs::rename(&tmp.0, out.join(name))).unwrap_or_else(|e| stop(e));
}

/// A value for a state column: tab and line breaks become spaces (a title can hold any text).
fn tsv(s: &str) -> String {
    s.chars().map(|c| if matches!(c, '\t' | '\n' | '\r') { ' ' } else { c }).collect()
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "state_whose_tests.rs"]
mod whose_tests;
