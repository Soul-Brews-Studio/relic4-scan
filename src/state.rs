//! out/_state.tsv: where every file was left, so the next run reads only what is new.
//!
//!   new        not in the state                       -> parse from 0
//!   grown      same inode, size > offset, same prefix -> parse from offset with the saved ctx
//!   rewritten  other inode, size < offset, or the   (st_dev is not compared: it moves across macOS reboots, #93)
//!              first bytes changed                    -> parse from 0 again (old rows stay: truth is append-only; the
//!                                                        old state goes to _gone.tsv)
//!   unchanged  size == offset                         -> nothing read
//!   gone       in the state, not on disk              -> moved to _gone.tsv (its rows and its session stay, #146)
//! The prefix check reads at most 4 KB, and only for files whose size changed.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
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
    /// a copy the ledger recognised (same lines as a version read elsewhere): that file's path; its rows are there
    pub copy_of: Option<String>,
}

pub fn prefix_hash(path: &str, len: u64) -> Option<i64> {
    let mut buf = vec![0u8; len as usize];
    let mut f = fs::File::open(path).ok()?;
    f.read_exact(&mut buf).ok()?;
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
            prefix_len: num(8) as u64, prefix_hash: num(9),
            copy_of: c.get(12).filter(|x| !x.is_empty()).map(|x| x.to_string()),
        });
    }
    m
}

/// The state is written LAST: a crash re-reads, h folds it.
pub fn save(out: &Path, m: &HashMap<String, FileState>) {
    write(out, "_state.tsv", m);
}

/// These files are gone, or their content is. A copy the ledger recognised is not kept: its rows are those of the file it copies.
pub fn keep_gone(out: &Path, left: HashMap<String, FileState>) {
    let mut gone = load_gone(out);
    let n = left.into_iter().filter(|(_, s)| s.copy_of.is_none()).map(|(p, s)| gone.insert(p, s)).count();
    if n > 0 {
        write(out, "_gone.tsv", &gone);
    }
}

fn write(out: &Path, name: &str, m: &HashMap<String, FileState>) {
    let tmp = out.join(format!("{name}.part"));
    let mut w = std::io::BufWriter::new(fs::File::create(&tmp).unwrap());
    writeln!(w, "path\tdev\tino\tsize\toffset\tlines\tsession\tlast_ms\tprefix_len\tprefix_hash\tfirst\tchain\tcopy_of\tmodel\tcwd\ttitle\tbranch\tversion\tvia\tchat\tfrom_user").unwrap();
    let mut keys: Vec<&String> = m.keys().collect();
    keys.sort();
    for k in keys {
        let s = &m[k];
        writeln!(w, "{k}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", s.dev, s.ino, s.size, s.ctx.offset, s.ctx.lines,
                 s.ctx.session, s.ctx.last_ms.map(|x| x.to_string()).unwrap_or_default(), s.prefix_len, s.prefix_hash, s.ctx.first,
                 crate::ledger::hex(&s.ctx.chain), s.copy_of.as_deref().unwrap_or(""), s.ctx.model,
                 tsv(&s.ctx.meta.cwd), tsv(&s.ctx.meta.title), tsv(&s.ctx.meta.branch), tsv(&s.ctx.meta.version),
                 tsv(&s.ctx.meta.via), tsv(&s.ctx.meta.chat), tsv(&s.ctx.meta.from_user)).unwrap();
    }
    // on disk before the rename, so a power cut can never leave a state that points past what was written
    w.into_inner().unwrap().sync_all().unwrap();
    fs::rename(tmp, out.join(name)).unwrap();
}

/// A value for a state column: tab and line breaks become spaces (a title can hold any text).
fn tsv(s: &str) -> String {
    s.chars().map(|c| if matches!(c, '\t' | '\n' | '\r') { ' ' } else { c }).collect()
}
