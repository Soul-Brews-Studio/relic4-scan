//! What each agent's transcripts must become: one fixture folder per agent, run through the real indexer, every row and
//! session compared with the expected.json beside it. docs/CONTRACTS.md says how to add an agent.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use arrow::array::{Array, ArrayRef, BooleanArray, Int64Array, ListArray, StringArray};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use relic_scan::{run_inner, Report, RunArgs};
use serde_json::{json, Map, Value};

type Row = Map<String, Value>;

/// The columns of a month file, in order. A reader (relic5, relic-extract) depends on these names and types.
const MONTH: &[(&str, &str)] = &[
    ("s", "Utf8"), ("h", "Int64"), ("idx", "Int64"), ("engine", "Utf8"), ("role", "Utf8"), ("type", "Utf8"), ("sid", "Utf8"),
    ("ts", "Utf8"), ("ts_th", "Utf8"), ("text", "Utf8"), ("kind", "Utf8"), ("call_id", "Utf8"), ("name", "Utf8"), ("body", "Utf8"),
    ("err", "Boolean"), ("red", "Utf8"), ("machines", "List"), ("sources", "List"), ("model", "Utf8"), ("msg_id", "Utf8"),
    ("out_tokens", "Int64"), ("in_tokens", "Int64"), ("cache_read", "Int64"), ("cache_write", "Int64"),
];

/// The site serves a copy of AGENTS.md: `just seo` writes it, and it is easily forgotten.
#[test]
fn the_sites_copy_of_the_agents_file_is_up_to_date() {
    let at = |p: &str| fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(p)).unwrap();
    assert!(at("AGENTS.md") == at("site/public/scan/agents.md"), "AGENTS.md changed: run `just seo` (cd site && node seo.mjs)");
}

/// A run keeps its progress and its refused folders in statics: one run at a time.
static ONE: Mutex<()> = Mutex::new(());

fn cell(a: &ArrayRef, i: usize) -> Value {
    if a.is_null(i) {
        return Value::Null;
    }
    let any = a.as_any();
    if let Some(x) = any.downcast_ref::<StringArray>() {
        json!(x.value(i))
    } else if let Some(x) = any.downcast_ref::<Int64Array>() {
        json!(x.value(i))
    } else if let Some(x) = any.downcast_ref::<BooleanArray>() {
        json!(x.value(i))
    } else if let Some(x) = any.downcast_ref::<ListArray>() {
        let v = x.value(i);
        (0..v.len()).map(|j| cell(&v, j)).collect()
    } else {
        panic!("a column type the contract does not know: {:?}", a.data_type())
    }
}

/// Every row of a parquet file without its NULLs, and the file's columns.
fn read(p: &Path) -> (Vec<Row>, Vec<(String, String)>) {
    let b = ParquetRecordBatchReaderBuilder::try_new(fs::File::open(p).unwrap()).unwrap();
    let cols = b.schema().fields().iter().map(|f| {
        let t = format!("{:?}", f.data_type());
        (f.name().clone(), if t.starts_with("List") { "List".to_string() } else { t })
    }).collect();
    let mut rows = vec![];
    for b in b.build().unwrap() {
        let b = b.unwrap();
        for i in 0..b.num_rows() {
            rows.push(b.schema().fields().iter().zip(b.columns()).map(|(f, a)| (f.name().clone(), cell(a, i)))
                .filter(|(_, v)| !v.is_null()).collect());
        }
    }
    (rows, cols)
}

struct Case {
    agent: &'static str,
    want: Value,
    dir: PathBuf,
}

