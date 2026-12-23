use super::*;

/// A fresh, empty directory under the system temp dir.
pub fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("relic-scan-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// The rows of a run on their way to its months, in a folder that need not be there.
fn spiller(parts: &Path) -> Spiller {
    fs::create_dir_all(parts).unwrap();
    Spiller::new(parts, 0)
}

/// As a run does with one month: it is merged, then put in its place. Its rows, and the new ones that went in.
fn place(out: &Path, m: merge::Merged) -> (usize, usize) {
    let n = (m.rows, m.copies);
    publish(out, &[m]);
    n
}
pub fn merge_month(parts: &Path, month: &str, out: &Path, agent: &str) -> (usize, usize) {
    fs::create_dir_all(out).unwrap();
    place(out, super::merge_month(parts, month, out, agent))
}
pub fn merge_month_in_groups(parts: &Path, month: &str, out: &Path, agent: &str, group: usize, by_day: bool) -> (usize, usize) {
    fs::create_dir_all(out).unwrap();
    let was = crate::manifest::stamp(&out.join(format!("{month}.parquet"))).ok();
    place(out, merge::merge_month_in_groups(parts, month, out, agent, group, by_day, was))
}
pub(super) fn merge_month_partial(parts: &Path, month: &str, out: &Path, agent: &str, group: usize) -> Option<(usize, merge::Partial)> {
    fs::create_dir_all(out).unwrap();
    let was = crate::manifest::stamp(&out.join(format!("{month}.parquet"))).ok();
    let (m, p) = merge::merge_month_partial(parts, month, out, agent, group, was)?;
    Some((place(out, m).0, p))
}

/// Claude-shaped lines: user text, assistant text + thinking + a tool call, a tool result, a line with no
/// time, a broken line, CRLF and a lone CR ending.
pub fn lines(day: u32, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        let ts = format!("2026-07-{day:02}T0{}:{:02}:00.000Z", i % 10, i % 60);
        s += &format!(r#"{{"type":"user","sessionId":"s1","timestamp":"{ts}","message":{{"role":"user","content":"hello {i}"}}}}"#);
        s += "\n";
        s += &format!(r#"{{"type":"assistant","sessionId":"s1","timestamp":"{ts}","message":{{"role":"assistant","content":[{{"type":"thinking","thinking":"hmm {i}"}},{{"type":"text","text":"hi {i}"}},{{"type":"tool_use","id":"t{day}-{i}","name":"Bash","input":{{"command":"ls"}}}}]}}}}"#);
        s += "\r\n";
        s += &format!(r#"{{"type":"user","sessionId":"s1","timestamp":"{ts}","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t{day}-{i}","content":"ok {i}","is_error":{}}}]}}}}"#, i % 3 == 0);
        s += "\r";
        s += &format!(r#"{{"type":"user","sessionId":"s1","message":{{"role":"user","content":"no time {i}"}}}}"#);
        s += "\n{not json\n";
    }
    s
}

fn rows_of(path: &str, chunk: usize) -> (Vec<String>, Ctx) {
    let st = Stats::default();
    let mut v = vec![];
    let c = parse_file_chunked(path, &Ctx::default(), false, &st, &mut |r| {
        v.push(format!("{}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{}", r.month, r.s, r.h, r.idx, r.role, r.text, r.kind, r.body, r.err, r.line))
    }, chunk).unwrap();
    (v, c)
}

#[test]
fn split_lines_like_python() {
    assert_eq!(split_lines(b"a\nb\r\nc\rd"), vec![&b"a\n"[..], b"b\r\n", b"c\r", b"d"]);
    assert_eq!(split_lines(b""), Vec::<&[u8]>::new());
    assert_eq!(split_lines(b"\n\n"), vec![&b"\n"[..], b"\n"]);
}

#[test]
fn complete_keeps_a_json_tail_only() {
    assert_eq!(complete(b"{}\n{\"a\":1}"), b"{}\n{\"a\":1}");
    assert_eq!(complete(b"{}\n{\"a\":"), b"{}\n");
    assert_eq!(complete(b"{\"a\":"), b"");
    assert_eq!(complete(b"{}"), b"{}");
}

#[test]
fn any_chunk_size_gives_the_same_rows() {
    let d = tmp("chunks");
    let p = d.join("a.jsonl");
    // a half-written last line (not JSON): it must be left for the next run at every chunk size
    fs::write(&p, lines(1, 40) + r#"{"type":"user","sessionId":"s1""#).unwrap();
    let p = p.to_str().unwrap();
    let (whole, c0) = rows_of(p, usize::MAX >> 1);
    assert!(whole.len() > 100, "the fixture must produce rows, got {}", whole.len());
    for chunk in [1, 2, 3, 7, 64, 333, 4096] {
        let (v, c) = rows_of(p, chunk);
        assert_eq!(v, whole, "chunk {chunk}");
        assert_eq!((c.offset, c.lines, &c.session, c.last_ms), (c0.offset, c0.lines, &c0.session, c0.last_ms), "chunk {chunk}");
    }
    let _ = fs::remove_dir_all(&d);
}

/// Every row of a month file, as text, in file order.
pub fn month_rows(p: &Path) -> Vec<String> {
    let r = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(p).unwrap()).unwrap().build().unwrap();
    let mut out = vec![];
    for b in r {
        let b = b.unwrap();
        for i in 0..b.num_rows() {
            let cols: Vec<String> = b.columns().iter()
                .map(|c| arrow::util::display::ArrayFormatter::try_new(c.as_ref(), &Default::default()).unwrap().value(i).to_string())
                .collect();
            out.push(cols.join("|"));
        }
    }
    out
}

/// These columns of a parquet file, a line of text per row.
pub fn table(p: &Path, cols: &[&str]) -> Vec<String> {
    let b = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(p).unwrap()).unwrap();
    b.build().unwrap().map(|b| b.unwrap()).flat_map(|b| {
        let show = |c: &str, i| arrow::util::display::ArrayFormatter::try_new(b.column_by_name(c).unwrap().as_ref(), &Default::default()).unwrap().value(i).to_string();
        (0..b.num_rows()).map(|i| cols.iter().map(|c| show(c, i)).collect::<Vec<_>>().join("|")).collect::<Vec<_>>()
    }).collect()
}

/// The machine names in a month file: in `machines`, and before the path in `sources`.
pub fn names(p: &Path) -> Vec<String> {
    let r = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(p).unwrap()).unwrap().build().unwrap();
    let mut out = std::collections::BTreeSet::new();
    for b in r.map(|b| b.unwrap()) {
        for c in ["machines", "sources"] {
            let all = b.column_by_name(c).unwrap().as_any().downcast_ref::<arrow::array::ListArray>().unwrap();
            let all = all.values().as_any().downcast_ref::<StringArray>().unwrap();
            out.extend(all.iter().flatten().map(|x| x.split(":/").next().unwrap().to_string()));
        }
    }
    out.into_iter().collect()
}

#[test]
fn incremental_equals_cold() {
    let d = tmp("incr");
    let src = d.join("s.jsonl");
    let sp = src.to_str().unwrap().to_string();
    let job = |ctx: Ctx| Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx };
    // incremental: three runs over a growing file (the second cut mid-line)
    let full = lines(2, 30) + &lines(3, 30);
    let cut = full.len() / 2;
    fs::write(&src, &full[..cut]).unwrap();
    let inc = d.join("inc");
    let c1 = run(vec![job(Ctx::default())], &inc, "t@x", 2, false, false, None)[&sp].clone();
    assert!(c1.offset <= cut as u64 && c1.offset > 0);
    fs::write(&src, &full[..cut + 1000]).unwrap();
    let c2 = run(vec![job(c1)], &inc, "t@x", 2, false, false, None)[&sp].clone();
    fs::write(&src, &full).unwrap();
    let c3 = run(vec![job(c2)], &inc, "t@x", 2, false, false, None)[&sp].clone();
    // cold: the whole file at once
    let cold = d.join("cold");
    let c = run(vec![job(Ctx::default())], &cold, "t@x", 2, false, false, None)[&sp].clone();
    assert_eq!((c3.offset, c3.lines, c3.last_ms), (c.offset, c.lines, c.last_ms));
    let mut months: Vec<String> = fs::read_dir(&cold).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".parquet")).collect();
    months.sort();
    assert!(!months.is_empty());
    for m in months {
        let (a, b) = (month_rows(&inc.join(&m)), month_rows(&cold.join(&m)));
        assert!(!b.is_empty());
        assert_eq!(a, b, "{m}");
    }
    let _ = fs::remove_dir_all(&d);
}

