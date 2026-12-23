//! ψ vaults: every oracle's `ψ` folder the scan walked past, real or a link, with its notes -> OUT/meta/vaults.json
//! (one line per vault) and OUT/meta/vaults/<id>.json (that vault's notes, read by the page when the vault is opened).
//!
//! A vault is listed once, by its real path; the `ψ` links that reach it are its `links` (a code repo whose memory lives
//! in another oracle's vault). A vault in a git worktree (its repo's `.git` is a file) is a `worktree` copy of the main
//! checkout, named as its `origin`; the page hides those copies unless asked.
//!
//! A vault's id is a number made from its path, so it stays the same whatever happens to the other vaults: the notes that
//! relic-extract cuts carry it, and relic5 looks it up long after (#153).
//!
//! A note is a markdown file under the vault: its path inside it, its section (the first two folders: "memory/learnings",
//! "inbox"), its title (the first `# ` heading in the first 4 KB, else the file name), size and mtime. A folder inside the
//! vault that is a git repository of its own (a cloned repo kept for study) is not the vault's writing and is skipped,
//! like .git and node_modules. A title is read again only when the note changed since the last run.
//!
//! Every run lists every folder of every vault with each file's size and mtime (a note edited in place does not touch its
//! folder's mtime), in one parallel walk (dirlist.rs). What it finds is hashed per vault (`sig`); a vault whose sig its notes file already carries is not
//! read or written again, and vaults.json is written only when something in it changed (#97).
//!
//! Plain JSON on purpose: the page reads it, and so can jq, DuckDB or any script, with nothing to install.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};

use serde::Serialize;

use crate::dirlist::Kind;

/// One note: (path inside the vault, section, title, bytes, mtime ms).
pub type Note = (String, String, String, u64, i64);

#[derive(Serialize, Default)]
pub struct Vault {
    /// made from `path`, see [`id_of`]
    pub id: u64,
    /// the folder holding the vault (an oracle or repo name)
    pub name: String,
    /// the vault as the walk met it
    pub path: String,
    /// "own" (a repo's own vault), "worktree" (a git worktree's copy of one) or "plain" (not in a git repo)
    pub kind: String,
    /// a worktree copy: the main checkout it was made from
    pub origin: String,
    /// `ψ` links elsewhere that reach this vault
    pub links: Vec<String>,
    pub files: u64,
    pub bytes: u64,
    pub notes: u64,
    pub newest_ms: i64,
    /// notes per section
    pub sections: BTreeMap<String, u64>,
    /// nested git repositories skipped inside it
    pub skipped_repos: u64,
    /// hash of the vault's kind and its notes' paths, sizes and mtimes: equal sigs, equal vaults/<id>.json
    pub sig: String,
}

pub struct Summary {
    pub vaults: usize,
    pub worktrees: usize,
    pub notes: u64,
    pub bytes: u64,
}

const SKIP: [&str; 4] = [".git", "node_modules", ".obsidian", ".trash"];

/// The section of a note: its first two folders inside the vault ("memory/learnings"), one when there is only one,
/// "(top)" for a note in the vault's own folder.
pub fn section(rel: &str) -> String {
    let dirs: Vec<&str> = rel.split('/').collect();
    match dirs.len() {
        0 | 1 => "(top)".into(),
        2 => dirs[0].into(),
        _ => format!("{}/{}", dirs[0], dirs[1]),
    }
}

/// The first `# ` heading in the first 4 KB (after any front matter), else the file name without `.md`.
pub fn title(path: &Path) -> String {
    let mut buf = vec![0u8; 4096];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut buf)).unwrap_or(0);
    let text = String::from_utf8_lossy(&buf[..n]);
    for line in text.lines() {
        if let Some(h) = line.strip_prefix("# ") {
            let h = h.trim();
            if !h.is_empty() {
                return h.chars().take(160).collect();
            }
        }
    }
    stem(path)
}
fn stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

