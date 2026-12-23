use super::*;
use crate::{RunArgs, run_inner};
use arrow::array::{BooleanArray, ListArray};
use arrow::datatypes::{DataType, Field};
use parquet::arrow::ArrowWriter;

/// The older index was made while this machine had another name.
fn renamed() -> Option<(Vec<String>, String)> {
    Some((vec!["old@name".into()], "t@x".into()))
}
/// Where the files of Claude are, as a run names them.
fn folder(h: &Home, dir: &str) -> Option<String> {
    Some(h.path(dir).display().to_string())
}
pub(crate) fn uuid(n: u32) -> String {
    format!("{n:08}-0000-4000-8000-000000000000")
}
/// Four sessions with a file each: 1 of Claude with a subagent, 2 of Codex, 3 of Claude whose file is deleted then.
pub(crate) fn four_sessions(name: &str) -> (Home, std::path::PathBuf) {
    let h = Home::new(name);
    let codex = |typ: &str, p: String| format!(r#"{{"timestamp":"2026-12-01T01:00:00.000Z","type":"{typ}","payload":{p}}}"#) + "\n";
    let said = r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]}"#;
    h.write(&format!("{P}/{}.jsonl", uuid(1)), &[line(1, 1, "one")]);
    h.write(&format!("{P}/{}/subagents/agent-a0123456789abcdef.jsonl", uuid(1)), &[line(1, 2, "for one")]);
    h.write(&format!(".codex/sessions/2026/12/01/rollout-2026-12-01T01-00-00-{}.jsonl", uuid(2)),
            &[codex("session_meta", format!(r#"{{"id":"{}","cwd":"/w"}}"#, uuid(2))), codex("response_item", said.into())]);
    h.write(&format!("{P}/{}.jsonl", uuid(3)), &[line(3, 1, "three")]);
    h.index("out", "t@x", &[], &[]);
    fs::remove_file(h.path(&format!("{P}/{}.jsonl", uuid(3)))).unwrap();
    let out = h.index("out", "t@x", &[], &[]);
    (h, out)
}

fn line(n: u32, min: u32, text: &str) -> String {
    let sid = uuid(n);
    format!(r#"{{"type":"user","sessionId":"{sid}","timestamp":"2026-12-01T{n:02}:{min:02}:00.000Z","message":{{"role":"user","content":"{text}"}}}}"#) + "\n"
}

pub(crate) struct Home(pub(crate) std::path::PathBuf);

impl Home {
    pub(crate) fn new(name: &str) -> Home {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-carry-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        Home(d)
    }
    pub(crate) fn path(&self, file: &str) -> std::path::PathBuf {
        self.0.join("root").join(file)
    }
    /// A new file each time, as an agent rewrites one: another inode.
    pub(crate) fn write(&self, file: &str, lines: &[String]) {
        let p = self.path(file);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let _ = fs::remove_file(&p);
        fs::write(p, lines.concat()).unwrap();
    }
    pub(crate) fn index(&self, out: &str, agent: &str, kind: &[&str], exclude: &[&str]) -> std::path::PathBuf {
        let all = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let out = self.0.join(out);
        run_inner(RunArgs {
            out: out.display().to_string(), roots: vec![self.0.join("root").display().to_string()], depth: 8, threads: 2, exclude: all(exclude),
            full: false, agent: Some(agent.into()), jt_compat: false, only: vec![], kind: all(kind), month: None, day: None, from: None, to: None,
            dry_run: false,
        }, None, false);
        out
    }
    /// The text rows: engine, text, and the files they came from under the name of the index.
    fn rows(&self, out: &Path) -> Vec<String> {
        let root = format!("{}/", self.0.join("root").display());
        let mut v: Vec<String> = columns(&out.join("2026-12.parquet"), &["engine", "text", "sources"]).flat_map(|b| {
            let all = col::<ListArray>(&b, "sources").clone();
            (0..b.num_rows()).map(|i| {
                let from = all.value(i);
                let from = from.as_any().downcast_ref::<StringArray>().unwrap().iter().flatten().map(|s| s.replace(&root, "")).collect::<Vec<_>>();
                format!("{} {} {}", col::<StringArray>(&b, "engine").value(i), col::<StringArray>(&b, "text").value(i), from.join(" "))
            }).collect::<Vec<_>>()
        }).collect();
        v.sort();
        v
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn table(out: &Path) -> impl Iterator<Item = RecordBatch> {
    let f = fs::File::open(out.join("meta/sessions.parquet")).unwrap();
    parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(f).unwrap().build().unwrap().map(|b| b.unwrap())
}

/// Rewrite the month batch by batch.
fn edit(out: &Path, f: impl Fn(RecordBatch) -> RecordBatch) {
    let p = out.join("2026-12.parquet");
    let b = month_reader(&p);
    let all: Vec<RecordBatch> = b.build().unwrap().map(|b| f(b.unwrap())).collect();
    let mut w = ArrowWriter::try_new(fs::File::create(&p).unwrap(), all[0].schema(), None).unwrap();
    for b in all {
        w.write(&b).unwrap();
    }
    w.close().unwrap();
}

/// Take the rows with this text out, as a run does whose rules no longer give them.
fn without(out: &Path, text: &str) {
    edit(out, |b| {
        let keep: BooleanArray = col::<StringArray>(&b, "text").iter().map(|t| Some(t != Some(text))).collect();
        arrow::compute::filter_record_batch(&b, &keep).unwrap()
    });
    manifest::build_at(out, &manifest::bangkok_month());
}

const P: &str = ".claude/projects/-w";

#[test]
fn rows_nothing_on_disk_gives_any_more_are_carried_over_and_no_others() {
    let h = Home::new("all");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    let backup = format!("claude-backup/projects/-w/{}.jsonl", uuid(6));
    h.write(&f(1), &[line(1, 1, "stays")]);
    h.write(&f(2), &[line(2, 1, "gone one"), line(2, 2, "gone two")]);
    h.write(&f(3), &[line(3, 1, "before"), line(3, 2, "same")]);
    h.write(&f(4), &[line(4, 1, "cut"), line(4, 2, "no row by today's rules")]);
    h.write(&format!("mirror/{}", f(5)), &[line(5, 1, "left out")]);
    // one message in two files that differ elsewhere: one row, whichever file is left
    h.write(&f(6), &[line(6, 1, "twice").replace("\"message\"", "\"cwd\":\"/a\",\"message\"")]);
    h.write(&backup, &[line(6, 1, "twice")]);
    // the last line had no newline yet when it was read
    h.write(&f(7), &[line(7, 1, "read early").trim_end().to_string()]);
    h.write(".gemini/tmp/x/chats/session-8.jsonl", &[line(8, 1, "gone gemini")]);
    let old = h.index("old", "old@name", &[], &[]);
    // an index from before #118 calls every one of them Claude
    edit(&old, |b| {
        let claude = StringArray::from(vec!["claude"; b.num_rows()]);
        put(b, "engine", claude)
    });

    fs::remove_file(h.path(&f(2))).unwrap();
    h.write(&f(3), &[line(3, 1, "after"), line(3, 2, "same")]);
    h.write(&f(4), &[line(4, 2, "no row by today's rules")]);
    fs::remove_file(h.path(&f(6))).unwrap();
    h.write(&f(7), &[line(7, 1, "read early")]);
    fs::remove_file(h.path(".gemini/tmp/x/chats/session-8.jsonl")).unwrap();
    let new = h.index("new", "t@x", &[], &["/mirror"]);
    without(&new, "no row by today's rules");
    without(&new, "read early");
    let fresh = h.rows(&new);

    let want = Carried { gone: 5, sessions: 3, read: 2, unread: 1, files: 3, lent: 0, renamed: renamed(), unread_in: folder(&h, &format!("mirror/{P}")), lacks: vec![] };
    let bytes = |d: &Path| fs::read(d.join("2026-12.parquet")).unwrap();
    let (old_was, new_was) = (bytes(&old), bytes(&new));
    assert_eq!(carry(&old, &new, 2, true).unwrap(), want);
    assert_eq!(bytes(&new), new_was, "a dry run writes nothing");

    assert_eq!(carry(&old, &new, 2, false).unwrap(), want);
    let mut all = fresh;
    assert!(all.contains(&format!("claude twice t@x:{backup}:1")), "said by the copy that is left: not missing");
    all.extend([format!("claude before t@x:{}:1", f(3)), format!("claude cut t@x:{}:1", f(4)), format!("claude gone one t@x:{}:1", f(2)),
                format!("claude gone two t@x:{}:2", f(2)), "gemini gone gemini t@x:.gemini/tmp/x/chats/session-8.jsonl:1".into()]);
    all.sort();
    assert_eq!(h.rows(&new), all);
    assert_eq!(bytes(&old), old_was, "the older index is only read");
    assert!(!new.join("_parts").exists());

    // once more: nothing is missing; and the next run of the index keeps the rows
    assert_eq!(carry(&old, &new, 2, false).unwrap().gone, 0);
    h.write(&f(9), &[line(9, 1, "later")]);
    h.index("new", "t@x", &[], &["/mirror"]);
    all.push(format!("claude later t@x:{}:1", f(9)));
    all.sort();
    assert_eq!(h.rows(&new), all);
}

/// What the fresh index leaves out by its own options is no loss: --kind, and the days it was made for.
#[test]
fn a_fresh_index_of_one_kind_or_of_some_days_takes_no_other_rows() {
    let h = Home::new("scope");
    let gemini = ".gemini/tmp/x/chats/session-1.jsonl";
    let (a, b) = (format!("{P}/{}.jsonl", uuid(1)), format!("{P}/{}.jsonl", uuid(2)));
    h.write(gemini, &[line(3, 1, "gone gemini")]);
    h.write(&a, &[line(1, 1, "gone claude"), line(1, 2, "of the next day").replace("12-01T", "12-02T")]);
    h.write(&b, &[line(2, 1, "stays")]);
    let old = h.index("old", "t@x", &[], &[]);
    fs::remove_file(h.path(gemini)).unwrap();
    fs::remove_file(h.path(&a)).unwrap();

    let claude = h.index("claude", "t@x", &["claude"], &[]);
    assert_eq!(carry(&old, &claude, 2, false).unwrap(), Carried { gone: 2, sessions: 1, unread: 1, files: 1, unread_in: folder(&h, ".gemini/tmp/x/chats"), ..Default::default() });
    let day = h.index("day", "t@x", &[], &[]);
    fs::write(day.join("_range"), "2026-12-01\t2026-12-01\t2026-12-01\n").unwrap();
    assert_eq!(carry(&old, &day, 2, true).unwrap(), Carried { gone: 2, sessions: 2, unread: 1, files: 2, unread_in: folder(&h, P), ..Default::default() });
}

/// The old index may go on while the fresh one is made and compared: what it read since is no loss, the next run reads it.
#[test]
fn rows_the_fresh_index_has_not_read_yet_are_no_loss() {
    let h = Home::new("later");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    h.write(&f(1), &[line(1, 1, "first")]);
    h.index("old", "t@x", &[], &[]);
    let new = h.index("new", "t@x", &[], &[]);
    std::io::Write::write_all(&mut fs::OpenOptions::new().append(true).open(h.path(&f(1))).unwrap(), line(1, 2, "grown since").as_bytes()).unwrap();
    h.write(&f(2), &[line(2, 1, "a new file")]);
    let old = h.index("old", "t@x", &[], &[]);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { unread: 2, unread_in: folder(&h, P), ..Default::default() });
    h.index("new", "t@x", &[], &[]);
    assert_eq!(h.rows(&new), h.rows(&old));
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried::default());
}

/// A file that the new index has not met at all can have lost lines by now, as when a session began while the command was at work
/// and was rewritten: the lines that it holds are read by the next run, and no run gives the others.
#[test]
fn a_file_the_fresh_index_has_not_met_is_looked_into() {
    let h = Home::new("unmet");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    h.write(&f(1), &[line(1, 1, "first")]);
    let new = h.index("new", "t@x", &[], &[]);
    h.write(&f(2), &[line(2, 1, "stays"), line(2, 2, "rewritten since")]);
    let old = h.index("old", "t@x", &[], &[]);
    h.write(&f(2), &[line(2, 1, "stays")]);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { gone: 1, sessions: 1, unread: 1, unread_in: folder(&h, P), ..Default::default() });
    h.index("new", "t@x", &[], &[]);
    assert_eq!(h.rows(&new), h.rows(&old));
}

/// An agent's home inside another's (a job of Claude with a Codex of its own) is read with the outer one, so `--kind claude` has it.
#[test]
fn a_home_inside_another_is_of_the_kind_of_both() {
    let h = Home::new("nested");
    let (inner, codex) = (format!(".claude/jobs/j/.codex/sessions/rollout-2026-12-01T01-00-00-{}.jsonl", uuid(1)), format!(".codex/sessions/rollout-2026-12-01T01-00-00-{}.jsonl", uuid(2)));
    let said = |n: u32| format!(r#"{{"timestamp":"2026-12-01T01:0{n}:00.000Z","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"c{n}"}}]}}}}"#) + "\n";
    h.write(&inner, &[said(1)]);
    h.write(&codex, &[said(2)]);
    h.write(&format!("{P}/{}.jsonl", uuid(3)), &[line(3, 1, "stays")]);
    let (all, claude) = (h.index("all", "t@x", &[], &[]), h.index("claude", "t@x", &["claude"], &[]));
    assert!(h.rows(&claude).iter().any(|r| r.starts_with("codex c1 ")), "{:?}", h.rows(&claude));
    [&inner, &codex].into_iter().for_each(|f| fs::remove_file(h.path(f)).unwrap());
    let new = h.index("new", "t@x", &["claude"], &[]);
    assert_eq!(carry(&claude, &new, 2, false).unwrap(), Carried { gone: 1, sessions: 1, files: 1, ..Default::default() });
    let new = h.index("newer", "t@x", &["claude"], &[]);
    assert_eq!(carry(&all, &new, 2, false).unwrap(), Carried { gone: 1, sessions: 1, unread: 1, files: 1, unread_in: folder(&h, ".codex/sessions"), ..Default::default() });
    assert_eq!(h.rows(&new), h.rows(&claude));
}

/// An old month that pyarrow or DuckDB wrote again (#143): the inside of a list is called `element` there, not `item`; and one
/// from before the model and token columns.
#[test]
fn an_old_month_another_tool_wrote_is_carried_over_too() {
    let h = Home::new("tool");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    h.write(&f(1), &[line(1, 1, "stays")]);
    h.write(&f(2), &[line(2, 1, "gone")]);
    let old = h.index("old", "t@x", &[], &[]);
    edit(&old, |b| {
        let newer = ["model", "msg_id", "out_tokens", "in_tokens", "cache_read", "cache_write"];
        let (fields, cols): (Vec<_>, Vec<ArrayRef>) = b.schema().fields().iter().zip(b.columns()).filter(|(f, _)| !newer.contains(&f.name().as_str()))
            .map(|(f, c)| match c.as_any().downcast_ref::<ListArray>() {
                Some(l) => {
                    let l = ListArray::new(Arc::new(Field::new("element", DataType::Utf8, true)), l.offsets().clone(), l.values().clone(), l.nulls().cloned());
                    (Arc::new(f.as_ref().clone().with_data_type(l.data_type().clone())), Arc::new(l) as ArrayRef)
                }
                None => (f.clone(), c.clone()),
            }).unzip();
        RecordBatch::try_new(Arc::new(Schema::new(fields)), cols).unwrap()
    });
    fs::remove_file(h.path(&f(2))).unwrap();
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { gone: 1, sessions: 1, files: 1, ..Default::default() });
    assert_eq!(h.rows(&new), [format!("claude gone t@x:{}:1", f(2)), format!("claude stays t@x:{}:1", f(1))]);
}

fn put(b: RecordBatch, name: &str, c: impl Array + 'static) -> RecordBatch {
    let at = b.schema().index_of(name).unwrap();
    let mut cols = b.columns().to_vec();
    cols[at] = Arc::new(c);
    RecordBatch::try_new(b.schema(), cols).unwrap()
}

/// The tool results: call, body and what was taken out of it.
fn results(out: &Path) -> Vec<String> {
    let mut v: Vec<String> = columns(&out.join("2026-12.parquet"), &["kind", "call_id", "body", "red"]).flat_map(|b| {
        (0..b.num_rows()).filter(|&i| text(&b, "kind", i) == "result").map(|i| ["call_id", "body", "red"].map(|c| text(&b, c, i)).join(" | ")).collect::<Vec<_>>()
    }).collect();
    v.sort();
    v
}

/// An index from before #105 holds a Codex result that is a list of blocks as JSON, with its images (#155).
#[test]
fn old_codex_results_come_along_as_the_text_they_are_today() {
    let h = Home::new("blocks");
    let codex = |n: u32, lines: &[(&str, &str)]| -> Vec<String> {
        let at = |min: usize, typ: &str, payload: String| format!(r#"{{"timestamp":"2026-12-01T{n:02}:{min:02}:00.000Z","type":"{typ}","payload":{payload}}}"#) + "\n";
        let mut v = vec![at(0, "session_meta", format!(r#"{{"id":"{}","cwd":"/w"}}"#, uuid(n)))];
        v.extend(lines.iter().enumerate().map(|(i, (call, out))| at(i + 1, "response_item", format!(r#"{{"type":"custom_tool_call_output","call_id":"{call}","output":{out}}}"#))));
        v
    };
    let f = |dir: &str, n: u32| format!("{dir}/sessions/2026/12/01/rollout-2026-12-01T00-00-00-{}.jsonl", uuid(n));
    let blocks = [
        ("image", r#"[{"type":"input_text","text":"seen"},{"type":"input_image","image_url":"data:image/png;base64,AAAA"}]"#),
        ("ids", r#"[{"id":1}]"#),
        ("secret", r#"[{"type":"input_text","text":"password = \"hunter2hunter2\""}]"#),
        ("cut", r#"[{"type":"input_text","text":"whole"}]"#),
        ("server", r#""[{\"type\":\"text\",\"text\":\"an MCP answer is a string\"}]""#),
    ];
    h.write(&f(".codex", 1), &codex(1, &blocks));
    // the same message in two files whose lines differ: the one goes whose line the old row has, the first by its path
    let both = codex(2, &[("both", r#"[{"type":"input_text","text":"said once"}]"#)]);
    h.write(&f(".codex-b", 2), &both);
    h.write(&f(".codex", 2), &both.iter().map(|l| l.replace(r#","payload""#, r#","ordinal":1,"payload""#)).collect::<Vec<_>>());
    // a Claude result that only looks like one is what the tool printed
    let printed = r#"[{\"type\":\"text\",\"text\":\"printed\"}]"#;
    h.write(&format!("{P}/{}.jsonl", uuid(3)), &[format!(
        r#"{{"type":"user","sessionId":"{}","timestamp":"2026-12-01T03:01:00.000Z","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"printed","content":"{printed}"}}]}}}}"#, uuid(3)) + "\n"]);
    h.write(&format!("{P}/{}.jsonl", uuid(4)), &[line(4, 1, "stays")]);
    let old = h.index("old", "t@x", &[], &[]);
    edit(&old, |b| {
        let raw = |i: usize| match text(&b, "call_id", i) {
            "both" => Some(r#"[{"type":"input_text","text":"said once"}]"#),
            "cut" => Some(r#"[{"type":"input_text","text":"wh"#),
            "server" => Some(text(&b, "body", i)),
            call => blocks.iter().find(|x| x.0 == call).map(|x| x.1).or(col::<StringArray>(&b, "body").is_valid(i).then(|| text(&b, "body", i))),
        };
        let body = StringArray::from_iter((0..b.num_rows()).map(raw));
        let red = StringArray::from_iter((0..b.num_rows()).map(|i| (text(&b, "call_id", i) == "image").then_some("jwt")));
        put(put(b, "body", body), "red", red)
    });
    for p in [f(".codex", 1), f(".codex-b", 2), format!("{P}/{}.jsonl", uuid(3))] {
        fs::remove_file(h.path(&p)).unwrap();
    }
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!(results(&new), ["both | said once | "]);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { gone: 6, sessions: 2, files: 3, ..Default::default() });
    assert_eq!(results(&new), [
        "both | said once | ",
        r#"cut | [{"type":"input_text","text":"wh | "#,
        r#"ids | [{"id":1}] | "#,
        "image | seen | jwt",
        r#"printed | [{"type":"text","text":"printed"}] | "#,
        r#"secret | password = "[password:hunt…14]" | password"#,
        r#"server | [{"type":"text","text":"an MCP answer is a string"}] | "#,
    ]);
}

/// A release before v26.12.23 left the session of a row empty when no line before it named one (#147).
fn without_a_session(out: &Path) {
    edit(out, |b| {
        let none = StringArray::from(vec![""; b.num_rows()]);
        put(b, "sid", none)
    });
}

/// (text, session, how many copies) of each row, and (session, rows) of the session table.
fn whose(out: &Path) -> (Vec<String>, Vec<String>) {
    let mut v: Vec<String> = columns(&out.join("2026-12.parquet"), &["text", "sid", "sources"]).flat_map(|b| {
        let n = col::<ListArray>(&b, "sources").clone();
        (0..b.num_rows()).map(|i| format!("{} {} {}", text(&b, "text", i), text(&b, "sid", i).get(7..8).unwrap_or("-"), n.value(i).len())).collect::<Vec<_>>()
    }).collect();
    let mut s: Vec<String> = table(out).flat_map(|b| {
        (0..b.num_rows()).map(|i| format!("{} {}", text(&b, "sid", i).get(7..8).unwrap_or("-"), col::<Int64Array>(&b, "n_rows").value(i))).collect::<Vec<_>>()
    }).collect();
    v.sort();
    s.sort();
    (v, s)
}

#[test]
fn a_row_without_a_session_is_of_the_one_its_file_is_named_for() {
    let h = Home::new("nosid");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    // a line that names no session, and nothing before it does; the mirror has it with other bytes
    let bare = |n: u32, t: &str| line(n, 1, t).replace(&format!(r#""sessionId":"{}","#, uuid(n)), "");
    let mirrored = |s: String| s.replace(r#""type":"user","#, r#""type":"user","n":1,"#);
    h.write(&f(1), &[bare(1, "asked")]);
    let old = h.index("old", "t@x", &[], &[]);
    without_a_session(&old);
    h.write(&format!("mirror/{}", f(1)), &[mirrored(bare(1, "asked"))]);
    h.index("old", "t@x", &[], &[]);
    assert_eq!(whose(&old), (vec!["asked 1 2".to_string()], vec!["1 1".to_string()]), "one message, and it says whose it is");

    // an older index with both copies in one row: the one it was read from is deleted, the fresh index has the other
    without_a_session(&old);
    fs::remove_file(h.path(&f(1))).unwrap();
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!(carry(&old, &new, 2, false).unwrap().gone, 0);
    assert_eq!(whose(&new).0, ["asked 1 1"]);

    // the same words at the same time in two sessions were one row: it goes to the first of them, and the other has its own
    h.write(&f(2), &[bare(2, "same").replace("T02", "T03")]);
    h.write(&f(3), &[mirrored(bare(3, "same"))]);
    let old = h.index("old2", "t@x", &[], &["/mirror"]);
    assert_eq!(whose(&old).0, ["same 2 1", "same 3 1"]);
    edit(&old, |b| {
        let mut both = ListBuilder::new(StringBuilder::new());
        for n in [2, 3] {
            both.values().append_value(format!("t@x:{}:1", h.path(&f(n)).display()));
        }
        both.append(true);
        let cols = b.schema().fields().iter().zip(b.columns()).map(|(f, c)| if f.name() == "sources" { Arc::new(both.finish_cloned()) } else { c.slice(0, 1) }).collect();
        RecordBatch::try_new(b.schema(), cols).unwrap()
    });
    without_a_session(&old);
    manifest::build_at(&old, &manifest::bangkok_month());
    fs::remove_file(h.path(&f(2))).unwrap();
    let new = h.index("new2", "t@x", &[], &["/mirror"]);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { gone: 1, sessions: 1, files: 1, ..Default::default() });
    assert_eq!(whose(&new), (vec!["same 2 1".into(), "same 3 1".into()], vec!["2 1".into(), "3 1".into()]));
}

/// The files a row came from are read with the row's own machine name, whatever they look like: an index of a relative --root
/// has paths without a slash before them.
#[test]
fn rows_of_relative_paths_keep_their_files() {
    let h = Home::new("relative");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    h.write(&f(1), &[line(1, 1, "goes")]);
    h.write(&f(2), &[line(2, 1, "stays")]);
    let old = h.index("old", "old@name", &[], &[]);
    let root = format!("{}/", h.path("").display()).replace("//", "/");
    let relative = |out: &Path| edit(out, |b| {
        let (mut from, copies) = (ListBuilder::new(StringBuilder::new()), parse::merge::Copies::new(&b));
        for i in 0..b.num_rows() {
            copies.at(i).for_each(|(p, l)| from.values().append_value(format!("old@name:{}:{l}", p.strip_prefix(&root).unwrap_or(p))));
            from.append(true);
        }
        let from: ArrayRef = Arc::new(from.finish());
        RecordBatch::try_new(b.schema(), b.schema().fields().iter().zip(b.columns()).map(|(f, c)| if f.name() == "sources" { from.clone() } else { c.clone() }).collect()).unwrap()
    });
    relative(&old);
    let copies = |out: &Path| h.rows(out).into_iter().map(|r| r.replace(&root, "")).collect::<Vec<_>>();
    assert_eq!(copies(&old), [format!("claude goes old@name:{}:1", f(1)), format!("claude stays old@name:{}:1", f(2))]);
    // a run that writes the month again under the name of today
    h.write(&f(3), &[line(3, 1, "new")]);
    h.index("old", "old@name", &[], &[]);
    assert_eq!(copies(&old).len(), 3);
    assert!(copies(&old).iter().all(|r| r.contains("old@name:")), "{:?}", copies(&old));
    // and carry, where nothing else knows of the file
    relative(&old);
    fs::remove_file(h.path(&f(1))).unwrap();
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!(carry(&old, &new, 2, false).unwrap().gone, 1);
    assert!(copies(&new).contains(&format!("claude goes t@x:{}:1", f(1))), "{:?}", copies(&new));
}

/// meta/sessions.parquet: session, files on disk, title and project of each.
fn sessions(out: &Path) -> Vec<String> {
    let mut v: Vec<String> = table(out).flat_map(|b| {
        (0..b.num_rows()).map(|i| {
            let n = col::<Int64Array>(&b, "copies").value(i);
            format!("{} {n} {} {}", &text(&b, "sid", i)[7..8], text(&b, "title", i), text(&b, "proj", i))
        }).collect::<Vec<_>>()
    }).collect();
    v.sort();
    v
}
pub(crate) fn title(n: u32, t: &str) -> String {
    format!(r#"{{"type":"ai-title","aiTitle":"{t}","sessionId":"{}"}}"#, uuid(n)) + "\n"
}

/// A session whose file is gone keeps its row, with the title that only OLD has: also in an index that took its rows over
/// before that was so (#146).
#[test]
fn sessions_of_deleted_files_come_along_with_what_only_the_old_index_knows() {
    let h = Home::new("sessions");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    h.write(&f(1), &[line(1, 1, "stays"), title(1, "One")]);
    h.write(&f(2), &[line(2, 1, "gone"), title(2, "Two")]);
    h.write(&f(3), &[line(3, 1, "gone since"), title(3, "Three")]);
    let old = h.index("old", "old@name", &[], &[]);
    fs::remove_file(h.path(&f(2))).unwrap();
    h.index("old", "old@name", &[], &[]);
    fs::remove_file(h.path(&f(3))).unwrap();
    assert_eq!(sessions(&old), ["1 1 One -w", "2 0 Two -w", "3 1 Three -w"], "OLD has not run since the last one was deleted");

    let new = h.index("new", "t@x", &[], &[]);
    let want = Carried { gone: 2, sessions: 2, files: 2, renamed: renamed(), ..Default::default() };
    assert_eq!(carry(&old, &new, 2, true).unwrap(), want);
    assert!(!new.join("_gone.tsv").exists(), "a dry run writes nothing");
    assert_eq!(carry(&old, &new, 2, false).unwrap(), want);
    let all = ["1 1 One -w", "2 0 Two -w", "3 0 Three -w"];
    assert_eq!(sessions(&new), all);

    // as the version before left it: every row is there, the sessions are not
    fs::remove_file(new.join("_gone.tsv")).unwrap();
    fs::remove_file(new.join("meta/sessions.parquet")).unwrap();
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { files: 2, renamed: renamed(), ..Default::default() });
    assert_eq!(sessions(&new), all);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { renamed: renamed(), ..Default::default() }, "nothing is left to take over");
    assert_eq!(sessions(&new), all);

    // a file that comes back is not read again: its lines are known, its title is the one it had
    h.write(&f(3), &[line(3, 1, "gone since"), title(3, "Three")]);
    h.index("new", "t@x", &[], &[]);
    assert_eq!(sessions(&new), ["1 1 One -w", "2 0 Two -w", "3 1 Three -w"]);
}

/// The project folder of a session is renamed: its lines are known, so its file is not read again, and the file that said
/// its title is gone. Another is written anew without the line that said it (#146).
#[test]
fn a_session_that_moved_or_was_rewritten_keeps_its_title() {
    let h = Home::new("moved");
    let f = |dir: &str, n: u32| format!(".claude/projects/{dir}/{}.jsonl", uuid(n));
    let body = [line(1, 1, "hello"), title(1, "One")];
    h.write(&f("-w", 1), &body);
    h.write(&f("-w", 2), &[line(2, 1, "hello"), title(2, "Two")]);
    let out = h.index("out", "t@x", &[], &[]);
    fs::remove_file(h.path(&f("-w", 1))).unwrap();
    h.write(&f("-new", 1), &body);
    h.write(&f("-w", 2), &[line(2, 2, "written anew")]);
    h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), ["1 1 One -new", "2 1 Two -w"]);
}

/// The title an older index shows comes along, wherever it has it from: a state it wrote after the file came back, which says
/// less than the one before; a file that was rewritten without it; an index older than one that was already carried over; and
/// when another file still has every message.
#[test]
fn a_title_that_an_older_index_shows_comes_along() {
    let h = Home::new("titles");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    let body = |n: u32| [line(n, 1, "hello"), title(n, "T")];
    (1..=4).for_each(|n| h.write(&f(n), &body(n)));
    h.write(&format!("mirror/{}", f(4)), &[line(4, 1, "hello")]);
    let oldest = h.index("oldest", "old@name", &[], &[]);
    let old = h.index("old", "old@name", &[], &[]);
    // 1 was gone once, and is gone for good now; what an older release wrote of it when it was back
    fs::copy(old.join("_state.tsv"), old.join("_gone.tsv")).unwrap();
    let mut st = state::load(&old);
    st.values_mut().for_each(|s| s.ctx.meta = Default::default());
    st.retain(|p, _| p.contains(&uuid(1)));
    state::save(&old, &st);
    for n in [1, 3, 4] {
        fs::remove_file(h.path(&f(n))).unwrap();
    }
    h.write(&f(2), &[line(2, 2, "written anew")]);
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { gone: 3, sessions: 2, files: 4, renamed: renamed(), ..Default::default() });
    let all = ["1 0 T -w", "2 1 T -w", "3 0 T -w", "4 1 T -w"];
    assert_eq!(sessions(&new), all);

    // the index carried over first knows no title
    let mut gone = state::load_gone(&new);
    gone.values_mut().flatten().for_each(|s| s.ctx.meta = Default::default());
    let less = h.index("less", "t@x", &[], &[]);
    state::keep_gone(&less, gone, &HashMap::new(), state::then);
    assert_eq!(carry(&oldest, &less, 2, false).unwrap(), Carried { gone: 3, sessions: 2, files: 4, renamed: renamed(), ..Default::default() });
    assert_eq!(sessions(&less), all);
    assert_eq!(carry(&oldest, &less, 2, false).unwrap(), Carried { renamed: renamed(), ..Default::default() });
}

/// The rows are found first and picked up later, by their place in the month files: no run may write those in between.
#[test]
fn an_index_that_is_being_written_is_not_carried_over() {
    let h = Home::new("busy");
    h.write(&format!("{P}/{}.jsonl", uuid(1)), &[line(1, 1, "gone")]);
    let old = h.index("old", "t@x", &[], &[]);
    fs::remove_file(h.path(&format!("{P}/{}.jsonl", uuid(1)))).unwrap();
    h.write(&format!("{P}/{}.jsonl", uuid(2)), &[line(2, 1, "stays")]);
    let new = h.index("new", "t@x", &[], &[]);
    let run = crate::try_lock_out(&old).unwrap();
    for dry in [true, false] {
        assert!(carry(&old, &new, 2, dry).unwrap_err().contains("is writing"));
    }
    drop(run);
    assert_eq!(carry(&old, &new, 2, false).unwrap().gone, 1);
    assert!(crate::try_lock_out(&old).is_ok(), "let go when it is done");
}

#[test]
fn a_wrong_folder_is_an_error() {
    let h = Home::new("errors");
    h.write(&format!("{P}/{}.jsonl", uuid(1)), &[line(1, 1, "stays")]);
    let new = h.index("new", "t@x", &[], &[]);
    let err = |old: &Path, out: &Path| carry(old, out, 1, false).unwrap_err();
    assert!(err(&h.0.join("nothing"), &new).starts_with("no month files in "));
    assert!(err(&new, &h.0.join("nothing")).contains("_state.tsv"));
    assert_eq!(err(&new, &h.0.join("root/../new")), "the older index and --out are the same folder");
}

#[path = "carry_known_tests.rs"]
mod known;
#[path = "carry_lost_tests.rs"]
mod lost;