/// The month's file goes away, or an older copy takes its place, after the merge has compared it with its entry and before it reads it.
#[test]
fn the_file_that_was_checked_is_the_one_that_is_merged() {
    let d = tmp("checked");
    let (a, b, c, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("c.jsonl"), d.join("out"));
    let job = |p: &Path| vec![Job { path: p.display().to_string(), size: 1, verdict: String::new(), ctx: Ctx::default() }];
    for (day, p) in [(2, &a), (3, &b), (4, &c)] {
        fs::write(p, lines(day, 5)).unwrap();
    }
    let f = out.join("2026-07.parquet");
    run(job(&a), &out, "t@x", 2, false, false, None);
    let older = fs::read(&f).unwrap();
    run(job(&b), &out, "t@x", 2, false, false, None);
    let (whole, was) = (fs::read(&f).unwrap(), crate::manifest::stamp(&f).ok());
    run(job(&c), &d.join("other"), "t@x", 2, false, true, None);
    let merged = || merge::merge_month_in_groups(&d.join("other/_parts"), "2026-07", &out, "t@x", usize::MAX, true, was);
    let stops = |f: &dyn Fn()| std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err();
    fs::remove_file(&f).unwrap();
    assert!(stops(&|| publish(&out, &[merged()])) && !f.exists());
    fs::write(&f, &older).unwrap();
    assert!(stops(&|| publish(&out, &[merged()])) && fs::read(&f).unwrap() == older);
    // it was read whole before it went away: all that it had is in the merged one
    fs::write(&f, &whole).unwrap();
    let was = crate::manifest::stamp(&f).ok();
    let m = merge::merge_month_in_groups(&d.join("other/_parts"), "2026-07", &out, "t@x", usize::MAX, true, was);
    fs::remove_file(&f).unwrap();
    publish(&out, &[m]);
    assert!(month_rows(&f).len() > lines(2, 5).lines().count() * 2);
    let _ = fs::remove_dir_all(&d);
}