impl Case {
    fn new(agent: &'static str) -> Case {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(agent);
        let want = serde_json::from_slice(&fs::read(src.join("expected.json")).unwrap()).unwrap();
        // the folder's name holds the names of other agents: only an agent home in the path decides the engine (#118)
        let dir = std::env::temp_dir().join(format!("codex-rollout-x.omp.omx.grokbot-contract-{}-{agent}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Case { agent, want, dir }
    }

    fn files(&self) -> Vec<(&str, &str)> {
        self.want["files"].as_array().unwrap().iter().map(|f| (f["from"].as_str().unwrap(), f["to"].as_str().unwrap())).collect()
    }

    /// Write the agent's home from the readable fixtures: `<FF>` becomes a byte that is not UTF-8. With `cut`, the last
    /// line of every file stops half way, as a file does while its agent writes. An archive is closed: always cut.
    fn write(&self, cut: bool) {
        for (from, to) in self.files() {
            let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(self.agent).join(from)).unwrap();
            let zst = to.ends_with(".zst");
            if zst && !cut {
                continue;
            }
            let last = text.trim_end().rfind('\n').unwrap() + 1;
            let text = if cut { &text[..last + (text.len() - last) / 2] } else { &text[..] };
            let mut data = vec![];
            for (i, part) in text.split("<FF>").enumerate() {
                if i > 0 {
                    data.push(0xFF);
                }
                data.extend_from_slice(part.as_bytes());
            }
            if zst {
                data = zstd::stream::encode_all(&data[..], 3).unwrap();
            }
            let p = self.dir.join("home").join(to);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            // written in place, so the completed file is the same file, grown
            fs::write(&p, data).unwrap();
        }
    }

    fn index(&self) -> Report {
        run_inner(RunArgs {
            out: self.dir.join("out").display().to_string(), roots: vec![self.dir.join("home").display().to_string()], depth: 8,
            threads: 2, exclude: vec![], full: false, agent: Some("t@x".into()), jt_compat: false, only: vec![], kind: vec![],
            month: None, day: None, from: None, to: None, dry_run: false,
        }, None, false)
    }

    /// The rows of every month file, each with its month and where it was read (`at`: fixture file and line).
    fn rows(&self) -> Vec<Row> {
        let mut out = vec![];
        for e in fs::read_dir(self.dir.join("out")).unwrap().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(month) = name.strip_suffix(".parquet") else { continue };
            let (rows, cols) = read(&e.path());
            let want: Vec<(String, String)> = MONTH.iter().map(|(n, t)| (n.to_string(), t.to_string())).collect();
            assert_eq!(cols, want, "{}: the columns of {name}", self.agent);
            for mut r in rows {
                assert!(r.remove("h").is_some_and(|h| h.is_i64()), "every row has its line's hash");
                assert_eq!(r.remove("machines"), Some(json!(["t@x"])));
                let src = r.remove("sources").unwrap();
                assert_eq!(src.as_array().unwrap().len(), 1, "each fixture line is one source: {src}");
                let (path, line) = src[0].as_str().unwrap().rsplit_once(':').unwrap();
                let from = self.files().iter().find(|f| path.ends_with(f.1)).unwrap_or_else(|| panic!("not a fixture: {path}")).0;
                r.insert("at".into(), json!(format!("{from}:{line}")));
                r.insert("month".into(), json!(month));
                out.push(r);
            }
        }
        out
    }

    fn sessions(&self) -> Vec<Row> {
        read(&self.dir.join("out/meta/sessions.parquet")).0
    }

    fn list(&self, key: &str) -> Vec<Row> {
        self.want[key].as_array().unwrap().iter().map(|r| r.as_object().unwrap().clone()).collect()
    }

    /// Every difference as "<agent> <where>: <column> is …, expected …".
    fn diff(&self, got: &[Row], want: &[Row], key: &[&str]) -> Vec<String> {
        let by = |rows: &[Row]| -> BTreeMap<String, Row> {
            let m: BTreeMap<String, Row> = rows.iter().map(|r| {
                (key.iter().map(|k| r[*k].to_string().replace('"', "")).collect::<Vec<_>>().join(" "), r.clone())
            }).collect();
            assert_eq!(m.len(), rows.len(), "{}: two rows with the same {key:?}", self.agent);
            m
        };
        let (g, w) = (by(got), by(want));
        let mut out = vec![];
        for k in g.keys().chain(w.keys()).collect::<BTreeSet<_>>() {
            match (g.get(k), w.get(k)) {
                (Some(a), Some(b)) => for c in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
                    let (x, y) = (a.get(c).unwrap_or(&Value::Null), b.get(c).unwrap_or(&Value::Null));
                    if x != y {
                        out.push(format!("{} {k}: {c} is {x}, expected {y}", self.agent));
                    }
                },
                (Some(a), None) => out.push(format!("{} {k}: a row nobody expected: {}", self.agent, json!(a))),
                (None, _) => out.push(format!("{} {k}: the row is missing", self.agent)),
            }
        }
        out
    }

    /// The differences must be exactly the known ones: a gap that closes has to leave expected.json too.
    fn check(&self, what: &str, diff: Vec<String>, gaps: &[String]) {
        assert!(diff == gaps, "{what}\n  found:\n    {}\n  known gaps:\n    {}\n", diff.join("\n    "), gaps.join("\n    "));
    }
}

