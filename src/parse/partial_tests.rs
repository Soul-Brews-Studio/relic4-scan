//! The partial merge (#99) against the whole one: the same rows after every run, whatever the runs bring.

use super::merge::{merge_month_in_groups, merge_month_partial};
use super::tests::{month_rows, tmp};
use super::*;

/// Made-up Claude lines of one week in July. `n` makes each line its own; `id`: an assistant line of that response.
fn line(n: usize, sid: usize, day: usize, sec: usize, cwd: &str, id: Option<&str>, timed: bool) -> String {
    // 16:59:58 UTC and the seconds after it: both sides of midnight in Bangkok
    let (d, s) = (day + (61198 + sec) / 86400, (61198 + sec) % 86400);
    let ts = if timed { format!(r#""timestamp":"2026-07-{:02}T{:02}:{:02}:{:02}.000Z","#, d, s / 3600, s / 60 % 60, s % 60) } else { String::new() };
    let head = format!(r#""sessionId":"s{sid}",{ts}"cwd":"{cwd}""#);
    let l = match id {
        Some(id) => format!(r#"{{"type":"assistant",{head},"message":{{"id":"{id}","role":"assistant","model":"m","usage":{{"input_tokens":{},"output_tokens":{}}},"content":[{{"type":"text","text":"a{n}"}},{{"type":"tool_use","id":"t{n}","name":"Bash","input":{{}}}}]}}}}"#, n % 7, 1 + n % 5),
        None => format!(r#"{{"type":"user",{head},"message":{{"role":"user","content":"u{n}"}}}}"#),
    };
    l + "\n"
}

#[test]
fn random_runs_give_the_rows_of_a_whole_merge() {
    let d = tmp("partial");
    let mut x = 11u64;
    let mut rnd = |n: usize| {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (x >> 33) as usize % n
    };
    let (mut partials, mut copied, mut again) = (0, 0, 0);
    let rounds: usize = std::env::var("PARTIAL_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(12);
    for round in 0..rounds {
        let (whole, part) = (d.join(format!("whole-{round}")), d.join(format!("part-{round}")));
        let cap = [usize::MAX, 1500][rnd(2)];
        // (n, sid, day, sec, id, has a time): every line written so far, for the copies
        let mut said: Vec<(usize, usize, usize, usize, Option<String>, bool)> = vec![];
        let mut ctx: HashMap<String, Ctx> = HashMap::new();
        let (mut today, mut files) = (2, 0);
        for step in 0..3 + rnd(6) {
            let mut jobs = vec![];
            let mut write = |name: String, text: &str, ctx: &mut HashMap<String, Ctx>| {
                let p = d.join(format!("r{round}-{name}.jsonl"));
                let mut all = fs::read(&p).unwrap_or_default();
                all.extend_from_slice(text.as_bytes());
                fs::write(&p, &all).unwrap();
                let sp = p.to_str().unwrap().to_string();
                jobs.push(Job { path: sp.clone(), size: all.len() as u64, verdict: String::new(), ctx: ctx.remove(&sp).unwrap_or_default() });
            };
            // the main file grows: mostly today, now and then a late day, a response over midnight, a line without a time
            let mut text = String::new();
            today += rnd(3) / 2;
            for _ in 0..1 + rnd(12) {
                let (n, day, sec) = (said.len(), if rnd(6) == 0 { 2 + rnd(today - 1) } else { today }, rnd(5));
                if rnd(3) == 0 {
                    let id = format!("msg_{:03}", 500 + n);
                    for k in 0..1 + rnd(3) {
                        said.push((n + k, 1 + n % 2, day, sec + k, Some(id.clone()), true));
                        text += &line(n + k, 1 + n % 2, day, sec + k, "/w", Some(&id), true);
                    }
                } else {
                    let timed = rnd(6) != 0;
                    said.push((n, 1 + n % 2, day, sec, None, timed));
                    text += &line(n, 1 + n % 2, day, sec, "/w", None, timed);
                }
            }
            write("main".into(), &text, &mut ctx);
            // a mirror: earlier lines from another folder (another hash), some with a smaller or larger response id (the
            // smaller one stays on the row, so the response loses a row); and plain copies
            if step > 0 && rnd(2) == 0 {
                files += 1;
                let mut text = String::new();
                for _ in 0..1 + rnd(6) {
                    let (n, sid, day, sec, id, timed) = said[rnd(said.len())].clone();
                    if !timed {
                        // the very line again, after a line of another day: it takes that line's time
                        text += &line(n, sid, day, sec, "/w", None, false);
                        continue;
                    }
                    let id = id.map(|id| match rnd(4) { 0 => id.replace("msg_", "msg_0"), 1 => id.replace("msg_", "msg_z"), _ => id });
                    text += &line(n, sid, day, sec, ["/w", "/mirror"][rnd(2)], id.as_deref(), true);
                }
                write(format!("copy{files}"), &text, &mut ctx);
            }
            let parts = d.join(format!("parts-{round}-{step}"));
            ctx.extend(run(jobs, &parts, "t@x", 2, false, true, None));
            if !parts.join("_parts/2026-07").exists() {
                continue;
            }
            merge_month_in_groups(&parts.join("_parts"), "2026-07", &whole, "t@x", cap, true);
            let had = part.join("2026-07.parquet").exists();
            match merge_month_partial(&parts.join("_parts"), "2026-07", &part, "t@x", cap) {
                Some(p) => {
                    (partials, copied) = (partials + 1, copied + p.copied);
                    again += (p.passes > 1) as usize;
                    assert_eq!(p.rows, month_rows(&part.join("2026-07.parquet")).len());
                }
                None => {
                    assert!(!had, "round {round}, step {step}: only a month that does not exist yet is merged whole");
                    merge_month_in_groups(&parts.join("_parts"), "2026-07", &part, "t@x", cap, true);
                }
            }
            let (a, b) = (month_rows(&whole.join("2026-07.parquet")), month_rows(&part.join("2026-07.parquet")));
            assert!(a == b, "round {round}, step {step}: {} rows whole, {} partial; first difference:\n{:?}", a.len(), b.len(),
                    a.iter().zip(&b).find(|(x, y)| x != y));
            let _ = fs::remove_dir_all(&parts);
        }
        let keys = |o: &Path| crate::manifest::build_at(o, "2026-08").into_iter().map(|e| (e.rows, e.keys)).collect::<Vec<_>>();
        assert_eq!(keys(&whole), keys(&part), "round {round}");
    }
    // (a month decoded twice is rare here: a_response_on_two_days_keeps_its_tokens_once makes one)
    assert!(partials > 3 * rounds && copied > 2 * rounds, "{partials} partial merges, {copied} groups copied");
    eprintln!("{rounds} rounds: {partials} partial merges, {copied} groups copied, {again} decoded twice");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_month_not_written_in_day_groups_is_merged_whole() {
    let d = tmp("partial-not");
    let src = d.join("s.jsonl");
    fs::write(&src, (0..20).map(|n| line(n, 1, 2 + n % 3, n, "/w", None, true)).collect::<String>()).unwrap();
    let job = || Job { path: src.to_str().unwrap().into(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx: Ctx::default() };
    run(vec![job()], &d.join("p"), "t@x", 2, false, true, None);
    let parts = d.join("p/_parts");
    assert!(merge_month_partial(&parts, "2026-07", &d.join("none"), "t@x", usize::MAX).is_none(), "no file yet");
    merge_month_in_groups(&parts, "2026-07", &d.join("one"), "t@x", usize::MAX, false);
    let before = fs::read(d.join("one/2026-07.parquet")).unwrap();
    assert!(merge_month_partial(&parts, "2026-07", &d.join("one"), "t@x", usize::MAX).is_none(), "one group of three days");
    assert_eq!(fs::read(d.join("one/2026-07.parquet")).unwrap(), before, "and nothing was written");
    assert!(!d.join("one/2026-07.parquet.part").exists());
    let _ = fs::remove_dir_all(&d);
}

/// A response with a row on each side of midnight: its tokens stand on the first row, on the earlier day.
#[test]
fn a_response_on_two_days_keeps_its_tokens_once() {
    let d = tmp("partial-two-days");
    let id = "msg_500";
    // lines 0 and 1: 16:59:59 and 17:00:01 UTC of the 2nd, so the 2nd and the 3rd in Bangkok; and a quiet day, the 5th
    let main = line(0, 1, 2, 1, "/w", Some(id), true) + &line(1, 1, 2, 3, "/w", Some(id), true) + &line(9, 1, 5, 0, "/w", None, true);
    // (c) the later row again from a mirror: the new copy holds the response's tokens, the row of the earlier day keeps them
    // (d) the earlier row again with a smaller id: the row takes it, and the tokens of the old id move to the later day
    let cases = [("c", line(1, 1, 2, 3, "/mirror", Some(id), true), 1), ("d", line(0, 1, 2, 1, "/mirror", Some("msg_100"), true), 2)];
    for (name, copy, passes) in cases {
        let (whole, part) = (d.join(format!("whole-{name}")), d.join(format!("part-{name}")));
        for (step, (file, text)) in [("main", main.as_str()), ("copy", copy.as_str())].into_iter().enumerate() {
            let p = d.join(format!("{name}-{file}.jsonl"));
            fs::write(&p, text).unwrap();
            let parts = d.join(format!("parts-{name}-{step}"));
            run(vec![Job { path: p.to_str().unwrap().into(), size: text.len() as u64, verdict: String::new(), ctx: Ctx::default() }], &parts, "t@x", 2, false, true, None);
            merge_month_in_groups(&parts.join("_parts"), "2026-07", &whole, "t@x", usize::MAX, true);
            match merge_month_partial(&parts.join("_parts"), "2026-07", &part, "t@x", usize::MAX) {
                None => {
                    assert_eq!(step, 0);
                    merge_month_in_groups(&parts.join("_parts"), "2026-07", &part, "t@x", usize::MAX, true);
                }
                // the 5th is copied; the 2nd and the 3rd are both decoded, one of them only for the response's tokens
                Some(p) => assert_eq!((p.copied, p.groups, p.passes), (1, 3, passes), "{name}"),
            }
        }
        let rows = month_rows(&whole.join("2026-07.parquet"));
        assert_eq!(month_rows(&part.join("2026-07.parquet")), rows, "{name}");
        // out_tokens is column 20: one row per response has them
        let with_tokens = rows.iter().filter(|r| !r.split('|').nth(20).unwrap().is_empty()).count();
        assert_eq!(with_tokens, if name == "c" { 1 } else { 2 }, "{name}: {rows:#?}");
    }
    let _ = fs::remove_dir_all(&d);
}

/// A line without a time takes the time of the line before it. A copy of it that wins (its path is lower) can stand on an
/// earlier day, before the row that has the tokens of their response: they move to it, and so that row's day is decoded too.
#[test]
fn a_row_that_moves_before_its_response_takes_the_tokens() {
    let d = tmp("partial-moves");
    let at = |ts: &str, typ: &str, payload: &str| format!(r#"{{"timestamp":"2026-07-{ts}Z","type":"{typ}","payload":{payload}}}"#) + "\n";
    let meta = |ts: &str| at(ts, "session_meta", r#"{"id":"x1","cwd":"/w"}"#) + &at(ts, "turn_context", r#"{"model":"g1"}"#);
    let say = |t: &str| format!(r#"{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"{t}"}}]}}"#);
    let two = format!(r#"{{"type":"response_item","payload":{}}}"#, say("two")) + "\n";
    let used = r#"{"type":"token_count","info":{"total_token_usage":{"output_tokens":9},"last_token_usage":{"input_tokens":5,"output_tokens":9}}}"#;
    let whole_file = meta("02T01:00:00.000") + &at("03T01:00:00.000", "response_item", &say("one"))
        + &at("04T01:00:00.000", "event_msg", r#"{"type":"agent_message","message":"one"}"#) + &two + &at("04T01:00:01.000", "event_msg", used);
    let files = [("sessions/2026/07/rollout-b.jsonl", whole_file), ("archived_sessions/rollout-a.jsonl", meta("02T02:00:00.000") + &two)];
    let (whole, part) = (d.join("whole"), d.join("part"));
    for (step, (file, text)) in files.iter().enumerate() {
        let p = d.join(".codex").join(file);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, text).unwrap();
        let parts = d.join(format!("parts-{step}"));
        run(vec![Job { path: p.to_str().unwrap().into(), size: text.len() as u64, verdict: String::new(), ctx: Ctx::default() }], &parts, "t@x", 2, false, true, None);
        merge_month_in_groups(&parts.join("_parts"), "2026-07", &whole, "t@x", usize::MAX, true);
        match merge_month_partial(&parts.join("_parts"), "2026-07", &part, "t@x", usize::MAX) {
            None => {
                assert_eq!(step, 0);
                merge_month_in_groups(&parts.join("_parts"), "2026-07", &part, "t@x", usize::MAX, true);
            }
            Some(p) => assert_eq!((p.copied, p.groups, p.passes), (0, 2, 2)),
        }
    }
    let rows = month_rows(&whole.join("2026-07.parquet"));
    let has = |t: &str| !rows.iter().find(|r| r.contains(&format!("|{t}|"))).unwrap().split('|').nth(20).unwrap().is_empty();
    assert_eq!((rows.len(), has("two"), has("one")), (2, true, false), "{rows:#?}");
    assert_eq!(month_rows(&part.join("2026-07.parquet")), rows);
    let _ = fs::remove_dir_all(&d);
}