/// What a failed run wrote is of no use to anybody; on a full disk it would keep the disk full until the next run.
#[test]
fn a_failed_run_takes_its_own_files_away() {
    let d = tmp("failed-run");
    let (src, out) = (d.join("s.jsonl"), d.join("out"));
    fs::write(&src, lines(2, 10)).unwrap();
    let run = || run(vec![Job { path: src.display().to_string(), size: 1, verdict: String::new(), ctx: Ctx::default() }], &out, "t@x", 2, false, false, None);
    let files = || {
        let mut f: Vec<String> = fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        f.sort();
        f
    };
    fs::create_dir_all(out.join("2026-07.parquet.part/x")).unwrap(); // a folder where the merge makes its file
    assert!(std::panic::catch_unwind(run).is_err());
    assert_eq!(files(), Vec::<String>::new());
    // one that was killed could not: the part that it was writing is not read, and its month goes when the next one begins
    fs::create_dir_all(out.join("_parts/2026-07")).unwrap();
    fs::write(out.join("_parts/2026-07/t07-00000.arrow"), "ARROW1").unwrap();
    fs::write(out.join("2026-05.parquet.part"), "PAR1").unwrap();
    let lock = || {
        drop(crate::try_lock_out(&out).unwrap());
        fs::remove_file(out.join(".lock")).unwrap();
        files()
    };
    assert_eq!(lock(), ["2026-05.parquet.part", "_parts"], "a folder without a state is no index: what it has is somebody's own");
    fs::write(out.join("_state.tsv"), "").unwrap();
    assert_eq!(lock(), ["_state.tsv"]);
    fs::remove_file(out.join("_state.tsv")).unwrap();
    run();
    assert_eq!(files(), ["2026-07.parquet", "_unsealed.tsv"], "and that its month is not sealed yet");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_range_keeps_exactly_its_days() {
    let d = tmp("range-rows");
    let src = d.join("s.jsonl");
    // each day's lines unique: two identical lines are one row (the first copy), so a day would lose its own
    let day_lines = |d: u32| lines(d, 30).replace("no time ", &format!("no time {d}-"));
    fs::write(&src, day_lines(2) + &day_lines(3) + &day_lines(4)).unwrap();
    let sp = src.to_str().unwrap().to_string();
    let job = || Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx: Ctx::default() };
    let (all, day) = (d.join("all"), d.join("day"));
    let c_all = run(vec![job()], &all, "t@x", 2, false, false, None)[&sp].clone();
    let g = crate::range::Range::from_args(None, Some("2026-07-03"), None, None).unwrap().unwrap();
    let c_day = run(vec![job()], &day, "t@x", 2, false, false, Some(&g))[&sp].clone();
    assert_eq!(c_day.offset, c_all.offset, "a range still reads the whole file, so the next run starts at its end");
    let want: Vec<String> = month_rows(&all.join("2026-07.parquet")).into_iter().filter(|r| r.contains("2026-07-03T")).collect();
    assert!(!want.is_empty());
    assert_eq!(month_rows(&day.join("2026-07.parquet")), want);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn mirrors_fold_empty_thinking_stays_and_omp_results_are_tools_only() {
    let d = tmp("fixes");
    // the same two lines in two homes, except the mirror recorded another cwd: the hashes differ, the messages do not
    let lines_in = |cwd: &str| {
        format!(r#"{{"type":"user","sessionId":"m1","cwd":"{cwd}","timestamp":"2026-07-05T01:00:00.000Z","message":{{"role":"user","content":"same words"}}}}"#)
            + "\n"
            + &format!(r#"{{"type":"assistant","sessionId":"m1","cwd":"{cwd}","timestamp":"2026-07-05T01:00:01.000Z","message":{{"role":"assistant","content":[{{"type":"thinking","thinking":"","signature":"abc"}},{{"type":"tool_use","id":"tu1","name":"Bash","input":{{"command":"ls"}}}}]}}}}"#)
            + "\n"
    };
    let (a, b, o) = (d.join("home/m1.jsonl"), d.join("mirror/m1.jsonl"), d.join(".omp/s1.jsonl"));
    for p in [&a, &b, &o] {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
    }
    fs::write(&a, lines_in("/home/x/repo")).unwrap();
    fs::write(&b, lines_in("/Users/x/repo")).unwrap();
    // omp writes a tool result as a message of its own
    fs::write(&o, r#"{"type":"message","id":"x1","timestamp":"2026-07-05T02:00:00.000Z","message":{"role":"toolResult","toolCallId":"c1","toolName":"glob","content":[{"type":"text","text":"found 3 files"}],"isError":false}}"#.to_string() + "\n").unwrap();
    let job = |p: &PathBuf| Job { path: p.to_str().unwrap().to_string(), size: fs::metadata(p).unwrap().len(), verdict: String::new(), ctx: Ctx::default() };
    let out = d.join("out");
    run(vec![job(&a), job(&b), job(&o)], &out, "t@x", 2, false, false, None);
    let rows = month_rows(&out.join("2026-07.parquet"));
    let user: Vec<&String> = rows.iter().filter(|r| r.contains("|same words|")).collect();
    assert_eq!(user.len(), 1, "the mirrored message is one row: {rows:#?}");
    assert!(user[0].contains("home/m1.jsonl:1") && user[0].contains("mirror/m1.jsonl:1"), "both copies stay in sources: {}", user[0]);
    assert_eq!(rows.iter().filter(|r| r.contains("|tu1|")).count(), 1, "the mirrored tool call is one row");
    let think: Vec<&String> = rows.iter().filter(|r| r.starts_with("thinking|")).collect();
    assert_eq!(think.len(), 1, "a signature-only thinking block is a thinking row");
    assert!(think[0].contains("|thinking|") && think[0].contains("|2026-07-05T01:00:01.000Z|"), "{}", think[0]);
    assert!(!rows.iter().any(|r| r.contains("toolResult")), "an omp tool result is not a text row: {rows:#?}");
    let omp: Vec<&String> = rows.iter().filter(|r| r.contains("found 3 files")).collect();
    assert_eq!(omp.len(), 1);
    assert!(omp[0].starts_with("tools|") && omp[0].contains("|result|c1|glob|"), "{}", omp[0]);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn model_msg_id_and_out_tokens_once_per_response() {
    let d = tmp("model");
    let (c, m, x, o) = (d.join(".claude/p/c1.jsonl"), d.join("mirror/.claude/p/c1.jsonl"), d.join(".codex/rollout-x.jsonl"), d.join(".omp/o1.jsonl"));
    for p in [&c, &m, &x, &o] {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
    }
    // Claude: one response written as two lines (thinking, then text and a tool call), usage repeated on both
    let msg = |content: &str, out: i64| format!(r#"{{"type":"assistant","sessionId":"c1","timestamp":"2026-07-06T01:00:01.000Z","message":{{"id":"msg_A","model":"claude-opus-4-8","role":"assistant","content":[{content}],"usage":{{"input_tokens":3,"output_tokens":{out},"cache_read_input_tokens":100,"cache_creation_input_tokens":5}}}}}}"#);
    let claude = format!(r#"{{"type":"user","sessionId":"c1","timestamp":"2026-07-06T01:00:00.000Z","message":{{"role":"user","content":"go"}}}}"#)
        + "\n" + &msg(r#"{"type":"thinking","thinking":"plan"}"#, 7) + "\n"
        + &msg(r#"{"type":"text","text":"done"},{"type":"tool_use","id":"tu9","name":"Bash","input":{}}"#, 40) + "\n";
    fs::write(&c, &claude).unwrap();
    fs::write(&m, &claude).unwrap(); // a mirror: the same response again, counted once
    // Codex: the model is named per turn; its messages and calls carry none
    fs::write(&x, [
        r#"{"type":"session_meta","timestamp":"2026-07-06T02:00:00.000Z","payload":{"id":"x1"}}"#,
        r#"{"type":"turn_context","timestamp":"2026-07-06T02:00:01.000Z","payload":{"model":"gpt-6-astra"}}"#,
        r#"{"type":"response_item","timestamp":"2026-07-06T02:00:02.000Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"ask"}]}}"#,
        r#"{"type":"response_item","timestamp":"2026-07-06T02:00:03.000Z","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"answer"}]}}"#,
        r#"{"type":"response_item","timestamp":"2026-07-06T02:00:04.000Z","payload":{"type":"function_call","call_id":"fc1","name":"shell","arguments":"{}"}}"#,
        r#"{"type":"response_item","timestamp":"2026-07-06T02:00:05.000Z","payload":{"type":"function_call_output","call_id":"fc1","output":"ok"}}"#,
    ].join("\n") + "\n").unwrap();
    // omp: responseId and usage.output
    fs::write(&o, r#"{"type":"message","id":"o1","timestamp":"2026-07-06T03:00:00.000Z","message":{"role":"assistant","model":"glm-5.3","responseId":"msg_O","usage":{"input":11,"output":692,"cacheRead":50,"cacheWrite":2},"content":[{"type":"text","text":"omp says"}]}}"#.to_string() + "\n").unwrap();
    let job = |p: &PathBuf| Job { path: p.to_str().unwrap().to_string(), size: fs::metadata(p).unwrap().len(), verdict: String::new(), ctx: Ctx::default() };
    let out = d.join("out");
    run(vec![job(&c), job(&m), job(&x), job(&o)], &out, "t@x", 2, false, false, None);
    let r = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(out.join("2026-07.parquet")).unwrap()).unwrap().build().unwrap();
    let mut rows: Vec<(String, String, String, String, String, Option<i64>)> = vec![];
    for b in r {
        let b = b.unwrap();
        let s = |n: &str| merge::col_str(&b, n).clone();
        let (who, text, body, model, id) = (s("role"), s("text"), s("body"), s("model"), s("msg_id"));
        let kind = s("kind");
        let tok = b.column_by_name("out_tokens").unwrap().as_any().downcast_ref::<Int64Array>().unwrap().clone();
        for i in 0..b.num_rows() {
            let what = if kind.is_null(i) || kind.value(i).is_empty() { who.value(i).to_string() } else { kind.value(i).to_string() };
            let said = if text.is_null(i) { body.value(i).to_string() } else { text.value(i).to_string() };
            let v = |a: &StringArray| if a.is_null(i) { "-".to_string() } else { a.value(i).to_string() };
            rows.push((what, said, v(&model), v(&id), String::new(), (!tok.is_null(i)).then(|| tok.value(i))));
        }
    }
    let get = |said: &str| rows.iter().find(|r| r.1 == said).unwrap_or_else(|| panic!("no row {said}: {rows:#?}"));
    assert_eq!((get("go").2.as_str(), get("go").5), ("-", None), "the user's text names no model");
    for said in ["plan", "done"] {
        assert_eq!((get(said).2.as_str(), get(said).3.as_str()), ("claude-opus-4-8", "msg_A"), "{said}");
    }
    let claude_tokens: Vec<i64> = rows.iter().filter(|r| r.3 == "msg_A").filter_map(|r| r.5).collect();
    assert_eq!(claude_tokens, vec![40], "one row per response holds its tokens, the largest copy: {rows:#?}");
    // the input and cache tokens ride on the same single row as the output tokens
    let r = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(out.join("2026-07.parquet")).unwrap()).unwrap().build().unwrap();
    let mut sums = [0i64; 4];
    for b in r {
        let b = b.unwrap();
        for (k, n) in ["out_tokens", "in_tokens", "cache_read", "cache_write"].iter().enumerate() {
            let a = b.column_by_name(n).unwrap().as_any().downcast_ref::<Int64Array>().unwrap().clone();
            sums[k] += a.iter().flatten().sum::<i64>();
        }
    }
    assert_eq!(sums, [40 + 692, 3 + 11, 100 + 50, 5 + 2], "each response once, all four counters");
    assert_eq!(get("answer").2, "gpt-6-astra");
    assert_eq!(rows.iter().find(|r| r.0 == "call" && r.2 == "gpt-6-astra").map(|r| r.3.as_str()), Some("-"), "a Codex call: model, no id");
    assert_eq!((get("ask").2.as_str(), get("ok").2.as_str()), ("-", "-"), "user text and tool results name no model");
    assert_eq!((get("omp says").2.as_str(), get("omp says").3.as_str(), get("omp says").5), ("glm-5.3", "msg_O", Some(692)));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_session_says_where_it_ran_what_it_is_called_and_on_which_branch() {
    let d = tmp("sessmeta");
    let (c, x) = (d.join("c1.jsonl"), d.join("rollout-x.jsonl"));
    fs::write(&c, [
        r#"{"type":"user","sessionId":"c1","cwd":"/opt/Code/repo-a","gitBranch":"main","version":"2.1.1","timestamp":"2026-07-06T01:00:00.000Z","message":{"role":"user","content":"hi"}}"#,
        r#"{"type":"custom-title","customTitle":"first name","sessionId":"c1"}"#,
        r#"{"type":"user","sessionId":"c1","cwd":"/opt/Code/repo-b","gitBranch":"feat/x","version":"2.1.2","timestamp":"2026-07-06T01:01:00.000Z","message":{"role":"user","content":"go"}}"#,
        r#"{"type":"custom-title","customTitle":"neo-oracle","sessionId":"c1"}"#,
    ].join("\n") + "\n").unwrap();
    fs::write(&x, [
        r#"{"type":"session_meta","timestamp":"2026-07-06T02:00:00.000Z","payload":{"id":"x1","cwd":"/home/nat/proj"}}"#,
        r#"{"type":"response_item","timestamp":"2026-07-06T02:00:03.000Z","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"answer"}]}}"#,
    ].join("\n") + "\n").unwrap();
    let st = Stats::default();
    let meta = |p: &PathBuf| parse_file(p.to_str().unwrap(), &Ctx::default(), false, &st, &mut |_| {}).unwrap().meta;
    let m = meta(&c);
    assert_eq!((m.cwd.as_str(), m.title.as_str(), m.branch.as_str(), m.version.as_str()), ("/opt/Code/repo-a", "neo-oracle", "feat/x", "2.1.2"),
               "the first cwd stays; title, branch and version follow the newest line");
    assert_eq!(meta(&x).cwd, "/home/nat/proj");
    // a file read in two goes on from where it was left, with the meta it had
    let half = parse_file(c.to_str().unwrap(), &Ctx::default(), false, &st, &mut |_| {}).unwrap();
    let again = parse_file(c.to_str().unwrap(), &half, false, &st, &mut |_| {}).unwrap();
    assert_eq!(again.meta, half.meta);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_version_is_the_agents_own_never_the_file_formats() {
    let v = |s: &str| engine::sess_meta_of(serde_json::from_str::<serde_json::Value>(s).unwrap().as_object().unwrap()).version;
    assert_eq!(v(r#"{"type":"user","version":"2.1.1"}"#), "2.1.1", "Claude Code");
    assert_eq!(v(r#"{"type":"model_change","runtime":{"version":"19.2.1"}}"#), "19.2.1", "omp");
    assert_eq!(v(r#"{"type":"session","version":3,"id":"s","runtime":{"version":"19.2.1"}}"#), "19.2.1");
    for format in [r#"{"type":"session","version":3,"id":"s"}"#, r#"{"type":"session","version":"3","id":"s"}"#, r#"{"type":"title","v":1}"#,
                   r#"{"type":"header","version":"1","id":"h","cwd":"/x"}"#, r#"{"type":"title","version":1}"#, r#"{"type":"message","runtime":{}}"#] {
        assert_eq!(v(format), "", "{format}");
    }
}

#[test]
fn a_zst_rollout_gives_the_rows_of_the_plain_one_and_is_read_whole_or_not() {
    let d = tmp("zst");
    let body = [
        r#"{"type":"session_meta","timestamp":"2026-07-06T02:00:00.000Z","payload":{"id":"01a0f546-a949-74f3-bf81-5a2f61763cc7","cwd":"/home/nat/proj"}}"#,
        r#"{"type":"turn_context","timestamp":"2026-07-06T02:00:01.000Z","payload":{"model":"gpt-6-astra"}}"#,
        r#"{"type":"response_item","timestamp":"2026-07-06T02:00:02.000Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"ask"}]}}"#,
        r#"{"type":"response_item","timestamp":"2026-07-06T02:00:03.000Z","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"answer"}]}}"#,
    ].join("\n") + "\n";
    let name = "rollout-2026-07-06T09-00-00-01a0f546-a949-74f3-bf81-5a2f61763cc7.jsonl";
    let (plain, packed) = (d.join(name), d.join(format!("{name}.zst")));
    fs::write(&plain, &body).unwrap();
    fs::write(&packed, zstd::stream::encode_all(body.as_bytes(), 3).unwrap()).unwrap();
    assert!(crate::scan::is_jsonl(&plain) && crate::scan::is_jsonl(&packed) && !crate::scan::is_jsonl(&d.join("a.json")));
    let rows = |p: &PathBuf, ctx: &Ctx| {
        let mut v = vec![];
        let c = parse_file(p.to_str().unwrap(), ctx, false, &Stats::default(), &mut |r| v.push(format!("{}|{:?}|{:?}|{:?}|{:?}", r.s, r.role, r.text, r.model, r.sid))).unwrap();
        (v, c)
    };
    let (a, ca) = rows(&plain, &Ctx::default());
    let (b, cb) = rows(&packed, &Ctx::default());
    assert!(a.len() >= 2, "{a:?}");
    assert_eq!(a, b, "the packed file says what the plain one says");
    assert_eq!((ca.lines, &ca.session, &ca.meta.cwd), (cb.lines, &cb.session, &cb.meta.cwd));
    assert_eq!(cb.offset, fs::metadata(&packed).unwrap().len(), "a read archive's offset is its size on disk, so it counts as unchanged");
    assert_eq!(ca.chain, cb.chain, "the ledger sees the same lines");
    // it cannot be read on from where it ended: "nothing more" was the answer, also when it had become longer
    assert!(parse_file(packed.to_str().unwrap(), &cb, false, &Stats::default(), &mut |_| panic!("a row")).is_none());
    assert_eq!(crate::sniff::sniff(packed.to_str().unwrap()).verdict, "transcript");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_month_written_in_small_batches_holds_the_same_rows() {
    // one Arrow string array holds at most 2 GiB: a big month goes out in batches (RELIC_SCAN_BATCH_ROWS rows each)
    let d = tmp("batches");
    let src = d.join("s.jsonl");
    fs::write(&src, lines(2, 40)).unwrap();
    let sp = src.to_str().unwrap().to_string();
    let job = || Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx: Ctx::default() };
    let (big, small) = (d.join("big"), d.join("small"));
    run(vec![job()], &big, "t@x", 2, false, false, None);
    // safe here: the other tests read the variable too, and any batch size gives the same rows
    unsafe { std::env::set_var("RELIC_SCAN_BATCH_ROWS", "7") };
    run(vec![job()], &small, "t@x", 2, false, false, None);
    unsafe { std::env::remove_var("RELIC_SCAN_BATCH_ROWS") };
    let (a, b) = (month_rows(&big.join("2026-07.parquet")), month_rows(&small.join("2026-07.parquet")));
    assert!(a.len() > 100, "{}", a.len());
    assert_eq!(a, b);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn byte_chunks_cut_at_rows_or_bytes_whichever_first() {
    use super::merge::byte_chunks;
    // rows only
    assert_eq!(byte_chunks(5, |_| 1, 2, usize::MAX), vec![0..2, 2..4, 4..5]);
    // bytes only: 10-byte rows, at most 25 bytes a batch -> 2 rows each
    assert_eq!(byte_chunks(5, |_| 10, usize::MAX, 25), vec![0..2, 2..4, 4..5]);
    // a row bigger than the cap gets a batch of its own, never an empty batch
    assert_eq!(byte_chunks(3, |i| if i == 1 { 100 } else { 1 }, usize::MAX, 10), vec![0..1, 1..2, 2..3]);
    assert!(byte_chunks(0, |_| 1, 10, 10).is_empty());
    // every row lands in exactly one range, in order
    let r = byte_chunks(1000, |i| i % 37, 64, 500);
    assert_eq!(r.first().unwrap().start, 0);
    assert_eq!(r.last().unwrap().end, 1000);
    assert!(r.windows(2).all(|w| w[0].end == w[1].start));
}

#[test]
fn a_month_written_in_byte_capped_batches_holds_the_same_rows() {
    // 50,000 rows of big tool output passed 2 GiB in one Arrow string array on m5 (2026-11-23): batches are also cut
    // by bytes (RELIC_SCAN_BATCH_BYTES); the spill parts and the month file both use it
    let d = tmp("batchbytes");
    let src = d.join("s.jsonl");
    fs::write(&src, lines(2, 40)).unwrap();
    let sp = src.to_str().unwrap().to_string();
    let job = || Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx: Ctx::default() };
    let (big, small) = (d.join("big"), d.join("small"));
    run(vec![job()], &big, "t@x", 2, false, false, None);
    // safe here: the other tests read the variable too, and any batch size gives the same rows
    unsafe { std::env::set_var("RELIC_SCAN_BATCH_BYTES", "300") };
    run(vec![job()], &small, "t@x", 2, false, false, None);
    unsafe { std::env::remove_var("RELIC_SCAN_BATCH_BYTES") };
    let (a, b) = (month_rows(&big.join("2026-07.parquet")), month_rows(&small.join("2026-07.parquet")));
    assert!(a.len() > 100, "{}", a.len());
    assert_eq!(a, b);
    let _ = fs::remove_dir_all(&d);
}

/// The row groups of a month file: (rows, bytes before compression of its largest column chunk, of all of them).
fn groups_of(p: &Path) -> Vec<(i64, i64, i64)> {
    let b = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(p).unwrap()).unwrap();
    b.metadata().row_groups().iter().map(|g| (g.num_rows(), g.columns().iter().map(|c| c.uncompressed_size()).max().unwrap(), g.total_byte_size())).collect()
}

#[test]
fn a_month_is_cut_into_row_groups_by_bytes() {
    // one row group per month made a `body` chunk over 2 GiB, which DuckDB cannot read on macOS (#89)
    let d = tmp("groups");
    let src = d.join("s.jsonl");
    // text zstd cannot shrink, of uneven size (0 to 6 KB, small ones first), and one row far above the cap
    let noise = |seed: usize, n: usize| (0..n / 32).map(|k| blake2b_simd::blake2b(format!("{seed}-{k}").as_bytes()).to_hex()[..32].to_string()).collect::<String>();
    let result = |i: usize, body: &str| format!(r#"{{"type":"user","sessionId":"s1","timestamp":"2026-07-04T00:{:02}:{:02}.000Z","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"n{i}","content":"{body}"}}]}}}}"#, i / 60, i % 60) + "\n";
    let noisy: String = (0..200).map(|i| result(i, &noise(i, if i == 150 { 300_000 } else { i * 32 }))).collect();
    let full = lines(2, 30) + &noisy + &lines(5, 30);
    let sp = src.to_str().unwrap().to_string();
    let job = |ctx: Ctx| Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx };
    let cap = 64 << 10;
    // the parts of two runs over a growing file, and of one cold run over all of it
    let (one, two, cold) = (d.join("one"), d.join("two"), d.join("cold"));
    fs::write(&src, &full[..full.len() / 2]).unwrap();
    let c = run(vec![job(Ctx::default())], &one, "t@x", 2, false, true, None)[&sp].clone();
    fs::write(&src, &full).unwrap();
    run(vec![job(c)], &two, "t@x", 2, false, true, None);
    run(vec![job(Ctx::default())], &cold, "t@x", 2, false, true, None);
    let month = |o: &str| d.join(o).join("2026-07.parquet");
    merge_month_in_groups(&cold.join("_parts"), "2026-07", &d.join("whole"), "t@x", usize::MAX, false);
    merge_month_in_groups(&cold.join("_parts"), "2026-07", &d.join("cut"), "t@x", cap, false);
    let g = groups_of(&month("cut"));
    assert_eq!(groups_of(&month("whole")).len(), 1);
    assert!(g.len() > 5, "{g:?}");
    assert!(g.iter().all(|&(rows, chunk, _)| rows == 1 || chunk <= cap as i64), "a chunk above the cap: {g:?}");
    assert_eq!(g.iter().filter(|x| x.1 > cap as i64).count(), 1, "the one huge row is a group of its own: {g:?}");
    assert!(g.windows(2).all(|w| w[0].2 + w[1].2 > cap as i64), "two neighbours would have fitted in one group: {g:?}");
    let rows = month_rows(&month("whole"));
    assert_eq!(month_rows(&month("cut")), rows);
    // a second run reads the month in its many groups and writes what a cold run writes, group for group
    merge_month_in_groups(&one.join("_parts"), "2026-07", &d.join("inc"), "t@x", cap, false);
    assert!(groups_of(&month("inc")).len() > 1);
    merge_month_in_groups(&two.join("_parts"), "2026-07", &d.join("inc"), "t@x", cap, false);
    assert_eq!(month_rows(&month("inc")), rows);
    assert_eq!(groups_of(&month("inc")), g);
    // the manifest and a session's export read every group
    let keys = |o: &str| crate::manifest::build_at(&d.join(o), "2026-07").into_iter().map(|e| (e.month, e.rows, e.keys)).collect::<Vec<_>>();
    assert_eq!(keys("cut"), keys("whole"));
    assert_eq!(crate::export::session(&d.join("cut"), "s1", &["2026-07".into()]).unwrap().len(), rows.len());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_row_group_holds_one_day_when_asked() {
    let d = tmp("day-groups");
    let src = d.join("s.jsonl");
    // 17:00 UTC is midnight in Bangkok: the 4th there begins on the 3rd here
    let at = |ts: &str, w: &str| format!(r#"{{"type":"user","sessionId":"s1","timestamp":"{ts}","message":{{"role":"user","content":"{w}"}}}}"#) + "\n";
    let edge = at("2026-07-03T16:59:59.999Z", "last of the 3rd") + &at("2026-07-03T17:00:00.000Z", "first of the 4th");
    let full = lines(2, 40) + &edge + &lines(5, 40) + &lines(6, 1);
    let sp = src.to_str().unwrap().to_string();
    let job = |ctx: Ctx| Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx };
    let (one, two, cold) = (d.join("one"), d.join("two"), d.join("cold"));
    fs::write(&src, &full[..full.len() / 2]).unwrap();
    let c = run(vec![job(Ctx::default())], &one, "t@x", 2, false, true, None)[&sp].clone();
    fs::write(&src, &full).unwrap();
    run(vec![job(c)], &two, "t@x", 2, false, true, None);
    run(vec![job(Ctx::default())], &cold, "t@x", 2, false, true, None);
    let merge = |parts: &Path, o: &str, cap: usize, by_day: bool| { merge_month_in_groups(&parts.join("_parts"), "2026-07", &d.join(o), "t@x", cap, by_day); };
    let month = |o: &str| d.join(o).join("2026-07.parquet");
    // the days of each row group, in order
    let days = |o: &str| -> Vec<Vec<String>> {
        let open = || parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(month(o)).unwrap()).unwrap();
        (0..open().metadata().num_row_groups()).map(|g| {
            let mut v: Vec<String> = open().with_row_groups(vec![g]).build().unwrap().flat_map(|b| {
                let b = b.unwrap();
                (0..b.num_rows()).map(|i| super::merge::col_str(&b, "ts_th").value(i)[..10].to_string()).collect::<Vec<_>>()
            }).collect();
            v.dedup();
            v
        }).collect()
    };
    merge(&cold, "plain", usize::MAX, false);
    merge(&cold, "day", usize::MAX, true);
    merge(&cold, "small", 2 << 10, true);
    assert_eq!(days("plain").len(), 1, "off: one group, as before");
    let one_each = days("day");
    assert!(one_each.len() >= 5 && one_each.iter().all(|g| g.len() == 1), "{one_each:?}");
    assert!(one_each.windows(2).all(|w| w[0] < w[1]), "a day has one group while it fits: {one_each:?}");
    let small = days("small");
    assert!(small.len() > one_each.len() && small.iter().all(|g| g.len() == 1), "a big day has several: {small:?}");
    let rows = month_rows(&month("plain"));
    assert_eq!(month_rows(&month("day")), rows);
    assert_eq!(month_rows(&month("small")), rows);
    // a month written without them gets day groups on its next merge, the same as a cold one
    merge(&one, "inc", usize::MAX, false);
    merge(&two, "inc", usize::MAX, true);
    assert_eq!((month_rows(&month("inc")), days("inc")), (rows, one_each));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn the_sources_list_counts_towards_a_row_group() {
    // short texts read from a long path: `sources` is the big column, and it is under the cap too
    let d = tmp("group-sources");
    let deep = (0..3).fold(d.clone(), |p, _| p.join("p".repeat(200)));
    fs::create_dir_all(&deep).unwrap();
    let src = deep.join("s.jsonl");
    fs::write(&src, lines(2, 60)).unwrap();
    let j = Job { path: src.to_str().unwrap().into(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx: Ctx::default() };
    run(vec![j], &d.join("out"), "t@x", 2, false, true, None);
    let cap = 32 << 10;
    merge_month_in_groups(&d.join("out/_parts"), "2026-07", &d.join("cut"), "t@x", cap, false);
    let g = groups_of(&d.join("cut/2026-07.parquet"));
    assert!(g.len() > 1 && g.iter().all(|x| x.1 <= cap as i64), "a chunk above the cap: {g:?}");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_channel_message_names_the_sessions_channel() {
    let m = engine::channel_of(r#"<channel source="plugin:discord:discord" chat_id="1551543230984757350" message_id="1" user="emraccoon" user_id="2" ts="2026-10-01T05:44:15.702Z"> hello </channel>"#);
    assert_eq!((m.via.as_str(), m.chat.as_str(), m.from_user.as_str()), ("plugin:discord:discord", "1551543230984757350", "emraccoon"));
    assert_eq!(engine::channel_of("no tag here"), engine::SessMeta::default());
    let d = tmp("channel");
    let p = d.join("c1.jsonl");
    fs::write(&p, [
        r#"{"type":"user","sessionId":"c1","timestamp":"2026-07-06T01:00:00.000Z","message":{"role":"user","content":"typed by hand"}}"#,
        r#"{"type":"user","sessionId":"c1","timestamp":"2026-07-06T01:00:05.000Z","message":{"role":"user","content":"<channel source=\"plugin:discord:discord\" chat_id=\"77\" user=\"nat\"> hi </channel>"}}"#,
        r#"{"type":"user","sessionId":"c1","timestamp":"2026-07-06T01:00:09.000Z","message":{"role":"user","content":"<channel source=\"plugin:telegram:telegram\" chat_id=\"88\" user=\"other\"> later </channel>"}}"#,
    ].join("\n") + "\n").unwrap();
    let c = parse_file(p.to_str().unwrap(), &Ctx::default(), false, &Stats::default(), &mut |_| {}).unwrap();
    assert_eq!((c.meta.via.as_str(), c.meta.chat.as_str(), c.meta.from_user.as_str()), ("plugin:discord:discord", "77", "nat"), "the first channel message names it");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_codex_output_list_is_its_text_only_when_it_is_blocks() {
    let body = |output: &str| {
        let l = format!(r#"{{"type":"response_item","payload":{{"type":"custom_tool_call_output","call_id":"c","output":{output}}}}}"#);
        let r: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&l).unwrap();
        engine::extract_tools(l.as_bytes(), &r).remove(0).body
    };
    assert_eq!(body(r#"[{"type":"input_text","text":"a"},{"type":"input_text","text":"b"}]"#), "a\nb");
    assert_eq!(body(r#"[{"type":"input_image","image_url":"data:x"}]"#), "", "an image has no text");
    assert_eq!(body(r#"[{"type":"input_text","text":"a"},{"type":"input_audio","audio_url":"data:x"},{"type":"encrypted_content","encrypted_content":"x"}]"#), "a");
    assert_eq!(body(r#"[{"type":"input_text","text":"a"},{"type":"row","text":"b"}]"#), r#"[{"type":"input_text","text":"a"},{"type":"row","text":"b"}]"#, "nor one with something else in it");
    assert_eq!(body(r#"[1,{"id":2}]"#), r#"[1,{"id":2}]"#, "a list that is not blocks stays whole");
    assert_eq!(body("[]"), "[]");
}

/// A tool result of `body` bytes, the row of line `i` of a file.
fn row(i: usize, month: &str, body: usize) -> Raw {
    Raw {
        month: month.into(), s: "tools", h: i as i64, idx: 0, engine: "claude", role: None, typ: None, sid: "s".into(), ts: format!("{month}-01T00:00:{i:04}Z"),
        ts_th: format!("{month}-01T07:00:{i:04}"), text: None, kind: Some("result"), call_id: None, name: None, body: Some("b".repeat(body)), err: None, red: None,
        model: None, msg_id: None, out_tokens: None, in_tokens: None, cache_read: None, cache_write: None, file: "/f".into(), line: i as i64,
    }
}

#[test]
fn a_line_that_stands_twice_in_a_file_is_one_source_there() {
    let d = tmp("twice");
    let out = d.join("out");
    // the same line in two files, twice in the first; read in any order, over two runs
    for run in [vec![("/a", 5), ("/b", 3), ("/a", 2)], vec![("/b", 9), ("/a", 4), ("/b", 1), ("/c", 7)]] {
        let mut sp = spiller(&d.join("parts"));
        run.iter().for_each(|&(f, line)| sp.push(Raw { file: f.into(), line, ..row(1, "2026-07", 10) }));
        sp.flush();
        merge_month(&d.join("parts"), "2026-07", &out, "t@x");
        fs::remove_dir_all(d.join("parts")).unwrap();
    }
    assert_eq!(table(&out.join("2026-07.parquet"), &["sources"]), ["[t@x:/a:2, t@x:/b:1, t@x:/c:7]"]);
    let _ = fs::remove_dir_all(&d);
}

/// Two lines can say the same in one of their rows and differ in another. The files of both are on the row that says the same,
/// and on no other, also when the month is merged again.
#[test]
fn a_row_names_only_the_files_that_hold_it() {
    let d = tmp("holds");
    let out = d.join("out");
    let row = |s, text: &str, line: i64, file: &str| Raw { s, h: line, kind: None, body: None, text: Some(text.into()), file: file.into(), line, ..row(0, "2026-07", 0) };
    let line = |line, text, file| [row("thinking", "", line, file), row("text", text, line, file)];
    // /a and /b begin their lines with the same empty thinking block; then nothing of them is new; then /c has a copy of a's line
    for run in [[line(1, "first", "/a"), line(2, "second", "/b")], [line(3, "x", "/x"), line(4, "y", "/x")], [line(1, "first", "/c"), line(5, "z", "/x")]] {
        let mut sp = spiller(&d.join("parts"));
        run.into_iter().flatten().for_each(|r| sp.push(r));
        sp.flush();
        merge_month(&d.join("parts"), "2026-07", &out, "t@x");
        fs::remove_dir_all(d.join("parts")).unwrap();
    }
    let rows = table(&out.join("2026-07.parquet"), &["s", "text", "sources"]);
    assert_eq!(rows, ["text|first|[t@x:/a:1, t@x:/c:1]", "text|second|[t@x:/b:2]", "text|x|[t@x:/x:3]", "text|y|[t@x:/x:4]", "text|z|[t@x:/x:5]",
                      "thinking||[t@x:/a:1, t@x:/b:2, t@x:/c:1, t@x:/x:3]"]);
    // a row that comes from another index with a list, as `carry` brings it: both lists are on it
    let mut sp = spiller(&d.join("parts"));
    line(2, "second", "/old").into_iter().for_each(|r| sp.push(r));
    sp.flush();
    merge_month(&d.join("parts"), "2026-07", &d.join("other"), "t@x");
    fs::remove_dir_all(d.join("parts").join("2026-07")).unwrap();
    fs::create_dir_all(d.join("parts").join("2026-07")).unwrap();
    let b = merge::month_reader(&d.join("other/2026-07.parquet")).build().unwrap().next().unwrap().unwrap();
    let mut w = arrow::ipc::writer::FileWriter::try_new(fs::File::create(d.join("parts/2026-07/0.arrow")).unwrap(), &b.schema()).unwrap();
    w.write(&b).unwrap();
    w.finish().unwrap();
    merge_month(&d.join("parts"), "2026-07", &out, "t@x");
    let rows = table(&out.join("2026-07.parquet"), &["text", "sources"]);
    assert!(rows.contains(&"second|[t@x:/b:2, t@x:/old:2]".into()) && rows.contains(&"first|[t@x:/a:1, t@x:/c:1]".into()), "{rows:?}");
    let _ = fs::remove_dir_all(&d);
}

/// A thread holds rows until there are many or they are big, and the merge gets each of them once either way.
#[test]
fn big_rows_are_written_out_before_there_are_many() {
    let d = tmp("spill");
    let (big, small) = (d.join("big"), d.join("small"));
    let files = |dir: &Path, m: &str| fs::read_dir(dir.join(m)).map_or(0, |r| r.count());
    let mut sp = spiller(&big);
    sp.most = 1 << 20;
    for i in 0..60 {
        sp.push(row(i, if i % 6 == 0 { "2026-08" } else { "2026-07" }, 50_000));
    }
    assert!(files(&big, "2026-07") >= 2, "50 rows of 50 kB are more than 1 MB");
    assert_eq!(files(&big, "2026-08"), 0, "the month that holds the most goes first");
    sp.flush();
    assert_eq!((sp.wrote["2026-07"], sp.wrote["2026-08"]), ((50, 2_500_000), (10, 500_000)));
    let mut one = spiller(&small);
    (0..60).for_each(|i| one.push(row(i, if i % 6 == 0 { "2026-08" } else { "2026-07" }, 50_000)));
    assert_eq!(files(&small, "2026-07"), 0);
    one.flush();
    assert_eq!(files(&small, "2026-07"), 1);
    for m in ["2026-07", "2026-08"] {
        let [a, b] = [&big, &small].map(|p| {
            let out = d.join(format!("out-{}", p.file_name().unwrap().to_string_lossy()));
            assert_eq!(merge_month(p, m, &out, "t@x").0, if m == "2026-07" { 50 } else { 10 });
            fs::read(out.join(format!("{m}.parquet"))).unwrap()
        });
        assert!(a == b, "{m}");
    }
    // what a merge is expected to need: the text, 700 bytes a row, a quarter of a row group and 32 MB; and of the rows that
    // are there, the files they stand in
    let out = d.join("out-big");
    let b = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(out.join("2026-07.parquet")).unwrap()).unwrap();
    let sources: usize = b.build().unwrap().map(|b| {
        let b = b.unwrap();
        let l = b.column_by_name("sources").unwrap().as_any().downcast_ref::<arrow::array::ListArray>().unwrap().values().clone();
        l.as_any().downcast_ref::<StringArray>().unwrap().iter().flatten().map(str::len).sum::<usize>()
    }).sum();
    assert!(sources > 50, "{sources}");
    assert_eq!(merge::need("2026-09", &out, 10, 4_000_000), 4_000_000 + 7_000 + 1_000_000 + (32 << 20));
    assert_eq!(merge::need("2026-07", &out, 10, 4_000_000), 6_500_000 + sources as u64 + 60 * 700 + 6_500_000 / 4 + (32 << 20), "with the rows that are there");
    let _ = fs::remove_dir_all(&d);
}
