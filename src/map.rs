//! `relic-scan map --out DIR`: meta/sessions.parquet + meta/files.parquet -> DIR/meta/map.html, one self-contained
//! page (data inlined, no network) that draws every session as a star and answers queries in the browser.
//!
//!   ring    = the Bangkok month the session started (inside = oldest)
//!   sector  = the repo (cat), wider for repos with more sessions
//!   star    = a main session, size = log(rows); subagents and workflow agents orbit their parent
//!   query   = words match repo / project / sid; tier:main  repo:neo  home:mirror  month:2026-07  rows>1000 …

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use arrow::array::{Array, Int64Array, RecordBatch, StringArray};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde_json::{Value, json};

// The page is kept as small files in src/page/ and put back together here, in this order, into one self-contained
// page: the shell (head and body markup), then its CSS in <style> and its scripts, in order, in one <script>.
const SHELL: &str = include_str!("page/index.html");
const CSS: [&str; 3] = [include_str!("page/shell.css"), include_str!("page/dash.css"), include_str!("page/popups.css")];
const JS: [&str; 18] = [
    include_str!("page/core.js"), include_str!("page/map.js"), include_str!("page/shell.js"), include_str!("page/tree.js"),
    include_str!("page/paths.js"), include_str!("page/dash.js"), include_str!("page/contents.js"), include_str!("page/disk.js"),
    include_str!("page/scanlog.js"), include_str!("page/settings.js"), include_str!("page/export.js"), include_str!("page/vaults.js"), include_str!("page/mdview.js"), include_str!("page/s3view.js"), include_str!("page/exportview.js"), include_str!("page/opsview.js"),
    include_str!("page/main.js"), include_str!("page/palette.js"),
];

/// The page template, data placeholder included (`/*DATA*/null`).
pub fn page() -> String {
    SHELL.replacen("/*CSS*/", CSS.concat().trim_end(), 1).replacen("/*JS*/", JS.concat().trim_end(), 1)
}

pub(crate) fn read(p: &Path) -> Vec<RecordBatch> {
    let f = fs::File::open(p).unwrap_or_else(|e| {
        eprintln!("map: {}: {e} (run `relic-scan run` first)", p.display());
        std::process::exit(1);
    });
    ParquetRecordBatchReaderBuilder::try_new(f).unwrap().with_batch_size(65_536).build().unwrap().map(|b| b.unwrap()).collect()
}

pub(crate) fn s<'a>(b: &'a RecordBatch, n: &str) -> &'a StringArray {
    b.column_by_name(n).unwrap().as_any().downcast_ref::<StringArray>().unwrap()
}

pub(crate) fn i<'a>(b: &'a RecordBatch, n: &str) -> &'a Int64Array {
    b.column_by_name(n).unwrap().as_any().downcast_ref::<Int64Array>().unwrap()
}

pub(crate) fn b<'a>(b: &'a RecordBatch, n: &str) -> &'a arrow::array::BooleanArray {
    b.column_by_name(n).unwrap().as_any().downcast_ref::<arrow::array::BooleanArray>().unwrap()
}

pub(crate) fn get(a: &StringArray, k: usize) -> Option<&str> {
    if a.is_null(k) { None } else { Some(a.value(k)) }
}