fn contract(agent: &'static str) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let c = Case::new(agent);
    let gaps = |of: &str| -> Vec<String> {
        c.want["known_gaps"][of].as_array().map(|g| g.iter().map(|x| x.as_str().unwrap().to_string()).collect()).unwrap_or_default()
    };
    let row = ["at", "s", "idx"];

    c.write(true);
    let r = c.index();
    let mut want = c.list("rows");
    c.check("rows", c.diff(&c.rows(), &want, &row), &gaps("rows"));
    let bad = c.want["bad_lines"].as_u64().unwrap();
    assert_eq!(r.bad_lines, bad, "{agent}: the broken lines are counted, a cut last line is not");
    let log = relic_scan::scanlog::read(&c.dir.join("out")).unwrap();
    assert_eq!(log.last().unwrap()["bad_lines"], json!(bad), "{agent}: the count is in the run's line of _scans.jsonl");
    // a record type the parser does not know (src/drift.rs): none, unless expected.json names it
    let unknown = c.want.get("unknown_types").cloned().unwrap_or(json!({}));
    assert_eq!(json!(r.unknown_types), unknown, "{agent}: the record types nobody looked at");
    assert_eq!(log.last().unwrap()["unknown_types"], unknown, "{agent}: they are in the run's line of _scans.jsonl");

    let mut sessions = c.sessions();
    for s in &mut sessions {
        // bytes on disk and the clock of the last line: facts of the file, not of the format
        assert!(s.remove("size").is_some() && s.remove("last_ms").is_some());
    }
    c.check("sessions", c.diff(&sessions, &c.list("sessions"), &["base"]), &gaps("sessions"));

    // the agent finishes its line: the next run adds that line's rows and nothing else
    c.write(false);
    let r = c.index();
    assert_eq!((r.rewritten, r.bad_lines), (0, 0), "{agent}: the file is read on from where it was left");
    assert!(r.unknown_types.is_empty(), "{agent}: a line is counted by the run that reads it, once");
    want.extend(c.list("rows_when_the_cut_line_is_complete"));
    c.check("rows after the cut line was completed", c.diff(&c.rows(), &want, &row), &gaps("rows"));

    // the files are deleted: their rows stay, and so does every session, as it was but for the files on disk (#146)
    let mut sessions = c.sessions();
    c.files().iter().for_each(|(_, to)| fs::remove_file(c.dir.join("home").join(to)).unwrap());
    assert_eq!(c.index().gone, c.files().len() as u64);
    for s in &mut sessions {
        s.insert("copies".into(), json!(0));
        s.insert("size".into(), json!(0));
    }
    c.check("sessions whose file was deleted", c.diff(&c.sessions(), &sessions, &["base"]), &[]);
    c.check("rows whose file was deleted", c.diff(&c.rows(), &want, &row), &gaps("rows"));

    // deleted before an index kept _gone.tsv: only what no row says is missing
    fs::remove_file(c.dir.join("out/_gone.tsv")).unwrap();
    c.index();
    let mut left = c.sessions();
    for s in left.iter_mut().chain(&mut sessions) {
        ["cwd", "title", "branch", "version"].iter().for_each(|k| { s.remove(*k); });
        assert!(s.remove("last_ms").is_some_and(|x| x.is_i64()));
    }
    c.check("sessions whose file was deleted long ago", c.diff(&left, &sessions, &["base"]), &[]);
    let _ = fs::remove_dir_all(&c.dir);
}

/// Codex compresses a rollout it is done with. Its lines are known, so it is not read; its session stays the one it was (#146).
#[test]
fn an_archived_rollout_stays_one_session() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let c = Case::new("codex");
    c.write(true);
    c.write(false);
    c.index();
    let mut sessions = c.sessions();
    let live = c.dir.join("home").join(c.files()[0].1);
    let name = format!("{}.zst", live.file_name().unwrap().to_str().unwrap());
    fs::write(c.dir.join("home/.codex/archived_sessions").join(&name), zstd::stream::encode_all(&fs::read(&live).unwrap()[..], 3).unwrap()).unwrap();
    fs::remove_file(&live).unwrap();
    let r = c.index();
    assert_eq!((r.gone, r.copies, r.files), (1, 1, 0), "a known version, nothing read");
    let mut after = c.sessions();
    for s in sessions.iter_mut().chain(&mut after) {
        s.remove("size");
        if s["base"] == json!(live.file_name().unwrap().to_str().unwrap()) {
            s.insert("base".into(), json!(name));
        }
    }
    c.check("sessions after the archive", c.diff(&after, &sessions, &["base"]), &[]);
    let _ = fs::remove_dir_all(&c.dir);
}

#[test]
fn claude_code() {
    contract("claude");
}

#[test]
fn codex() {
    contract("codex");
}

#[test]
fn omp() {
    contract("omp");
}

/// omx drives Codex: the conversation is in the .codex sessions, and the files in .omx are logs about it.
#[test]
fn omx_logs_are_not_transcripts() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let c = Case::new("omx");
    c.write(false);
    for (_, to) in c.files() {
        let p = c.dir.join("home").join(to);
        let p = p.to_str().unwrap();
        assert_eq!(relic_scan::sniff::by_path(p).verdict, "not-transcript", "by its name");
        assert_eq!(relic_scan::sniff::sniff(p).verdict, "not-transcript", "by its content");
    }
    let r = c.index();
    assert_eq!((r.files, r.bad_lines), (0, 0), "no file is read");
    assert_eq!(c.rows(), Vec::<Row>::new());
    let _ = fs::remove_dir_all(&c.dir);
}
