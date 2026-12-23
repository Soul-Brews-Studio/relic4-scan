//! What the server does with files on the desktop: it saves an export of the page to ~/Downloads, shows a file or a folder of the
//! index in the file manager, and opens the folder picker.

use std::collections::HashMap;
use std::io::{Read, Take};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// A table of OUT/meta, batch by batch; nothing when it is not there or cannot be read.
fn table(out: &Path, name: &str) -> impl Iterator<Item = arrow::array::RecordBatch> {
    let f = std::fs::File::open(out.join("meta").join(name)).ok();
    let r = f.and_then(|f| parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(f).ok()?.build().ok());
    r.into_iter().flat_map(|r| r.flatten())
}

fn words<'a>(b: &'a arrow::array::RecordBatch, name: &str) -> Option<&'a arrow::array::StringArray> {
    b.column_by_name(name)?.as_any().downcast_ref()
}

/// Every .jsonl the last scan saw (OUT/meta/jsonl.parquet), indexed or not.
fn seen_paths(out: &Path) -> Vec<String> {
    table(out, "jsonl.parquet").flat_map(|b| words(&b, "path").into_iter().flatten().flatten().map(str::to_string).collect::<Vec<_>>()).collect()
}

/// The transcripts of a session, by the id the page has for it: only a Claude main session has it for its file's whole name.
fn files_of(out: &Path, sid: &str) -> Vec<String> {
    let of = |b: &arrow::array::RecordBatch| {
        let (path, base, tier, file_sid) = (words(b, "path")?, words(b, "base")?, words(b, "tier")?, words(b, "file_sid")?);
        let is = |i: &usize| {
            let named = crate::map::get(file_sid, *i);
            crate::meta::sid_of(path.value(*i), tier.value(*i), named).as_deref().unwrap_or(base.value(*i)) == sid
        };
        Some((0..b.num_rows()).filter(is).map(|i| path.value(i).to_string()).collect::<Vec<_>>())
    };
    table(out, "files.parquet").filter_map(|b| of(&b)).flatten().collect()
}

/// An export the page made (CSV or JSON), written to ~/Downloads under a plain name; the page cannot save files
/// itself inside the desktop app's web view. The name is checked: letters, digits, dot, dash, underscore, .csv or .json.
/// The body goes into the file as it comes: under another name until it is whole, and one that breaks off leaves nothing.
pub(super) fn save_export(dir: &Path, q: &HashMap<String, String>, body: &mut Take<impl Read>) -> Result<String, String> {
    static NTH: AtomicU64 = AtomicU64::new(0);
    let name = q.get("name").ok_or("needs a name")?;
    let ok = name.len() <= 120 && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        && (name.ends_with(".csv") || name.ends_with(".json"));
    if !ok || body.limit() == 0 {
        return Err("a plain .csv or .json name and a body".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let p = dir.join(name);
    let part = dir.join(format!("{name}.{}-{}.part", std::process::id(), NTH.fetch_add(1, Relaxed)));
    match write_whole(body, &part, &p) {
        Ok(()) => Ok(p.display().to_string()),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e.to_string())
        }
    }
}

fn write_whole(body: &mut Take<impl Read>, part: &Path, p: &Path) -> std::io::Result<()> {
    std::io::copy(body, &mut std::fs::File::create(part)?)?;
    if body.limit() > 0 {
        return Err(std::io::Error::other("the body broke off"));
    }
    std::fs::rename(part, p)
}

/// The desktop's own folder picker, shown by the server (it runs on this machine): `choose folder` on macOS, zenity
/// elsewhere. None when the user cancels or there is no picker. The page cannot get a real path from a browser picker.
pub(super) fn pick_folder() -> Option<String> {
    let out = if cfg!(target_os = "macos") {
        std::process::Command::new("osascript").args(["-e", r#"POSIX path of (choose folder with prompt "A folder for relic-scan to walk")"#]).output()
    } else {
        std::process::Command::new("zenity").args(["--file-selection", "--directory"]).output()
    }.ok()?;
    let p = String::from_utf8_lossy(&out.stdout).trim().trim_end_matches('/').to_string();
    (out.status.success() && !p.is_empty()).then_some(p)
}

/// What `/api/reveal` shows: what the index holds, if it is still on disk. A file or folder that went away since the last run is
/// refused as well, for the button to say so: the file manager would show nothing and not complain.
pub(super) fn reveal_target(out: &Path, q: &HashMap<String, String>) -> Option<(String, bool)> {
    held(out, q).filter(|(p, _)| Path::new(p).exists())
}

/// What `/api/reveal` may show: a .jsonl the scan saw (by path, or a session by id), or a folder holding one.
/// Anything else is refused, so the button can never be used to open an arbitrary path.
fn held(out: &Path, q: &HashMap<String, String>) -> Option<(String, bool)> {
    // the index's own tables (sessions, files, every .jsonl), for an export too big to save from the page
    match q.get("what").map(String::as_str) {
        Some("meta") => return Some((out.join("meta").display().to_string(), false)),
        // the whole index folder: the month files, _state.tsv, the scan log and meta/
        Some("out") => return Some((out.display().to_string(), false)),
        // one month's file (OUT/2026-10.parquet), shown selected
        Some("month") => return crate::meta::month_file(out, q.get("m")?).map(|p| (p.display().to_string(), true)),
        // a ψ vault, or a note or folder inside one (only vaults the last run listed)
        Some("vault") => return crate::vault::reveal_target(out, q.get("path")?),
        _ => {}
    }
    if let Some(sid) = q.get("sid") {
        let copy = |k: &String| k.contains("mirror") || k.contains("archive") || k.contains("_bak");
        return files_of(out, sid).into_iter().filter(|p| Path::new(p).exists()).min_by_key(|k| (copy(k), k.len())).map(|p| (p, true));
    }
    let st = crate::state::load(out);
    let p = q.get("path")?.trim_end_matches('/').to_string();
    if p.is_empty() || p.contains("/../") || p.ends_with("/..") {
        return None;
    }
    let seen = seen_paths(out);
    if st.contains_key(&p) || seen.contains(&p) {
        return Some((p, true));
    }
    let dir = format!("{p}/");
    (st.keys().any(|k| k.starts_with(&dir)) || seen.iter().any(|k| k.starts_with(&dir))).then_some((p, false))
}

/// The first thing in a folder that a file manager lists; the folder itself when there is none.
fn first_in(dir: &Path) -> PathBuf {
    let names = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name());
    names.filter(|n| !n.as_encoded_bytes().starts_with(b".")).min().map_or(dir.to_path_buf(), |n| dir.join(n))
}

/// The command that shows a file (selected) or a folder in the desktop's file manager. On macOS a folder goes through `open -R` too:
/// plain `open` is a double click, and would start a folder that is an app. `-R` selects a thing in the window of the folder around
/// it, so a folder is shown by the first thing in it: Finder does not list ~/.claude or ~/.relic-scan, to select those themselves.
pub(super) fn viewer(path: &str, file: bool) -> std::process::Command {
    if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg("-R").arg(if file { PathBuf::from(path) } else { first_in(Path::new(path)) });
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(if file { Path::new(path).parent().map(|d| d.display().to_string()).unwrap_or_default() } else { path.to_string() });
        c
    }
}

pub(super) fn reveal(path: &str, file: bool) -> std::io::Result<()> {
    viewer(path, file).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map(|_| ())
}