/// The columns of a table for the page, still empty: it reads every one of them, also when there is no row at all.
fn columns(names: &[&'static str]) -> HashMap<&'static str, Vec<Value>> {
    names.iter().map(|&c| (c, vec![])).collect()
}

/// "2026-07-01T12:34:56.789Z" -> epoch seconds
pub(crate) fn epoch(ts: Option<&str>) -> Value {
    ts.and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|d| json!(d.timestamp())).unwrap_or(Value::Null)
}

/// A string column as (dictionary, index per row): the page stays small with 40k+ rows.
#[derive(Default)]
struct Dict {
    words: Vec<String>,
    at: HashMap<String, usize>,
}

impl Dict {
    fn id(&mut self, w: Option<&str>) -> Value {
        let Some(w) = w else { return json!(-1) };
        if let Some(&k) = self.at.get(w) {
            return json!(k);
        }
        self.words.push(w.to_string());
        self.at.insert(w.to_string(), self.words.len() - 1);
        json!(self.words.len() - 1)
    }
}

pub fn build(out: &Path, agent: &str) {
    let t0 = std::time::Instant::now();
    let dir = out.join("meta");
    // the home the scan found each file in (files.parquet's home is a path rule, empty for shape homes)
    let mut scan_home: HashMap<String, String> = HashMap::new();
    if dir.join("jsonl.parquet").exists() {
        for b in read(&dir.join("jsonl.parquet")) {
            let (path, home) = (s(&b, "path"), s(&b, "home"));
            for k in 0..b.num_rows() {
                if let Some(h) = get(home, k) {
                    scan_home.insert(path.value(k).to_string(), h.to_string());
                }
            }
        }
    }
    // homes, and which homes hold each session: by its id, as the session table names it (two omp tasks can have files of one name)
    let mut homes: Vec<(String, u64, u64, i64)> = vec![]; // path, files, bytes, rows
    let mut home_at: HashMap<String, usize> = HashMap::new();
    let mut sess_homes: HashMap<String, Vec<usize>> = HashMap::new();
    let mut rows_of: HashMap<String, i64> = HashMap::new(); // rows per file path, for the paths view
    for b in read(&dir.join("files.parquet")) {
        let (path, home, base, tier, size, rows) = (s(&b, "path"), s(&b, "home"), s(&b, "base"), s(&b, "tier"), i(&b, "size"), i(&b, "n_rows"));
        let file_sid = s(&b, "file_sid");
        for k in 0..b.num_rows() {
            let h = scan_home.get(path.value(k)).cloned().or_else(|| get(home, k).filter(|h| !h.is_empty()).map(str::to_string)).unwrap_or_else(|| {
                let p = path.value(k);
                p[..p.rfind('/').unwrap_or(0)].to_string()
            });
            let hi = *home_at.entry(h.clone()).or_insert_with(|| {
                homes.push((h, 0, 0, 0));
                homes.len() - 1
            });
            homes[hi].1 += 1;
            homes[hi].2 += size.value(k) as u64;
            homes[hi].3 += rows.value(k);
            rows_of.insert(path.value(k).to_string(), rows.value(k));
            let id = crate::meta::sid_of(path.value(k), tier.value(k), get(file_sid, k));
            let v = sess_homes.entry(id.unwrap_or_else(|| base.value(k).to_string())).or_default();
            if !v.contains(&hi) {
                v.push(hi);
            }
        }
    }
    let (mut cats, mut projs, mut engines) = (Dict::default(), Dict::default(), Dict::default());
    let mut cols = columns(&["sid", "tier", "cat", "proj", "engine", "t0", "t1", "rows", "text", "msgs", "copies", "bytes",
                             "user", "asst", "think", "calls", "results", "errors", "homes"]);
    let mut sid_main: HashMap<String, usize> = HashMap::new();
    let mut parents: Vec<Option<String>> = vec![];
    let mut n = 0usize;
    for b in read(&dir.join("sessions.parquet")) {
        let (base, tier, sid, parent, cat, proj, f, l) = (s(&b, "base"), s(&b, "tier"), s(&b, "sid"), s(&b, "parent_sid"), s(&b, "cat"),
                                                       s(&b, "proj"), s(&b, "first_ts"), s(&b, "last_ts"));
        let (rows, text, msgs, copies, size) = (i(&b, "n_rows"), i(&b, "text_rows"), i(&b, "text_msgs"), i(&b, "copies"), i(&b, "size"));
        for k in 0..b.num_rows() {
            let t = tier.value(k);
            // a subagent's parent_sid is the id in the name of the folder its file sits in, <main-uuid>/subagents/ or
            // <time>_<main-uuid>/, and a main session's sid is the id in its file's name
            let id = get(sid, k).unwrap_or(base.value(k));
            if t == "main" {
                sid_main.insert(id.to_string(), n);
            }
            parents.push(get(parent, k).map(str::to_string));
            let mut push = |c: &str, v: Value| cols.get_mut(c).unwrap().push(v);
            push("sid", json!(id));
            push("tier", json!(match t { "main" => 0, "subagent" => 1, _ => 2 }));
            push("cat", cats.id(get(cat, k)));
            push("proj", projs.id(get(proj, k)));
            push("engine", engines.id(get(s(&b, "engine"), k)));
            push("t0", epoch(get(f, k)));
            push("t1", epoch(get(l, k)));
            push("rows", json!(rows.value(k)));
            push("text", json!(text.value(k)));
            push("msgs", json!(msgs.value(k)));
            push("copies", json!(copies.value(k)));
            push("bytes", json!(size.value(k)));
            for (j, ty) in crate::meta::TYPES.iter().enumerate() {
                push(["user", "asst", "think", "calls", "results", "errors"][j], json!(i(&b, ty).value(k)));
            }
            push("homes", json!(sess_homes.get(id).cloned().unwrap_or_default()));
            n += 1;
        }
    }
    let parent: Vec<Value> = parents.iter().map(|p| json!(p.as_ref().and_then(|p| sid_main.get(p)).map(|&x| x as i64).unwrap_or(-1))).collect();
    cols.insert("parent", parent);
    // the Smart Scan and Health numbers come from every .jsonl the scan saw; paths.json is written on the way
    let (np, scan_sum) = paths(&dir, &rows_of);
    let last_run = fs::metadata(out.join("_state.tsv")).ok().and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs());
    let data = json!({
        "agent": agent, "months": crate::manifest::months_in(out).iter().filter(|m| *m != "undated").count(),
        "scan": scan_sum, "last_run": last_run, "out": out.display().to_string(),
        "unreadable": fs::read(out.join("meta").join("unreadable.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()), "home": std::env::var("HOME").unwrap_or_default(),
        "range": crate::range::Range::read(out).map(|g| json!({"from": g.from, "to": g.to, "label": g.label, "human": g.human()})),
        "built": chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        "cats": cats.words, "projs": projs.words, "engines": engines.words,
        "resume": crate::engine::RESUME.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "homes": homes.iter().map(|(p, f, b, r)| json!({"path": p, "origin": crate::scan::origin(p), "agent": agent_of(p), "files": f, "bytes": b, "rows": r}))
            .collect::<Vec<_>>(),
        "s": cols,
    });
    // inline: "</script" in a name would end the <script> early, and "<!--<script" would let it run on past its end
    let js = serde_json::to_string(&data).unwrap().replace('<', "\\u003c");
    let page = page().replace("/*DATA*/null", &js);
    let p = dir.join("map.html");
    if let Err(e) = crate::vault::write_atomic(&p, page.as_bytes()) {
        eprintln!("map: cannot write {}: {e} (the page shows what the last run wrote)", p.display());
        return;
    }
    eprintln!("map: {} sessions · {} repos · {} homes · {:.1} MB · {} paths in {:.1}s -> {}", n, cats.words.len(), homes.len(),
              page.len() as f64 / 1e6, np, t0.elapsed().as_secs_f64(), p.display());
}

/// OUT/meta/paths.json for the /paths view: every .jsonl the scan saw (meta/jsonl.parquet), grouped by folder, with
/// whether it was indexed into the months and, if so, how many rows it holds. Fetched by the page only on /paths,
/// so the map and the tree do not load it. Returns the number of paths and their totals for the Smart Scan and
/// The agent a home belongs to: the last folder of its path named like one (.claude, .codex, .omp …), else "".
fn agent_of(home: &str) -> &'static str {
    home.split('/').rev().find_map(crate::scan::agent_kind).unwrap_or("")
}

/// Health views (inlined in map.html).
fn paths(dir: &Path, rows_of: &HashMap<String, i64>) -> (usize, Value) {
    let src = dir.join("jsonl.parquet");
    if !src.exists() {
        return (0, Value::Null);
    }
    // indexed · skipped · vault · loose · loose that look like transcripts · unknown shape · indexed with no rows
    // · (a ranged folder) in a home, not read because it was last written before the range
    let mut c = [0i64; 8];
    let range = crate::range::Range::read(dir.parent().unwrap_or(dir));
    let (mut bytes, mut newest) = (0i64, 0i64);
    let (mut dirs, mut verdicts) = (Dict::default(), Dict::default());
    let mut cols = columns(&["d", "n", "size", "mt", "rows", "pl", "v", "ok"]);
    let mut n = 0;
    for bt in read(&src) {
        let (path, place, verdict, size, mtime, parsed) =
            (s(&bt, "path"), s(&bt, "place"), s(&bt, "verdict"), i(&bt, "size"), i(&bt, "mtime_ms"), b(&bt, "parsed"));
        for k in 0..bt.num_rows() {
            let p = path.value(k);
            let (d, name) = p.rsplit_once('/').unwrap_or(("", p));
            let mut push = |c: &str, v: Value| cols.get_mut(c).unwrap().push(v);
            push("d", dirs.id(Some(d)));
            push("n", json!(name));
            push("size", json!(size.value(k)));
            push("mt", json!(mtime.value(k) / 1000));
            push("rows", json!(rows_of.get(p).copied().unwrap_or(-1)));
            push("pl", json!(match place.value(k) { "home" => 0, "vault" => 1, _ => 2 }));
            push("v", verdicts.id(get(verdict, k)));
            push("ok", json!(parsed.value(k) as u8));
            n += 1;
            let v = get(verdict, k).unwrap_or("");
            match (place.value(k), parsed.value(k)) {
                ("home", true) => {
                    c[0] += 1;
                    bytes += size.value(k);
                    newest = newest.max(mtime.value(k) / 1000);
                    c[6] += (rows_of.get(p).copied().unwrap_or(0) == 0) as i64;
                }
                ("home", false) if range.as_ref().is_some_and(|g| !g.may_hold(mtime.value(k))) => c[7] += 1,
                ("home", false) => c[1] += 1,
                ("vault", _) => c[2] += 1,
                _ => c[3] += 1,
            }
            c[4] += (place.value(k) != "home" && v.starts_with("transcript")) as i64;
            c[5] += (v == "unknown") as i64;
        }
    }
    let data = json!({
        "built": chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        "home": std::env::var("HOME").unwrap_or_default(),
        "dirs": dirs.words, "verdicts": verdicts.words, "f": cols,
    });
    crate::vault::write_atomic(&dir.join("paths.json"), &serde_json::to_vec(&data).unwrap()).unwrap();
    let sum = json!({"discovered": n, "indexed": c[0], "skipped": c[1], "vault": c[2], "loose": c[3], "loose_transcripts": c[4],
                     "unknown": c[5], "empty": c[6], "before_range": c[7], "bytes": bytes, "newest": newest});
    (n, sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::carry::tests::{Home, four_sessions, uuid};

    /// The data in the page, as it stands in its script and as that reads it.
    fn data(out: &Path) -> (String, Value) {
        let (html, shell) = (fs::read_to_string(out.join("meta").join("map.html")).unwrap(), page());
        let (head, tail) = shell.split_once("/*DATA*/null").unwrap();
        let js = html.strip_prefix(head).unwrap().strip_suffix(tail).unwrap().to_string();
        let v = serde_json::from_str(&js).unwrap();
        (js, v)
    }

    /// The columns of both tables: the sessions in the page, the files in paths.json.
    fn tables(out: &Path) -> [Value; 2] {
        let paths: Value = serde_json::from_slice(&fs::read(out.join("meta").join("paths.json")).unwrap()).unwrap();
        [data(out).1["s"].clone(), paths["f"].clone()]
    }

    /// The page reads every column: one that was missing for want of a row stopped its script in the first lines.
    #[test]
    fn an_index_without_a_row_has_the_columns_of_one_with_rows() {
        let h = Home::new("map-empty");
        fs::create_dir_all(h.path(".claude/projects")).unwrap();
        let (_full, full) = four_sessions("map-full");
        for (none, some) in tables(&h.index("out", "t@x", &[], &[])).iter().zip(&tables(&full)) {
            let (none, some) = (none.as_object().unwrap(), some.as_object().unwrap());
            assert!(some.len() >= 8 && some.values().all(|c| !c.as_array().unwrap().is_empty()), "{some:?}");
            for name in some.keys() {
                assert_eq!(none.get(name), Some(&json!([])), "{name}");
            }
        }
    }

    /// "</script" ends a script early, and after "<!--<script" its own end tag does not end it any more: then nothing on the page runs.
    #[test]
    fn no_name_can_end_the_pages_script_or_swallow_its_end() {
        let h = Home::new("map-names");
        let said = |sid: &str| {
            let (head, tail) = (r#"{"type":"user","sessionId":""#, r#"","timestamp":"2026-12-01T01:00:00.000Z","message":{"role":"user","content":"hello"}}"#);
            format!("{head}{sid}{tail}\n")
        };
        let (folder, id) = ("-w-x<!--<script>", "x</script><!--<script>");
        h.write(&format!(".claude/projects/{folder}/{}.jsonl", uuid(1)), &[said(&uuid(1))]);
        h.write(".claude/projects/-w/note.jsonl", &[said(id)]);
        let (js, v) = data(&h.index("out", "t@x", &[], &[]));
        assert!(!js.contains('<'), "{js}");
        assert!(v["s"]["sid"].as_array().unwrap().contains(&json!(id)) && v["projs"].as_array().unwrap().contains(&json!(folder)), "{js}");
    }
}
