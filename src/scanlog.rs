//! OUT/_scans.jsonl: one line per index run or check (dry run), oldest first, never rewritten.
//!
//!   {"at": unix s, "job": "index" | "check", "range": "2026-10" | null, "kind": [...], "only": [...],
//!    "new", "grown", "rewritten", "unchanged", "gone", "before_range", "files", "bytes", "scan_secs", "secs",
//!    "bad_lines" (lines read that were not JSON),
//!    "months_changed" ([{"month", "had", "now", "gone", "same_keys"}]: months whose file was not the one that the last run left
//!    when this one began, or that somebody changed while it was at work, with their rows then and now; see manifest/check.rs),
//!    "unknown_types" ({"codex response_item/new_item": 185}: lines of a record type the parser does not know, and
//!    under "(more types)" those of the types past the cap; see drift.rs), "rows", "sessions" (index only: the totals after it),
//!    "diff": [[status, path, size, from], ...], "diff_total"}
//!
//! `diff` lists the files the run read (or a check would read) and the files gone from disk: status is new,
//! grown, rewritten or gone; `from` is the offset the read starts at (grown) or the old size (gone). The first index
//! of a machine lists tens of thousands of files, so `diff` keeps the biggest MAX_DIFF by bytes to read and
//! `diff_total` says how many there were. An entry is one write of one line, appended, so a crash leaves the log whole
//! up to the last full line, and a reader skips a torn one (the next entry gives it its end).

use std::fs;
use std::path::Path;

use serde_json::{json, Value};

pub const MAX_DIFF: usize = 2000;

/// One changed file: (status, path, size now, offset the read starts at / size before).
pub type Change = (&'static str, String, u64, u64);

pub fn path(out: &Path) -> std::path::PathBuf {
    out.join("_scans.jsonl")
}

/// Append one entry; returns its index (its line number, from 0), which the page and `relic-scan log` use as its id.
pub fn append(out: &Path, mut entry: Value, mut diff: Vec<Change>) -> Option<usize> {
    let total = diff.len();
    // the biggest reads first: the files that cost the time are the ones worth seeing
    diff.sort_by(|a, b| (b.2.saturating_sub(b.3)).cmp(&(a.2.saturating_sub(a.3))).then_with(|| a.1.cmp(&b.1)));
    diff.truncate(MAX_DIFF);
    entry["diff"] = json!(diff.iter().map(|(s, p, size, from)| json!([s, p, size, from])).collect::<Vec<_>>());
    entry["diff_total"] = json!(total);
    let line = entry.to_string() + "\n";
    let had = fs::read(path(out)).unwrap_or_default();
    let torn = had.last().is_some_and(|&c| c != b'\n'); // it gets its end
    let n = had.iter().filter(|&&c| c == b'\n').count() + usize::from(torn);
    match crate::append_to(&path(out), line.as_bytes()) {
        Ok(()) => Some(n),
        Err(e) => {
            if out.is_dir() { // a check of a folder that is not made yet leaves none
                eprintln!("run: cannot write {}: {e}", path(out).display());
            }
            None
        }
    }
}

/// Every entry, oldest first, each with its index as "i"; none before the first run or check. A line that does not parse (torn by
/// a crash) is skipped but keeps its number, so ids never shift. Err: the log is there and cannot be read.
pub fn read(out: &Path) -> Result<Vec<Value>, String> {
    let all = match fs::read(path(out)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        r => r.map_err(|e| format!("{} cannot be read: {e}", path(out).display()))?,
    };
    Ok(all.split(|&c| c == b'\n').enumerate().filter_map(|(i, l)| {
        let mut v: Value = serde_json::from_str(&String::from_utf8_lossy(l)).ok()?; // one bad byte hides no entry
        v["i"] = json!(i);
        Some(v)
    }).collect())
}

/// What the runs of the last `days` found of months that changed (see "months_changed"), the newest first, with "i" and "at" of their entries.
pub fn changed(all: &[Value], days: f64) -> Vec<Value> {
    let from = chrono::Utc::now().timestamp() as f64 - days * 86400.0;
    all.iter().rev().filter(|e| e["job"] == "index" && e["at"].as_f64().is_some_and(|at| at >= from)).flat_map(|e| {
        e["months_changed"].as_array().into_iter().flatten().map(|c| {
            let mut c = c.clone();
            c["i"] = e["i"].clone();
            c["at"] = e["at"].clone();
            c
        })
    }).collect()
}

/// An entry without its file list (what a list of runs needs).
pub fn summary(e: &Value) -> Value {
    let mut s = e.clone();
    if let Some(o) = s.as_object_mut() {
        o.remove("diff");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_numbers_and_skips_torn_lines() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-scanlog", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        assert_eq!(append(&d, json!({"job": "check"}), vec![("new", "/a".into(), 10, 0)]), Some(0));
        // a torn line, as a crash mid-write leaves it: without its end, and cut inside a Thai letter
        let add = |b: &[u8]| std::io::Write::write_all(&mut fs::OpenOptions::new().append(true).open(path(&d)).unwrap(), b).unwrap();
        add(b"{\"job\":\"ind\xe0\xb8");
        let many: Vec<Change> = (0..MAX_DIFF + 5).map(|k| ("grown", format!("/f{k}"), 100 + k as u64, 100)).collect();
        assert_eq!(append(&d, json!({"job": "index"}), many), Some(2));
        let all = read(&d).unwrap();
        assert_eq!(all.len(), 2, "the torn line is skipped, and the next one is a line of its own");
        assert_eq!((all[0]["i"].as_u64(), all[1]["i"].as_u64()), (Some(0), Some(2)), "ids are line numbers");
        assert_eq!(all[1]["diff_total"], MAX_DIFF + 5);
        assert_eq!(all[1]["diff"].as_array().unwrap().len(), MAX_DIFF);
        assert_eq!(all[1]["diff"][0][1], format!("/f{}", MAX_DIFF + 4), "the biggest read first");
        assert!(summary(&all[1]).get("diff").is_none());
        // a bad byte in a text hides that letter; a log that cannot be read is no empty one
        add(b"{\"job\":\"check\",\"range\":\"\xff\"}\n");
        assert_eq!(read(&d).unwrap().len(), 3);
        let now = chrono::Utc::now().timestamp();
        let lost = |at: i64, m: &str| json!({"job": "index", "at": at, "months_changed": [{"month": m, "had": 5, "now": 0, "gone": true}]});
        assert_eq!([append(&d, lost(now - 40 * 86400, "2026-06"), vec![]), append(&d, lost(now, "2026-07"), vec![])], [Some(4), Some(5)]);
        let of = changed(&read(&d).unwrap(), 30.0);
        assert_eq!((of.len(), &of[0]["month"], &of[0]["i"], &of[0]["at"]), (1, &json!("2026-07"), &json!(5), &json!(now)));
        fs::remove_file(path(&d)).unwrap();
        assert_eq!(read(&d), Ok(vec![]));
        fs::create_dir(path(&d)).unwrap();
        assert!(read(&d).unwrap_err().contains("_scans.jsonl cannot be read") && append(&d, json!({}), vec![]).is_none());
        let _ = fs::remove_dir_all(&d);
    }
}