/// own / worktree (with the main checkout) / plain, from the `.git` beside the vault.
fn kind_of(vault: &Path) -> (&'static str, String) {
    let Some(repo) = vault.parent() else { return ("plain", String::new()) };
    let git = repo.join(".git");
    match std::fs::symlink_metadata(&git) {
        Ok(m) if m.is_dir() => ("own", String::new()),
        Ok(m) if m.is_file() => {
            // "gitdir: /path/main/.git/worktrees/<name>" -> /path/main
            let t = std::fs::read_to_string(&git).unwrap_or_default();
            let main = t.trim().strip_prefix("gitdir:").map(str::trim).and_then(|g| g.split("/.git/").next()).unwrap_or("").to_string();
            ("worktree", main)
        }
        _ => ("plain", String::new()),
    }
}

/// A note as the walk met it: (path inside the vault, bytes, mtime ms).
type Seen = (String, u64, i64);

/// A vault's id: 48 bits of its path's hash, so that a page can keep it as a number.
fn id_of(path: &str) -> u64 {
    let h = blake2b_simd::Params::new().hash_length(8).hash(path.as_bytes());
    u64::from_le_bytes(h.as_bytes().try_into().unwrap()) >> 16
}

/// What the walk counts in one vault.
#[derive(Default)]
struct Tally {
    files: AtomicU64,
    bytes: AtomicU64,
    skipped: AtomicU64,
    notes: Mutex<Vec<Seen>>,
}

/// Every file of every vault, each vault a root of one parallel walk: a walk per vault left the biggest one (182,709
/// files on an M5 Mac) to a single thread. The tallies in the order of `reals`.
fn walk(reals: &[PathBuf], threads: usize) -> Vec<Tally> {
    let tallies: Vec<Tally> = reals.iter().map(|_| Tally::default()).collect();
    // folders still to list, each with its vault, and how many are listed or waiting: at 0 the walk is over
    let todo = Mutex::new((reals.iter().cloned().zip(0..).collect::<Vec<(PathBuf, usize)>>(), reals.len()));
    let more = Condvar::new();
    let n = if threads == 0 { std::thread::available_parallelism().map(|x| x.get()).unwrap_or(8) } else { threads };
    std::thread::scope(|sc| {
        for _ in 0..n {
            sc.spawn(|| loop {
                let next = more.wait_while(todo.lock().unwrap(), |q| q.0.is_empty() && q.1 > 0).unwrap().0.pop();
                let Some((dir, i)) = next else { break };
                let sub = folder(&dir, &reals[i], &tallies[i]);
                let mut q = todo.lock().unwrap();
                q.1 = q.1 + sub.len() - 1;
                q.0.extend(sub.into_iter().map(|d| (d, i)));
                drop(q);
                more.notify_all();
            });
        }
    });
    tallies
}

/// Count one folder's files into its vault's tally; the folders in it still to walk.
fn folder(dir: &Path, real: &Path, t: &Tally) -> Vec<PathBuf> {
    let entries = crate::dirlist::list(dir);
    // a cloned repository kept inside the vault: its README and docs are not the vault's notes
    if dir != real && entries.iter().any(|e| e.name == ".git" && (e.kind != Kind::Other || dir.join(".git").exists())) {
        t.skipped.fetch_add(1, Relaxed);
        return vec![];
    }
    let (mut sub, mut notes, mut files, mut bytes) = (vec![], vec![], 0, 0);
    for e in entries.into_iter().filter(|e| !SKIP.iter().any(|s| e.name == *s)) {
        match e.kind {
            Kind::Dir => sub.push(dir.join(e.name)),
            Kind::File => {
                files += 1;
                bytes += e.size;
                if Path::new(&e.name).extension().is_some_and(|x| x == "md" || x == "markdown") {
                    let rel = dir.join(e.name).strip_prefix(real).map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                    notes.push((rel, e.size, e.mtime_ms));
                }
            }
            Kind::Other => {}
        }
    }
    t.files.fetch_add(files, Relaxed);
    t.bytes.fetch_add(bytes, Relaxed);
    t.notes.lock().unwrap().append(&mut notes);
    sub
}

