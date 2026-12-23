use super::tests::{merge_month, month_rows, tmp};
use super::*;

fn line(typ: &str, at: usize, payload: &str) -> String {
    format!(r#"{{"timestamp":"2026-07-06T02:00:{at:02}.000Z","type":"{typ}","payload":{payload}}}"#) + "\n"
}

fn usage(n: i64) -> String {
    format!(r#"{{"input_tokens":{},"cached_input_tokens":{},"cache_write_input_tokens":{n},"output_tokens":{n},"reasoning_output_tokens":1,"total_tokens":{}}}"#, 111 * n, 100 * n, 112 * n)
}

fn record(at: usize, id: &str, n: i64) -> String {
    line("token_usage_record", at, &format!(r#"{{"response_id":"{id}","usage":{}}}"#, usage(n)))
}

fn count(at: usize, total: i64, n: i64) -> String {
    line("event_msg", at, &format!(r#"{{"type":"token_count","info":{{"total_token_usage":{},"last_token_usage":{}}}}}"#, usage(total), usage(n)))
}

/// A session of four responses (1, 2, 4 and 8 output tokens) and an interrupted one; `rec`: with token_usage_record lines.
fn rollout(rec: bool) -> Vec<String> {
    let say = |at, t: &str| line("response_item", at, &format!(r#"{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"{t}"}}]}}"#));
    let ask = |at, t: &str| line("response_item", at, &format!(r#"{{"type":"message","role":"user","content":[{{"type":"input_text","text":"{t}"}}]}}"#));
    let think = |at, t: &str| line("response_item", at, &format!(r#"{{"type":"reasoning","summary":[{{"type":"summary_text","text":"{t}"}}]}}"#));
    let call = |at, id: &str| line("response_item", at, &format!(r#"{{"type":"function_call","call_id":"{id}","name":"shell","arguments":"{{}}"}}"#));
    let got = |at, id: &str| line("response_item", at, &format!(r#"{{"type":"function_call_output","call_id":"{id}","output":"ok {id}"}}"#));
    let turn = |at, m: &str| line("event_msg", at, r#"{"type":"task_started"}"#) + &line("turn_context", at, &format!(r#"{{"model":"{m}"}}"#));
    let r = |at, id: &str, n| if rec { record(at, id, n) } else { String::new() };
    let null = |at| line("event_msg", at, r#"{"type":"token_count","info":null}"#);
    let all = [
        line("session_meta", 0, r#"{"id":"x1","cwd":"/work/shop"}"#), turn(1, "gpt-a"), ask(2, "go"),
        think(3, "plan"), say(4, "one"), call(5, "c1"), r(6, "resp_1", 1), count(6, 1, 1), got(7, "c1"),
        // a rate-limit update between a response's rows: the same total again, or none
        call(8, "c2"), count(9, 1, 1), null(9), "{torn\n".into(), got(10, "c2"), call(11, "c3"), r(12, "resp_2", 2), count(12, 3, 2), got(13, "c3"),
        count(14, 3, 2), say(15, "interrupted"), line("event_msg", 16, r#"{"type":"turn_aborted"}"#),
        turn(17, "gpt-b"), ask(18, "again"), count(19, 3, 2), say(20, "three"), r(21, "resp_3", 4), count(21, 7, 4),
        say(22, "four"), r(23, "resp_4", 8), count(23, 15, 8),
    ];
    all.concat().split_inclusive('\n').map(String::from).collect()
}

/// One run over files, each from its ctx, into `out`: parse_file and the merge, as parse::run does.
fn index(files: &[(&Path, &Ctx)], out: &Path, chunk: usize) -> Vec<Ctx> {
    let parts = out.join("_parts");
    let _ = fs::remove_dir_all(&parts);
    fs::create_dir_all(&parts).unwrap();
    let mut sp = Spiller::new(&parts, 0);
    let ctxs = files.iter().map(|(p, c)| parse_file_chunked(p.to_str().unwrap(), c, false, &Stats::default(), &mut |r| sp.push(r), chunk).unwrap()).collect();
    sp.flush();
    if parts.join("2026-07").exists() {
        merge_month(&parts, "2026-07", out, "t@x");
    }
    assert!(!parts.join("undated").exists());
    ctxs
}

fn rows(out: &Path) -> Vec<String> {
    month_rows(&out.join("2026-07.parquet"))
}

/// text or call id, model, msg_id, [out, in, cache read, cache write] of the rows the model wrote
fn told(out: &Path) -> Vec<(String, String, String, String)> {
    rows(out).iter().map(|r| r.split('|').map(String::from).collect::<Vec<_>>()).filter(|c| !c[18].is_empty())
        .map(|c| (if c[9].is_empty() { c[11].clone() } else { c[9].clone() }, c[18].clone(), c[19].clone(), c[20..24].join(","))).collect()
}

#[test]
fn a_response_is_counted_once_from_either_source() {
    let d = tmp("codex-told");
    for rec in [true, false] {
        let l = rollout(rec);
        let p = d.join(format!("rollout-{rec}.jsonl"));
        fs::write(&p, l.concat()).unwrap();
        let out = d.join(format!("out-{rec}"));
        index(&[(&p, &Ctx::default())], &out, 1 << 20);
        // the token_count that ends response n: the one with that total, first time
        let ids: Vec<String> = [(1, "resp_1"), (3, "resp_2"), (7, "resp_3"), (15, "resp_4")].iter().map(|(total, id)| {
            let start = format!(r#""info":{{"total_token_usage":{}"#, usage(*total));
            let own = l.iter().find(|x| x.contains(&start)).unwrap();
            if rec { id.to_string() } else { format!("tc_{:016x}", engine::key(own.trim_end().as_bytes())) }
        }).collect();
        let t = |a: &str, m: &str, id: &str, n: &str| (a.to_string(), m.to_string(), id.to_string(), n.to_string());
        assert_eq!(told(&out), vec![
            t("plan", "gpt-a", &ids[0], "1,10,100,1"), t("one", "gpt-a", &ids[0], ",,,"), t("c1", "gpt-a", &ids[0], ",,,"),
            t("c2", "gpt-a", &ids[1], "2,20,200,2"), t("c3", "gpt-a", &ids[1], ",,,"),
            t("interrupted", "gpt-a", "", ",,,"), t("three", "gpt-b", &ids[2], "4,40,400,4"), t("four", "gpt-b", &ids[3], "8,80,800,8"),
        ], "records: {rec}");
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_run_that_ends_anywhere_and_goes_on_equals_a_cold_one() {
    let d = tmp("codex-cut");
    for rec in [true, false] {
        let l = rollout(rec);
        let p = d.join(format!("rollout-{rec}.jsonl"));
        fs::write(&p, l.concat()).unwrap();
        let cold = d.join(format!("cold-{rec}"));
        let end = index(&[(&p, &Ctx::default())], &cold, 1 << 20).remove(0);
        let want = rows(&cold);
        for chunk in [1, 7, 333] {
            let o = d.join(format!("chunk-{rec}-{chunk}"));
            index(&[(&p, &Ctx::default())], &o, chunk);
            assert_eq!(rows(&o), want, "records {rec}, chunk {chunk}");
        }
        // every cut, and a second one 1, 2 and 5 lines on: three runs over the growing file
        for a in 1..l.len() {
            for b in [1, 2, 5].map(|n| (a + n).min(l.len())) {
                let o = d.join(format!("cut-{rec}-{a}-{b}"));
                let mut ctx = Ctx::default();
                for n in [a, b, l.len()] {
                    fs::write(&p, l[..n].concat()).unwrap();
                    ctx = index(&[(&p, &ctx)], &o, 1 << 20).remove(0);
                }
                assert_eq!(rows(&o), want, "records {rec}, cut after lines {a} and {b}");
                assert_eq!(format!("{ctx:?}"), format!("{end:?}"), "the rows read again are not counted or chained again");
                let _ = fs::remove_dir_all(&o);
            }
        }
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn rows_read_again_go_out_only_with_their_tokens() {
    let d = tmp("codex-again");
    let l = rollout(true);
    let p = d.join("rollout-x.jsonl");
    let from = l.iter().position(|x| x.contains(r#""one""#)).unwrap() + 1; // after two rows of the first response
    let next = |n: usize| {
        fs::write(&p, l[..from].concat()).unwrap();
        let c = parse_file(p.to_str().unwrap(), &Ctx::default(), false, &Stats::default(), &mut |_| {}).unwrap();
        fs::write(&p, l[..n].concat()).unwrap();
        let (st, mut v) = (Stats::default(), vec![]);
        parse_file(p.to_str().unwrap(), &c, false, &st, &mut |r| v.push((r.line, r.msg_id))).unwrap();
        assert_eq!(st.lines.load(Ordering::Relaxed), (n - from) as u64);
        v
    };
    assert_eq!(next(from + 1), vec![(from as i64 + 1, None)], "no token line yet: only the new row");
    let id = || Some("resp_1".to_string());
    assert_eq!(next(from + 2), (from as i64 - 1..=from as i64 + 1).map(|n| (n, id())).collect::<Vec<_>>());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_copy_lends_its_tokens_whatever_the_order() {
    let d = tmp("codex-lend");
    let l = rollout(false);
    // a: cut before the first token line. b: whole. c: whole, and its token lines were written at another time
    let cut = l.iter().position(|x| x.contains("token_count")).unwrap();
    let files = [("a", l[..cut].concat()), ("b", l.concat()),
                 ("c", l.iter().map(|x| if x.contains("token_count") { x.replace(".000Z", ".005Z") } else { x.clone() }).collect())];
    let p: Vec<PathBuf> = files.iter().map(|(n, text)| {
        let p = d.join(format!("rollout-{n}.jsonl"));
        fs::write(&p, text).unwrap();
        p
    }).collect();
    let new = Ctx::default();
    let cold = d.join("cold");
    index(&[(&p[0], &new), (&p[1], &new), (&p[2], &new)], &cold, 1 << 20);
    let want = rows(&cold);
    assert_eq!(told(&cold).iter().filter(|t| t.3 != ",,,").map(|t| t.3.as_str()).collect::<Vec<_>>(), ["1,10,100,1", "2,20,200,2", "4,40,400,4", "8,80,800,8"]);
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let o = d.join(format!("{order:?}"));
        for i in order {
            index(&[(&p[i], &new)], &o, 1 << 20);
        }
        assert_eq!(rows(&o), want, "{order:?}");
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_file_that_changes_its_source_and_odd_usage() {
    let d = tmp("codex-odd");
    let p = d.join("rollout-x.jsonl");
    let say = |at: usize| line("response_item", at, &format!(r#"{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"m{at}"}}]}}"#));
    let bare = |at, u: &str| line("event_msg", at, &format!(r#"{{"type":"token_count","info":{{"total_token_usage":{{"at":{at}}},"last_token_usage":{u}}}}}"#));
    fs::write(&p, [
        say(1), bare(2, r#"{"input_tokens":5,"output_tokens":2}"#), // an old version: no cache fields
        say(3), bare(4, r#"{"input_tokens":5,"cached_input_tokens":9,"output_tokens":3}"#), // never below 0
        say(5), record(6, "resp_1", 1), say(7), count(8, 1, 1), // a row between a record and its token_count: not that response's
        record(9, "resp_2", 2), count(10, 3, 2), say(11),
    ].concat()).unwrap();
    let out = d.join("out");
    index(&[(&p, &Ctx::default())], &out, 1 << 20);
    let t: Vec<(String, bool, String)> = told_all(&out);
    let e = |a: &str, id: bool, n: &str| (a.to_string(), id, n.to_string());
    assert_eq!(t, vec![e("m1", true, "2,5,,"), e("m3", true, "3,0,9,"), e("m5", true, "1,10,100,1"), e("m7", true, "2,20,200,2"), e("m11", false, ",,,")]);
    let _ = fs::remove_dir_all(&d);
}

/// As told, for a file that names no model.
fn told_all(out: &Path) -> Vec<(String, bool, String)> {
    rows(out).iter().map(|r| r.split('|').map(String::from).collect::<Vec<_>>()).map(|c| (c[9].clone(), !c[19].is_empty(), c[20..24].join(","))).collect()
}

/// Made-up files of random lines, each cut at two random places. Model rows may stand between a record and its token_count;
/// a repeated token_count may not (Codex writes the two together).
#[test]
fn random_lines_cut_anywhere_equal_a_cold_run() {
    let d = tmp("codex-random");
    let mut x = 7u64;
    let mut rnd = |n: usize| {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (x >> 33) as usize % n
    };
    for round in 0..60 {
        let (mut l, mut total, mut last, mut ids, mut due) = (vec![], 0, 0, 0, false);
        for at in 0..8 + rnd(30) {
            l.push(match rnd(10) {
                0..=3 => line("response_item", at, &format!(r#"{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"m{at}"}}]}}"#)),
                4 | 5 => {
                    (ids, last, due) = (ids + 1, 1 + rnd(3) as i64, true);
                    record(at, &format!("resp_{ids}"), last)
                }
                6 if last > 0 => {
                    (total, due) = (total + last, false);
                    count(at, total, last)
                }
                7 if total > 0 && !due => count(at, total, last),
                8 => line("turn_context", at, &format!(r#"{{"model":"gpt-{at}"}}"#)),
                _ => line("event_msg", at, [r#"{"type":"turn_aborted"}"#, r#"{"type":"token_count","info":null}"#, r#"{"type":"other"}"#][rnd(3)]),
            });
        }
        let p = d.join("rollout-x.jsonl");
        fs::write(&p, l.concat()).unwrap();
        let (cold, o) = (d.join(format!("cold-{round}")), d.join(format!("cut-{round}")));
        index(&[(&p, &Ctx::default())], &cold, 1 << 20);
        if !cold.join("2026-07.parquet").exists() {
            continue;
        }
        let a = 1 + rnd(l.len() - 1);
        let mut ctx = Ctx::default();
        for n in [a, a + rnd(l.len() - a), l.len()] {
            fs::write(&p, l[..n].concat()).unwrap();
            ctx = index(&[(&p, &ctx)], &o, 1 << 20).remove(0);
        }
        assert_eq!(rows(&o), rows(&cold), "round {round}, cut after line {a}:\n{}", l.concat());
    }
    let _ = fs::remove_dir_all(&d);
}

/// Shapes from a store with old Codex files (#121): 0.39 wrote the token_count before the response's rows and a
/// turn_context between two responses; a response can have no row at all; a session's last token_count can count nothing.
#[test]
fn a_token_line_without_rows_gets_a_row_of_its_own() {
    let d = tmp("codex-alone");
    let turn = |at, m: &str| line("turn_context", at, &format!(r#"{{"model":"{m}"}}"#));
    let say = |at, t: &str| line("response_item", at, &format!(r#"{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"{t}"}}]}}"#));
    let nothing = r#"{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"cached_input_tokens":0,"output_tokens":0,"total_tokens":999},"last_token_usage":{"input_tokens":0,"cached_input_tokens":0,"output_tokens":0,"total_tokens":0}}}"#;
    let l = [
        line("session_meta", 0, r#"{"id":"x1","cwd":"/work/shop"}"#),
        turn(1, "gpt-a"), count(2, 1, 1), say(3, "one"), line("response_item", 4, r#"{"type":"function_call","call_id":"c1","name":"shell","arguments":"{}"}"#),
        turn(5, "gpt-a"), count(6, 3, 2), say(7, "two"),
        // an answer without text gives no row; then a response of which nothing was written
        turn(8, "gpt-b"), say(9, ""), record(10, "resp_3", 4), count(10, 7, 4), record(11, "resp_4", 8), count(11, 15, 8),
        // the response that compacts the session: a record, no token_count, and not in the total
        record(12, "resp_5", 16), line("compacted", 12, "{}"), turn(13, "gpt-b"), say(14, "five"),
        line("event_msg", 15, nothing),
    ];
    let p = d.join("rollout-x.jsonl");
    fs::write(&p, l.concat()).unwrap();
    let cold = d.join("cold");
    index(&[(&p, &Ctx::default())], &cold, 1 << 20);
    let tc = |n: usize| format!("tc_{:016x}", engine::key(l[n].trim_end().as_bytes()));
    let t = |a: &str, m: &str, id: &str, n: &str| (a.to_string(), m.to_string(), id.to_string(), n.to_string());
    assert_eq!(told(&cold), vec![
        t("", "gpt-a", &tc(2), "1,10,100,1"), t("one", "gpt-a", "", ",,,"), t("c1", "gpt-a", "", ",,,"),
        t("", "gpt-a", &tc(6), "2,20,200,2"), t("two", "gpt-a", "", ",,,"),
        t("", "gpt-b", "resp_3", "4,40,400,4"), t("", "gpt-b", "resp_4", "8,80,800,8"), t("five", "gpt-b", "", ",,,"),
    ]);
    // such a row is a thinking row without text, of its token_count's type
    let own: Vec<String> = rows(&cold).iter().map(|r| r.split('|').map(String::from).collect::<Vec<_>>()).filter(|c| !c[19].is_empty())
        .map(|c| format!("{} {} {} {:?}", c[0], c[4], c[5], c[9])).collect();
    assert_eq!(own, ["thinking thinking event_msg \"\"", "thinking thinking event_msg \"\"", "thinking thinking event_msg \"\"",
                     "thinking thinking event_msg \"\""]);
    // the session's sum is the file's last total that counts something: 15 of each unit
    let sum: i64 = told(&cold).iter().filter_map(|x| x.3.split(',').next().unwrap().parse::<i64>().ok()).sum();
    assert_eq!(sum, 15);
    // a run that ends anywhere and goes on gives the same rows: no row twice, none missing
    for a in 1..l.len() {
        let o = d.join(format!("cut-{a}"));
        fs::write(&p, l[..a].concat()).unwrap();
        let c = index(&[(&p, &Ctx::default())], &o, 1 << 20).remove(0);
        fs::write(&p, l.concat()).unwrap();
        index(&[(&p, &c)], &o, 1 << 20);
        assert_eq!(rows(&o), rows(&cold), "cut after line {a}");
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn two_cuts_around_a_repeated_total_equals_a_cold_run() {
    // found by 20,000 rounds of the random test: look_back took a repeated total for the mark before a record
    let d = tmp("codex-pairs");
    let msg = |at: usize| line("response_item", at, &format!(r#"{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"m{at}"}}]}}"#));
    let tc = |at: usize| line("turn_context", at, &format!(r#"{{"model":"gpt-{at}"}}"#));
    let null = |at| line("event_msg", at, r#"{"type":"token_count","info":null}"#);
    let l = vec![null(0), null(1), null(2), msg(3), record(4, "resp_1", 1), count(5, 1, 1), record(6, "resp_2", 2), msg(7), tc(8), tc(9), tc(10), msg(11), msg(12), msg(13), msg(14),
        count(15, 3, 2), tc(16), msg(17), count(18, 3, 2), record(19, "resp_3", 3), msg(20), count(21, 6, 3), tc(22), tc(23), count(24, 9, 3)];
    let p = d.join("rollout-x.jsonl");
    fs::write(&p, l.concat()).unwrap();
    let cold = d.join("cold");
    index(&[(&p, &Ctx::default())], &cold, 1 << 20);
    for a in [1, 9, 17, 19] {
        for b in a..l.len() {
            let o = d.join(format!("cut-{a}-{b}"));
            let mut ctx = Ctx::default();
            for n in [a, b, l.len()] {
                fs::write(&p, l[..n].concat()).unwrap();
                ctx = index(&[(&p, &ctx)], &o, 1 << 20).remove(0);
            }
            assert_eq!(rows(&o), rows(&cold), "cuts after lines {a} and {b}");
        }
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_fork_does_not_count_the_token_lines_copied_from_its_parent() {
    let think = |at| line("response_item", at, r#"{"type":"reasoning","summary":[{"type":"summary_text","text":"own"}]}"#);
    let turn = |at| line("turn_context", at, r#"{"model":"gpt-a"}"#);
    // `same`: the copies all carry one time (as Codex 0.125 writes them), or each its own
    let file = |parent: bool, same: bool| {
        let at = |n| if same { 1 } else { n };
        let mut l = vec![line("session_meta", 0, r#"{"id":"x2","forked_from_id":"x1","cwd":"/w"}"#)];
        if parent {
            l.push(line("session_meta", 0, r#"{"id":"x1","cwd":"/w"}"#));
        }
        l.extend([line("event_msg", 1, r#"{"type":"task_started"}"#), count(at(1), 1, 1), count(at(2), 3, 2), count(at(3), 7, 4)]);
        // the parent's last total once more is no response; then the fork's own two, the second one without rows
        l.extend([turn(5), count(6, 7, 4), think(7), count(8, 15, 8), count(9, 31, 16)]);
        l
    };
    let dir = tmp("codex-fork");
    let f = dir.join(".codex/sessions/2026/07/06/rollout-2026-07-06T02-00-00-x2.jsonl");
    fs::create_dir_all(f.parent().unwrap()).unwrap();
    let sums = |lines: &[String], cut: usize| {
        let out = dir.join("out");
        let _ = fs::remove_dir_all(&out);
        fs::write(&f, lines[..cut].concat()).unwrap();
        let c = index(&[(&f, &Ctx::default())], &out, 1 << 20);
        fs::write(&f, lines.concat()).unwrap();
        index(&[(&f, &c[0])], &out, 1 << 20);
        let mut t: Vec<i64> = rows(&out).iter().filter_map(|r| r.split('|').nth(20)?.parse().ok()).collect();
        t.sort();
        t
    };
    for same in [true, false] {
        let fork = file(true, same);
        for cut in 0..=fork.len() {
            assert_eq!(sums(&fork, cut), [8, 16], "same time {same}, a run ended after line {cut}");
        }
    }
    // without the parent's session_meta they are this session's own (Codex 0.39 wrote the token line first)
    let own = file(false, false);
    assert_eq!(sums(&own, own.len()), [1, 2, 4, 8, 16]);
    let _ = fs::remove_dir_all(&dir);
}

/// Codex names the session only in the first line. A file rewritten without it takes the id from its name (#147): its rows
/// stay in their session, also when it grows.
#[test]
fn a_rollout_without_its_first_line_stays_in_its_session() {
    let d = tmp("headless");
    let id = "019f0000-0000-7000-8000-00000000abcd";
    let p = d.join(format!("rollout-2026-07-06T02-00-00-{id}.jsonl"));
    let all: Vec<String> = rollout(true).into_iter().map(|l| l.replace(r#""id":"x1""#, &format!(r#""id":"{id}""#))).collect();
    let sids = |out: &Path| {
        let r = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(out.join("2026-07.parquet")).unwrap()).unwrap();
        let all = r.build().unwrap().flat_map(|b| merge::col_str(&b.unwrap(), "sid").iter().map(|s| s.unwrap_or("").to_string()).collect::<Vec<_>>());
        all.collect::<std::collections::BTreeSet<_>>()
    };
    let (whole, same, grown) = (d.join("whole"), d.join("same"), d.join("grown"));
    fs::write(&p, all.concat()).unwrap();
    index(&[(&p, &Ctx::default())], &whole, 1 << 20);
    index(&[(&p, &Ctx::default())], &same, 1 << 20);
    let want: std::collections::BTreeSet<_> = [id.to_string()].into();
    assert_eq!(sids(&whole), want);

    // the lines move up by one, so the row read again wins over the one that is there
    fs::write(&p, all[1..].concat()).unwrap();
    index(&[(&p, &Ctx::default())], &same, 1 << 20);
    assert_eq!(sids(&same), want);
    assert_eq!(rows(&same).len(), rows(&whole).len());

    // read in two parts, cut between an answer and its token line: the rows that waited are made again by the second run
    let half = all.iter().position(|l| l.contains(r#""text":"four""#)).unwrap() + 1;
    fs::write(&p, all[1..half].concat()).unwrap();
    let ctx = index(&[(&p, &Ctx::default())], &grown, 1 << 20).remove(0);
    assert_eq!(ctx.session, id, "no line names it, the file does");
    fs::write(&p, all[1..].concat()).unwrap();
    index(&[(&p, &ctx)], &grown, 1 << 20);
    assert_eq!(sids(&grown), want);
    assert_eq!(rows(&grown).len(), rows(&whole).len());
    let _ = fs::remove_dir_all(&d);
}

/// A fork's file holds its parent's first line as well. Without its own, all of it went to the parent's session.
#[test]
fn a_fork_without_its_first_line_is_not_its_parent() {
    let d = tmp("headless-fork");
    let (fork, parent) = ("019f0000-0000-7000-8000-0000000000ff", "019f0000-0000-7000-8000-0000000000aa");
    let meta = |id: &str| line("session_meta", 0, &format!(r#"{{"id":"{id}","cwd":"/w"}}"#));
    let say = |at, t: &str| line("response_item", at, &format!(r#"{{"type":"message","role":"user","content":[{{"type":"input_text","text":"{t}"}}]}}"#));
    let p = d.join(format!("rollout-2026-07-06T02-00-00-{fork}.jsonl"));
    let sids = |out: &Path| {
        let b = merge::month_reader(&out.join("2026-07.parquet")).build().unwrap();
        b.flat_map(|b| merge::col_str(&b.unwrap(), "sid").iter().map(|s| s.unwrap_or("").to_string()).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    fs::write(&p, [meta(parent), say(1, "asked before the fork"), say(2, "asked after it")].concat()).unwrap();
    index(&[(&p, &Ctx::default())], &d.join("cut"), 1 << 20);
    assert_eq!(sids(&d.join("cut")), [fork, fork]);
    // one that began as a copy of the parent's file, which the ledger knows, and goes on
    let half = Ctx { offset: 0, session: parent.into(), ..Ctx::default() };
    let c = index(&[(&p, &half)], &d.join("known"), 1 << 20);
    assert_eq!((sids(&d.join("known")), c[0].session.as_str()), (vec![fork.to_string(); 2], fork));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn the_name_of_a_transcript_ends_in_its_session() {
    let id = "019f0000-0000-7000-8000-00000000abcd";
    for name in ["rollout-2026-07-06T02-00-00-ID.jsonl", "rollout-2026-07-06T02-00-00-ID.jsonl.zst", "ID.jsonl", "2026-07-06T02-00-00-000Z_ID.jsonl"] {
        assert_eq!(engine::session_in_name(&format!("/w/{}", name.replace("ID", id))), id, "{name}");
    }
    for name in ["history.jsonl", "agent-a1b2.jsonl", "ID.json", "ID", "019f0000-0000-7000-8000-00000000abcg.jsonl", "ก่อน-0000-7000-8000-00000000abcd.jsonl", ".jsonl"] {
        assert_eq!(engine::session_in_name(&format!("/w/{}", name.replace("ID", id))), "", "{name}");
    }
}
