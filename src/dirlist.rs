//! A folder's entries with their type, size and mtime. On macOS in one call (getattrlistbulk): a stat per file is what a
//! walk over more files than the kernel keeps vnodes for (kern.maxvnodes, 250k on a 16 GB Mac) waits for, on every run,
//! changed or not (#97). Elsewhere, and where that call fails, read_dir and a stat per file.

use std::ffi::OsString;
use std::path::Path;
use std::time::UNIX_EPOCH;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    /// a link, a socket, …: listed, never followed
    Other,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: OsString,
    pub kind: Kind,
    /// of a file; 0 for anything else
    pub size: u64,
    pub mtime_ms: i64,
}

/// The entries of a folder, in no order; none when it cannot be read.
pub fn list(dir: &Path) -> Vec<Entry> {
    #[cfg(target_os = "macos")]
    if let Some(v) = bulk(dir) {
        return v;
    }
    plain(dir)
}

fn plain(dir: &Path) -> Vec<Entry> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| {
        let t = e.file_type().ok()?;
        let kind = if t.is_dir() { Kind::Dir } else if t.is_file() { Kind::File } else { Kind::Other };
        let (mut size, mut mtime_ms) = (0, 0);
        if kind == Kind::File {
            let m = e.metadata().ok()?;
            size = m.len();
            mtime_ms = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64);
        }
        Some(Entry { name: e.file_name(), kind, size, mtime_ms })
    }).collect()
}

/// None when the folder cannot be opened, the call fails or an entry comes without what was asked for.
#[cfg(target_os = "macos")]
fn bulk(dir: &Path) -> Option<Vec<Entry>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStringExt;
    // sys/attr.h; an entry's attributes come in this order, after its length and the set of those returned
    const RETURNED: u32 = 0x8000_0000;
    const NAME: u32 = 0x1;
    const OBJTYPE: u32 = 0x8;
    const MODTIME: u32 = 0x400;
    const DATALENGTH: u32 = 0x200;
    const VREG: u32 = 1;
    const VDIR: u32 = 2;
    let f = std::fs::File::open(dir).ok()?;
    let mut want: libc::attrlist = unsafe { std::mem::zeroed() };
    want.bitmapcount = 5;
    want.commonattr = RETURNED | NAME | OBJTYPE | MODTIME;
    want.fileattr = DATALENGTH;
    let mut buf = vec![0u8; 128 << 10];
    let mut out = vec![];
    loop {
        // SAFETY: the kernel writes at most buf.len() bytes into buf and reads `want`; both outlive the call
        let n = unsafe { libc::getattrlistbulk(f.as_raw_fd(), (&raw mut want).cast(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n <= 0 {
            return (n == 0).then_some(out);
        }
        let mut rest = &buf[..];
        for _ in 0..n {
            let u32_at = |o: usize| Some(u32::from_ne_bytes(rest.get(o..o + 4)?.try_into().ok()?));
            let i64_at = |o: usize| Some(i64::from_ne_bytes(rest.get(o..o + 8)?.try_into().ok()?));
            let len = u32_at(0)? as usize;
            let (common, file) = (u32_at(4)?, u32_at(16)?);
            if common & (NAME | OBJTYPE | MODTIME) != NAME | OBJTYPE | MODTIME {
                return None; // an entry the kernel could not read: let plain() decide
            }
            // name: its offset from here and its length with the final NUL
            let at = 24 + u32_at(24)? as usize;
            let name = rest.get(at..at + (u32_at(28)? as usize).checked_sub(1)?)?.to_vec();
            let kind = match u32_at(32)? { VREG => Kind::File, VDIR => Kind::Dir, _ => Kind::Other };
            let (mut size, mut mtime_ms) = (0, 0);
            if kind == Kind::File {
                if file & DATALENGTH == 0 {
                    return None;
                }
                (mtime_ms, size) = ((i64_at(36)? * 1000 + i64_at(44)? / 1_000_000).max(0), i64_at(52)? as u64);
            }
            out.push(Entry { name: OsString::from_vec(name), kind, size, mtime_ms });
            rest = rest.get(len..)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listing_says_what_a_stat_per_file_says() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-dirlist", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("a folder")).unwrap();
        // more names than one call returns, of every length, some not ASCII
        for i in 0..3000usize {
            std::fs::write(d.join(format!("{i}-ψ{}", "n".repeat(i % 200))), vec![b'x'; i % 97]).unwrap();
        }
        let old = std::fs::File::create(d.join("old")).unwrap();
        old.set_modified(UNIX_EPOCH + std::time::Duration::from_millis(1_234_567_891_234)).unwrap();
        let before = std::fs::File::create(d.join("before 1970")).unwrap();
        before.set_modified(UNIX_EPOCH - std::time::Duration::from_millis(1500)).unwrap();
        std::os::unix::fs::symlink(d.join("old"), d.join("link")).unwrap();
        std::os::unix::fs::symlink("/nowhere", d.join("dead")).unwrap();
        let sorted = |mut v: Vec<Entry>| { v.sort_by(|a, b| a.name.cmp(&b.name)); v };
        let (got, want) = (sorted(list(&d)), sorted(plain(&d)));
        assert_eq!(want.len(), 3005);
        assert_eq!(got, want);
        #[cfg(target_os = "macos")]
        assert_eq!(sorted(bulk(&d).expect("the bulk call works here")), want);
        assert!(want.iter().any(|e| e.name == "old" && e.mtime_ms == 1_234_567_891_234));
        assert_eq!(list(&d.join("not there")), vec![]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