/// A vault's line in vaults.json, and its notes, newest first (what the page shows when it is opened).
fn vault_of(shown: &Path, links: &[String], t: Tally) -> (Vault, Vec<Seen>) {
    let (kind, origin) = kind_of(shown);
    let mut notes = t.notes.into_inner().unwrap();
    notes.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    let path = shown.display().to_string();
    let mut v = Vault {
        id: id_of(&path),
        name: shown.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        path,
        kind: kind.into(),
        origin,
        links: links.to_vec(),
        files: t.files.into_inner(),
        bytes: t.bytes.into_inner(),
        notes: notes.len() as u64,
        newest_ms: notes.first().map_or(0, |n| n.2.max(0)),
        skipped_repos: t.skipped.into_inner(),
        ..Default::default()
    };
    v.links.sort();
    let mut h = blake2b_simd::Params::new().hash_length(16).to_state();
    h.update(SIG_VERSION).update(kind.as_bytes());
    for (rel, size, mtime) in &notes {
        *v.sections.entry(section(rel)).or_default() += 1;
        h.update(&(rel.len() as u64).to_le_bytes()).update(rel.as_bytes()).update(&size.to_le_bytes()).update(&mtime.to_le_bytes());
    }
    v.sig = h.finalize().to_hex().to_string();
    (v, notes)
}

/// Change it when title(), section() or the shape of vaults/<id>.json changes: every vault is then written again.
const SIG_VERSION: &[u8] = b"1";

/// The end of a vault's notes file. A run stopped between two writes can leave a file that vaults.json does not
/// describe, so whether a file is current is read from the file itself.
fn tail(v: &Vault) -> String {
    format!("],\"path\":{},\"sig\":\"{}\"}}", serde_json::json!(v.path), v.sig)
}

fn ends_with(p: &Path, tail: &str) -> bool {
    use std::io::{Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    let mut end = Vec::new();
    f.seek(SeekFrom::End(-(tail.len() as i64))).is_ok() && f.read_to_end(&mut end).is_ok() && end == tail.as_bytes()
}

/// The notes file of a vault, with every title: kept from `old`, this vault's file of the last run, where the note is
/// unchanged, else read from the note.
fn notes_json(v: &Vault, real: &Path, notes: Vec<Seen>, old: Option<&Path>) -> String {
    let old: serde_json::Value = old.and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let items = old["items"].as_array().filter(|_| old["path"] == v.path.as_str());
    let titles: HashMap<&str, (u64, i64, &str)> = items.into_iter().flatten()
        .filter_map(|n| Some((n[0].as_str()?, (n[3].as_u64()?, n[4].as_i64()?, n[2].as_str()?)))).collect();
    let items: Vec<Note> = notes.into_iter().map(|(rel, size, mtime)| {
        // a worktree copy shows file names only; a note unchanged since the last run keeps its title
        let t = match titles.get(rel.as_str()) {
            Some((s, m, t)) if *s == size && *m == mtime => t.to_string(),
            _ if v.kind == "worktree" => stem(&real.join(&rel)),
            _ => title(&real.join(&rel)),
        };
        (rel.clone(), section(&rel), t, size, mtime)
    }).collect();
    let items = serde_json::json!(items).to_string();
    format!("{{\"items\":{}{}", &items[..items.len() - 1], tail(v))
}

/// `f` of every item, on `threads` threads; the results in the order of `items`.
fn each<I: Send, T: Send>(items: Vec<I>, threads: usize, f: impl Fn(I) -> T + Sync) -> Vec<T> {
    let n = if threads == 0 { std::thread::available_parallelism().map(|x| x.get()).unwrap_or(8) } else { threads }.min(items.len());
    let out: Mutex<Vec<(usize, T)>> = Mutex::new(Vec::with_capacity(items.len()));
    let next = Mutex::new(items.into_iter().enumerate());
    std::thread::scope(|sc| {
        for _ in 0..n {
            sc.spawn(|| loop {
                let Some((i, x)) = next.lock().unwrap().next() else { break };
                let r = f(x);
                out.lock().unwrap().push((i, r));
            });
        }
    });
    let mut v = out.into_inner().unwrap();
    v.sort_by_key(|x| x.0);
    v.into_iter().map(|x| x.1).collect()
}

/// Read every vault the walk found (each real folder once) and bring OUT/meta/vaults.json and OUT/meta/vaults/<id>.json
/// up to date, writing only the files that change.
pub fn index(found: Vec<PathBuf>, out: &Path, threads: usize) -> Summary {
    // real path -> (the path to show: the vault itself as the walk met it, and the ψ links that reach it). A link is a
    // `ψ` that is itself a symlink; a path that only passes through one (/var on macOS is /private/var) is not.
    let mut by_real: BTreeMap<PathBuf, (Option<PathBuf>, Vec<String>)> = BTreeMap::new();
    for p in found {
        let Ok(real) = std::fs::canonicalize(&p) else { continue }; // a dead link
        if !real.is_dir() {
            continue;
        }
        let e = by_real.entry(real.clone()).or_default();
        if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
            e.1.push(p.display().to_string());
        } else if e.0.is_none() {
            e.0 = Some(p);
        }
    }
    let (reals, shown): (Vec<PathBuf>, Vec<(PathBuf, Vec<String>)>) =
        by_real.into_iter().map(|(real, (shown, links))| (real.clone(), (shown.unwrap_or(real), links))).unzip();
    let dir = out.join("meta");
    let tallies = walk(&reals, threads);
    let mut vaults: Vec<(Vault, PathBuf, Vec<Seen>)> = reals.into_iter().zip(shown).zip(tallies).map(|((real, (shown, links)), t)| {
        let (v, notes) = vault_of(&shown, &links, t);
        (v, real, notes)
    }).collect();
    // a repo's own vaults first, then plain folders, then worktree copies; most notes first within each
    let rank = |k: &str| match k { "own" => 0, "plain" => 1, _ => 2 };
    vaults.sort_by(|(a, ..), (b, ..)| rank(&a.kind).cmp(&rank(&b.kind)).then(b.notes.cmp(&a.notes)).then_with(|| a.path.cmp(&b.path)));
    let own: Vec<&Vault> = vaults.iter().map(|x| &x.0).filter(|v| v.kind != "worktree").collect();
    let s = Summary { vaults: own.len(), worktrees: vaults.len() - own.len(), notes: own.iter().map(|v| v.notes).sum(), bytes: own.iter().map(|v| v.bytes).sum() };
    let last: serde_json::Value = std::fs::read_to_string(dir.join("vaults.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let last_id: HashMap<&str, u64> = last["vaults"].as_array().into_iter().flatten().filter_map(|v| Some((v["path"].as_str()?, v["id"].as_u64()?))).collect();
    // the notes, one file per vault: each written to a temp file and renamed over the old one, so a reader sees a whole file, never half
    // (the files of vaults that are gone are removed afterwards, the folder is never emptied). Every body is made before
    // the first is written: an index older than #153 has other ids, and a vault takes its notes from its old file.
    let vd = dir.join("vaults");
    let _ = crate::make_dir(out, "meta/vaults");
    let made: Vec<(Vault, Option<Vec<u8>>)> = each(vaults, threads, |(v, real, notes)| {
        let end = tail(&v);
        if ends_with(&vd.join(format!("{}.json", v.id)), &end) {
            return (v, None);
        }
        let old = last_id.get(v.path.as_str()).map(|i| vd.join(format!("{i}.json")));
        let body = match old.as_deref().filter(|p| ends_with(p, &end)).and_then(|p| std::fs::read(p).ok()) {
            Some(b) => b,
            None => notes_json(&v, &real, notes, old.as_deref()).into_bytes(),
        };
        (v, Some(body))
    });
    // first the notes, then the list that names them, and only then goes what no list names any more: a run that ends in
    // between, or a disk that is full, leaves the notes the last list names
    let vaults = serde_json::json!(made.iter().map(|x| &x.0).collect::<Vec<_>>());
    let wrote = made.iter().filter_map(|(v, body)| Some((v.id, body.as_ref()?))).try_for_each(|(id, b)| write_atomic(&vd.join(format!("{id}.json")), b));
    if let Err(e) = wrote.and_then(|_| if last["vaults"] == vaults { Ok(()) } else {
        let body = serde_json::json!({ "built_ms": chrono::Utc::now().timestamp_millis(), "vaults": vaults }); // when they last changed
        write_atomic(&dir.join("vaults.json"), body.to_string().as_bytes())
    }) {
        eprintln!("vaults: cannot write their notes: {e} (the list stays as it was; the next run tries again)");
        return s;
    }
    let files: HashSet<String> = made.iter().map(|(v, _)| format!("{}.json", v.id)).collect();
    for e in std::fs::read_dir(&vd).into_iter().flatten().flatten() {
        if !files.contains(e.file_name().to_string_lossy().as_ref()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    s
}

/// Write a file so a reader sees the old one or the new one, never half: a temp file beside it, then `rename`.
pub fn write_atomic(p: &Path, body: &[u8]) -> std::io::Result<()> {
    let mut tmp = p.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = std::path::PathBuf::from(tmp);
    let r = std::fs::write(&tmp, body).and_then(|_| std::fs::rename(&tmp, p));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// The vaults in OUT/meta/vaults.json: their paths and links (what /api/reveal may open).
pub fn known(out: &Path) -> Vec<String> {
    let Ok(t) = std::fs::read_to_string(out.join("meta").join("vaults.json")) else { return vec![] };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) else { return vec![] };
    v["vaults"].as_array().into_iter().flatten().flat_map(|x| {
        std::iter::once(x["path"].as_str().map(str::to_string)).chain(x["links"].as_array().into_iter().flatten().map(|l| l.as_str().map(str::to_string)))
    }).flatten().collect()
}

/// What /api/reveal may open in a vault: the vault itself, or a path inside it (by its path or a link), that exists.
pub fn reveal_target(out: &Path, p: &str) -> Option<(String, bool)> {
    let p = p.trim_end_matches('/');
    if p.is_empty() || p.contains("/../") || p.ends_with("/..") {
        return None;
    }
    let inside = known(out).iter().any(|v| p == v || p.starts_with(&format!("{v}/")));
    let md = std::fs::metadata(p).ok()?;
    inside.then(|| (p.to_string(), md.is_file()))
}

/// The biggest note /api/note returns (a longer one is cut there, and says so).
pub const NOTE_MAX: usize = 2_000_000;

/// A note's text, for the page's reader: only a markdown file inside a listed vault; anything else is None.
pub fn note_text(out: &Path, p: &str) -> Option<String> {
    let (path, file) = reveal_target(out, p)?;
    let md = Path::new(&path).extension().is_some_and(|x| x == "md" || x == "markdown");
    if !file || !md {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(&path).ok()?.take(NOTE_MAX as u64 + 1).read_to_end(&mut buf).ok()?;
    let cut = buf.len() > NOTE_MAX;
    buf.truncate(NOTE_MAX);
    let mut t = String::from_utf8_lossy(&buf).into_owned();
    if cut {
        t.push_str("\n\n---\n\n*(cut at 2 MB: open the file to read the rest)*\n");
    }
    Some(t)
}

/// OUT/meta/vaults/<id>.json, for /vaults/<id>.json (the id is digits only).
pub fn notes_file(out: &Path, id: &str) -> Option<PathBuf> {
    (!id.is_empty() && id.len() < 18 && id.bytes().all(|b| b.is_ascii_digit())).then(|| out.join("meta").join("vaults").join(format!("{id}.json")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_replaced_whole_and_leaves_no_temp_file() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-atomic", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("vaults.json");
        write_atomic(&p, b"old").unwrap();
        write_atomic(&p, b"new and longer").unwrap();
        assert!(write_atomic(&d.join("no/such/folder.json"), b"x").is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new and longer");
        let names: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["vaults.json".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_a_vault_its_link_and_a_worktree_copy() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-vault", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let repo = d.join("neo-oracle");
        let v = repo.join("ψ");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(v.join("memory/learnings")).unwrap();
        std::fs::write(v.join("memory/learnings/a.md"), "---\nx: 1\n---\n# Lesson one\nbody").unwrap();
        std::fs::write(v.join("inbox.md"), "no heading").unwrap();
        std::fs::write(v.join("memory/data.jsonl"), "{}").unwrap();
        // a cloned repo kept in the vault: skipped
        std::fs::create_dir_all(v.join("learn/org/tool/.git")).unwrap();
        std::fs::write(v.join("learn/org/tool/README.md"), "# Tool").unwrap();
        // a repo whose memory is the same vault, through a link
        std::fs::create_dir_all(d.join("tool")).unwrap();
        std::os::unix::fs::symlink(&v, d.join("tool").join("ψ")).unwrap();
        // a git worktree of neo-oracle with its own copy of the vault
        let wt = d.join("wt").join("neo-x");
        std::fs::create_dir_all(wt.join("ψ")).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}/.git/worktrees/neo-x\n", repo.display())).unwrap();
        std::fs::write(wt.join("ψ/note.md"), "# Copy").unwrap();
        let out = d.join("out");
        std::fs::create_dir(&out).unwrap();
        let s = index(vec![v.clone(), d.join("tool").join("ψ"), wt.join("ψ")], &out, 2);
        assert_eq!((s.vaults, s.worktrees, s.notes), (1, 1, 2), "one vault, one worktree copy; the clone's README is not a note");
        let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("meta/vaults.json")).unwrap()).unwrap();
        let x = &j["vaults"][0];
        let id = id_of(&v.display().to_string());
        assert_eq!((x["name"].as_str(), x["kind"].as_str(), x["id"].as_u64()), (Some("neo-oracle"), Some("own"), Some(id)));
        assert_eq!(x["path"], v.display().to_string(), "shown as the walk met it");
        assert_eq!(x["links"], serde_json::json!([d.join("tool").join("ψ").display().to_string()]), "only the ψ that is a link");
        assert_eq!((x["files"].as_u64(), x["skipped_repos"].as_u64()), (Some(3), Some(1)));
        assert_eq!(x["sections"]["memory/learnings"], 1);
        assert!(x.get("items").is_none(), "the notes live in vaults/<id>.json");
        let w = &j["vaults"][1];
        assert_eq!((w["kind"].as_str(), w["origin"].as_str()), (Some("worktree"), Some(repo.display().to_string().as_str())));
        let notes: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(notes_file(&out, &id.to_string()).unwrap()).unwrap()).unwrap();
        let titles: Vec<&str> = notes["items"].as_array().unwrap().iter().map(|i| i[2].as_str().unwrap()).collect();
        assert!(titles.contains(&"Lesson one") && titles.contains(&"inbox"), "{titles:?}");
        // a second run keeps a title without opening the note again
        std::fs::write(v.join("memory/learnings/a.md"), "# Lesson one\nbody!").unwrap();
        index(vec![v.clone()], &out, 2);
        let notes: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(notes_file(&out, &id.to_string()).unwrap()).unwrap()).unwrap();
        assert!(notes["items"].as_array().unwrap().iter().any(|i| i[2] == "Lesson one"));
        let note = v.join("memory/learnings/a.md").display().to_string();
        assert_eq!(reveal_target(&out, &note), Some((note.clone(), true)));
        assert!(reveal_target(&out, &d.join("tool").join("ψ").join("inbox.md").display().to_string()).is_none(), "the link is gone from this run");
        assert!(reveal_target(&out, &d.display().to_string()).is_none(), "outside every vault");
        assert!(reveal_target(&out, &format!("{}/../x", v.display())).is_none());
        assert!(notes_file(&out, "../x").is_none() && notes_file(&out, "").is_none());
        assert!(note_text(&out, &note).is_some_and(|t| t.starts_with("# Lesson one")));
        assert!(note_text(&out, &v.join("memory/data.jsonl").display().to_string()).is_none(), "markdown only");
        assert!(note_text(&out, "/etc/hosts").is_none(), "only inside a vault");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// After any change, the files are what a build from nothing makes; without one, nothing is written (#97).
    #[test]
    fn an_update_ends_where_a_fresh_build_does() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-vault-update", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let put = |rel: &str, text: &str| {
            let p = d.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        for (r, n) in [("a", 4), ("b", 3), ("c", 2)] {
            std::fs::create_dir_all(d.join(r).join(".git")).unwrap();
            (0..n).for_each(|i| put(&format!("{r}/ψ/memory/n{i}.md"), &format!("# {r} {i}\n")));
        }
        put("b/ψ/learn/tool/.git/x", "");
        put("b/ψ/data.bin", "123");
        put("w/ψ/n.md", "# shown by its file name");
        put("w/.git", &format!("gitdir: {}/a/.git/worktrees/w\n", d.display()));
        std::fs::create_dir_all(d.join("empty/ψ")).unwrap();
        let out = d.join("out");
        std::fs::create_dir(&out).unwrap();
        let found = || -> Vec<PathBuf> { ["a", "b", "c", "w", "empty", "z"].iter().map(|r| d.join(r).join("ψ")).filter(|p| p.exists()).collect() };
        // every file under meta, with its inode: a file written again is a new inode
        let files = |o: &Path| -> BTreeMap<String, (serde_json::Value, u64)> {
            use std::os::unix::fs::MetadataExt;
            ["meta", "meta/vaults"].iter().flat_map(|s| std::fs::read_dir(o.join(s)).unwrap().flatten()).filter(|e| e.path().is_file()).map(|e| {
                let mut j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap();
                j.as_object_mut().unwrap().remove("built_ms");
                (e.path().strip_prefix(o).unwrap().display().to_string(), (j, e.metadata().unwrap().ino()))
            }).collect()
        };
        // one update, the names of the files it wrote, and the same content as a build from nothing
        let update = |what: &str| -> Vec<String> {
            let before = if out.join("meta").exists() { files(&out) } else { BTreeMap::new() };
            index(found(), &out, 3);
            let after = files(&out);
            let fresh = d.join("fresh");
            let _ = std::fs::remove_dir_all(&fresh);
            std::fs::create_dir_all(&fresh).unwrap();
            index(found(), &fresh, 1);
            let content = |m: &BTreeMap<String, (serde_json::Value, u64)>| m.iter().map(|(k, v)| (k.clone(), v.0.clone())).collect::<Vec<_>>();
            assert_eq!(content(&after), content(&files(&fresh)), "{what}");
            after.iter().filter(|(k, v)| before.get(*k).map(|b| b.1) != Some(v.1)).map(|(k, _)| k.trim_start_matches("meta/").to_string()).collect()
        };
        // the notes file of the vault in a repo; vaults.json and the files of some repos, in the order `update` names them
        let file = |repo: &str| format!("vaults/{}.json", id_of(&d.join(repo).join("ψ").display().to_string()));
        let list_and = |repos: &[&str]| -> Vec<String> {
            let mut f: Vec<String> = repos.iter().map(|r| file(r)).chain(["vaults.json".to_string()]).collect();
            f.sort();
            f
        };
        assert_eq!(update("first build"), list_and(&["a", "b", "c", "w", "empty"]));
        assert!(update("nothing changed").is_empty());
        put("b/ψ/memory/n1.md", "# edited in place\n");
        assert_eq!(update("a note edited"), list_and(&["b"]));
        put("b/ψ/data.bin", "12345");
        assert_eq!(update("a file that is no note"), ["vaults.json"]);
        std::fs::rename(d.join("a/ψ/memory/n0.md"), d.join("a/ψ/memory/m0.md")).unwrap();
        assert_eq!(update("a note renamed"), list_and(&["a"]));
        // c has the most notes now and comes first in the list: every vault keeps its id and its file (#153)
        (5..9).for_each(|i| put(&format!("c/ψ/n{i}.md"), "no heading"));
        assert_eq!(update("another order"), list_and(&["c"]));
        std::fs::create_dir_all(d.join("z")).unwrap();
        std::os::unix::fs::symlink(d.join("a/ψ"), d.join("z/ψ")).unwrap();
        assert_eq!(update("a link to a vault"), ["vaults.json"]);
        std::fs::remove_file(out.join("meta").join(file("a"))).unwrap();
        assert_eq!(update("a notes file is missing"), [file("a")]);
        std::fs::copy(out.join("meta").join(file("c")), out.join("meta").join(file("a"))).unwrap();
        assert_eq!(update("another vault's notes in it"), [file("a")]);
        std::fs::remove_file(d.join("a/ψ/memory/n1.md")).unwrap();
        std::fs::write(d.join("w/ψ/new.md"), "x").unwrap();
        assert_eq!(update("a note deleted, one added"), list_and(&["a", "w"]));
        std::fs::remove_dir_all(d.join("b")).unwrap();
        assert_eq!(update("a vault is gone"), ["vaults.json"]);
        assert!(!out.join("meta").join(file("b")).exists());
        // an index of before #153, where an id was the place in the list: the notes move to their new files as they are,
        // no note is opened again (the titles in the old files say so)
        let list = out.join("meta/vaults.json");
        let mut j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&list).unwrap()).unwrap();
        for (i, v) in j["vaults"].as_array_mut().unwrap().iter_mut().enumerate() {
            let (old, new) = (out.join(format!("meta/vaults/{i}.json")), out.join(format!("meta/vaults/{}.json", v["id"])));
            std::fs::write(&old, std::fs::read_to_string(&new).unwrap().replace("# a ", "# old a ").replace("\"a 2\"", "\"kept title\"")).unwrap();
            std::fs::remove_file(new).unwrap();
            v["id"] = i.into();
        }
        std::fs::write(&list, j.to_string()).unwrap();
        // the new files cannot be written: the list and the notes it names stay
        use std::os::unix::fs::PermissionsExt;
        let (before, mode) = (files(&out), |m| std::fs::set_permissions(out.join("meta/vaults"), std::fs::Permissions::from_mode(m)).unwrap());
        mode(0o555);
        index(found(), &out, 3);
        assert_eq!(files(&out), before);
        mode(0o755);
        index(found(), &out, 3);
        assert_eq!(files(&out).keys().map(|k| k.trim_start_matches("meta/").to_string()).collect::<Vec<_>>(), list_and(&["a", "c", "w", "empty"]));
        assert!(std::fs::read_to_string(out.join("meta").join(file("a"))).unwrap().contains("kept title"));
        std::fs::remove_dir_all(out.join("meta")).unwrap();
        update("from nothing again");
        // an index written before the sig: the titles are kept, the files written again
        for (name, (mut j, _)) in files(&out) {
            j.as_object_mut().unwrap().remove("sig");
            for v in j.get_mut("vaults").and_then(|v| v.as_array_mut()).into_iter().flatten() {
                v.as_object_mut().unwrap().remove("sig");
            }
            std::fs::write(out.join(name), j.to_string()).unwrap();
        }
        assert_eq!(update("an index without sigs").len(), 5);
        assert!(update("and then nothing").is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
