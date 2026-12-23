use super::*;

const U: &str = "0b867d73-405b-4b03-8c46-aee7648f1bd7";

#[test]
fn tiers() {
    let h = "/Users/x/.claude/projects/-opt-Code-github-com-laris-co-neo";
    assert_eq!(tier_of(&format!("{h}/{U}.jsonl")), "main");
    assert_eq!(tier_of(&format!("{h}/{U}/subagents/agent-a1.jsonl")), "subagent");
    assert_eq!(tier_of(&format!("{h}/{U}/subagents/workflows/wf_1/agent-a2.jsonl")), "workflow-agent");
    assert_eq!(tier_of(&format!("{h}/{U}/subagents/workflows/wf_1/journal.jsonl")), "other");
    assert_eq!(tier_of(&format!("/Users/x/.codex/sessions/2026/07/01/rollout-2026-07-01T00-00-00-{U}.jsonl")), "main");
    assert_eq!(tier_of("/Users/x/.codex/sessions/rollout-x.jsonl"), "other");
    assert_eq!(tier_of("/Users/x/.omp/agent/sessions/p/2026_ab12-cd.jsonl"), "main");
    // an omp subagent: a task's transcript inside its parent session's folder
    assert_eq!(tier_of(&format!("/Users/x/.omp/agent/sessions/p/2026-10-13T02-07-20-692Z_{U}/GqlShapes.jsonl")), "subagent");
    assert_eq!(tier_of(&format!("/Users/x/.omp/agent/sessions/p/2026-10-13T02-07-20-692Z_{U}.jsonl")), "main");
    assert_eq!(tier_of("/Users/x/.omx/logs/run.jsonl"), "main");
    assert_eq!(tier_of("/Users/x/.omx/history.jsonl"), "other");
    assert_eq!(tier_of("/Users/x/.claude/history.jsonl"), "other");
    // the scan uses the very same rules
    assert_eq!(crate::scan::tier("/Users/x/.omp/agent/sessions/p/2026_ab12-cd.jsonl"), "main");
}

#[test]
fn repos_and_projects() {
    let p = format!("/h/.claude/projects/-opt-Code-github-com-Soul-Brews-Studio-relic4-scan/{U}.jsonl");
    assert_eq!(proj_of(&p).as_deref(), Some("-opt-Code-github-com-Soul-Brews-Studio-relic4-scan"));
    assert_eq!(cat_of("claude", proj_of(&p).as_deref()), "relic4-scan");
    assert_eq!(cat_of("claude", Some("-opt-Code-github-com-laris-co-neo-oracle-wt-fix-x")), "neo-oracle");
    assert_eq!(cat_of("claude", Some("-Users-x-proj-worktrees-thing-wt-2")), "thing");
    assert_eq!(cat_of("claude", Some("-Users-x-oracle-probe-cwd-1")), "probe (automated)");
    assert_eq!(cat_of("claude", Some("-Users-x")), "home / other");
    assert_eq!(cat_of("claude", None), "(no project dir)");
    assert_eq!(cat_of("codex", None), "codex (no cwd in path)");
    assert_eq!(parent_of(&format!("/h/p/{U}/subagents/agent-1.jsonl")).as_deref(), Some(U));
    assert_eq!(parent_of(&format!("/Users/x/.omp/agent/sessions/p/2026-10-13T02-07-20-692Z_{U}/GqlShapes.jsonl")).as_deref(), Some(U));
    assert_eq!(home_of(&p), "/h/.claude");
    // `claude --session-id` takes what uuidgen gives, and on a Mac that is in capitals
    let p = p.replace(U, &U.to_uppercase());
    assert_eq!((tier_of(&p), cat_of("claude", proj_of(&p).as_deref()).as_str()), ("main", "relic4-scan"));
}

/// The id in a file's name is its session's, wherever it lies; a name without one leaves it to the rows.
#[test]
fn whose_file_it_is() {
    let of = |p: &str| sid_of(p, tier_of(p), Some("said")).unwrap_or_default();
    let omp = format!("/h/.omp/agent/sessions/p/2026-10-13T02-07-20-692Z_{U}");
    for p in [format!("/h/.claude/projects/-w/{U}.jsonl"), format!("/h/.codex/sessions/2026/07/01/rollout-2026-07-01T00-00-00-{U}.jsonl"),
              format!("/h/.codex/archived_sessions/rollout-2026-07-01T00-00-00-{U}.jsonl.zst"), format!("{omp}.jsonl"), format!("/backup/2026_{U}.jsonl")] {
        assert_eq!(of(&p), U, "{p}");
    }
    assert_eq!(of(&format!("/h/.claude/projects/-w/{U}/subagents/agent-a1.jsonl")), "a1", "not the one it works for, which its rows carry");
    for p in [format!("{omp}/Task.jsonl"), "/h/.gemini/tmp/x/chats/session-1.jsonl".into(), "/h/.grokbot/sessions/a/chat.jsonl".into(), "/h/.claude/projects/-w/kept.jsonl".into(),
              format!("/h/.grokbot/sessions/a/{U}.jsonl"), format!("/h/.thclaws/{U}.jsonl")] {
        assert_eq!(of(&p), "said", "{p}");
    }
    assert_eq!(of("/h/.claude/projects/-w/agent-5e6f7a8b.jsonl"), "", "an agent of an older Claude Code is no copy of the session it works for");
    // without an id in the rows, the name stands for the session: of two tasks of one name, with the folder of theirs
    let (a, b) = (format!("{omp}/Task.jsonl"), format!("{omp}/Task.jsonl").replace("0b867d73", "1b867d73"));
    assert_ne!(key_of(whose(&a, "subagent"), ""), key_of(whose(&b, "subagent"), ""));
}

#[test]
fn msg_key_keeps_null_apart_from_empty() {
    assert_ne!(msg_key(Some("user"), None, Some("x")), msg_key(Some("user"), Some(""), Some("x")));
    assert_ne!(msg_key(Some("ab"), Some("c"), None), msg_key(Some("a"), Some("bc"), None));
    assert_eq!(msg_key(Some("user"), Some("t"), Some("x")), msg_key(Some("user"), Some("t"), Some("x")));
}

#[test]
fn months_and_cache_round_trip() {
    assert_eq!(month_of("2026-07.parquet"), Some("2026-07"));
    assert_eq!(month_of("undated.parquet"), Some("undated"));
    assert_eq!(month_of("58700-03.parquet"), Some("58700-03"), "a time in another unit");
    for kept in [".parquet", "2026-08.bad.parquet", "2026-08 copy.parquet", "2026-07 2.parquet", "2026-07 (1).parquet", "._2026-07.parquet",
                 "2026-07.sync-conflict-20261201.parquet", "2026-07-01.parquet"] {
        assert_eq!(month_of(kept), None, "{kept} is no month of the index");
    }
    assert_eq!(month_of("_state.tsv"), None);
    let a = Agg { n_rows: 5, text_rows: 2, text_msgs: 1, by: [1, 1, 0, 2, 1, 1], first_ts: Some(String::new()), last_ts: None, sid: String::new() };
    let line = format!("F\tp\t{}", agg_tsv(&a));
    let c: Vec<&str> = line.split('\t').collect();
    assert_eq!(c.len(), 13);
    let b = agg_from(&c[2..]);
    assert_eq!((b.n_rows, b.by, b.first_ts, b.last_ts), (5, [1, 1, 0, 2, 1, 1], Some(String::new()), None));
}

/// The id a file's rows carry is its session's: a subagent's rows carry the id of the session it works for.
#[test]
fn a_file_is_of_the_session_its_rows_name() {
    let of = |path: &str, sids: &[&str]| {
        let mut a = Agg::default();
        sids.iter().for_each(|s| a.says(s, path));
        a.sid
    };
    assert_eq!(of("/w/_u1/Task.jsonl", &["", "a", "u1", "b"]), "a", "the first, when the name holds none of them");
    assert_eq!(of("/w/rollout-u2.jsonl", &["u1", "u2", "u1"]), "u2", "a fork begins with the rows of the session it came from");
    assert_eq!(of("/w/rollout-u2.jsonl", &["u1"]), "u1");
    assert_eq!(of("/w/x.jsonl", &[""]), "");
}

#[test]
fn usage_adds_ranks_and_survives_the_cache() {
    let mut a = Usage { out: 10, inp: 2, cache_read: 5, cache_write: 1, models: BTreeMap::from([("opus".to_string(), 2), ("haiku".to_string(), 1)]) };
    a.add(&Usage { out: 5, inp: 1, cache_read: 0, cache_write: 0, models: BTreeMap::from([("haiku".to_string(), 3)]) });
    assert_eq!((a.out, a.inp, a.cache_read, a.cache_write), (15, 3, 5, 1));
    assert_eq!(a.ranked(), (vec!["haiku".to_string(), "opus".to_string()], vec![4, 2]));
    let d = std::env::temp_dir().join(format!("relic-scan-test-{}-usage", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let mut m = MonthAgg::default();
    let b = Key::Id("b".into());
    m.usage.insert(b.clone(), a.clone());
    m.files.insert("/p".into(), Agg { n_rows: 1, sid: "a\tb\n\"".into(), ..Agg::default() });
    m.sids.insert("a\tb\n\"".into(), Named { first_ts: Some("2026".into()), last_ts: None, path: "/p".into() });
    let p = d.join("2026-07.tsv");
    save_cache(&p, "1\t2.3", "t@x", &m);
    let back = load_cache(&p, "1\t2.3", "t@x").expect("cache reads back");
    assert_eq!(back.usage[&b], a);
    assert_eq!((back.files["/p"].n_rows, back.files["/p"].sid.as_str()), (1, "a\tb\n\""), "an id is text from a transcript");
    assert_eq!(back.sids, m.sids);
    // a cache that lost its end, or a byte of a line, is none: the month is counted again
    let whole = fs::read(&p).unwrap();
    let cut = whole[..whole.len() - 1].iter().rposition(|&c| c == b'\n').unwrap() + 1;
    fs::write(&p, &whole[..cut]).unwrap();
    assert!(load_cache(&p, "1\t2.3", "t@x").is_none());
    for damaged in [0xff, b'3'] {
        let (first, rest) = whole.split_at(whole.iter().position(|&c| c == b'\n').unwrap());
        let rest = rest.iter().map(|&c| if c == b'2' { damaged } else { c });
        fs::write(&p, first.iter().copied().chain(rest).collect::<Vec<u8>>()).unwrap();
        assert!(load_cache(&p, "1\t2.3", "t@x").is_none(), "another digit is another count");
    }
    let _ = fs::remove_dir_all(&d);
}

/// Claude Code deletes the file of an old session, but not the folder beside it with its subagents. Their rows carry the id of
/// the session, so it is a session here too (#156). The same goes for any id that only rows of another session's file carry.
#[test]
fn a_session_that_only_other_files_name_has_its_row() {
    let d = std::env::temp_dir().join(format!("relic-scan-test-{}-lone", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    let id = |n: u32| format!("{n:08}-0000-4000-8000-000000000000");
    let line = |n: u32, day: &str, more: &str| {
        format!(r#"{{"type":"assistant","sessionId":"{}","timestamp":"2026-{day}T02:00:00.000Z","cwd":"/w","gitBranch":"fix","version":"2.1.9"{more},"message":{{"role":"assistant","content":"{day}"}}}}"#, id(n)) + "\n"
    };
    let put = |file: String, lines: &[String]| {
        let p = d.join("root/.claude/projects/-w-github-com-nazt-shop").join(file);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, lines.concat()).unwrap();
    };
    // 1: only its subagents are left, in two months; 2: a session with a subagent; 3: 2 was resumed from it, and went on elsewhere
    put(format!("{}/subagents/agent-a1.jsonl", id(1)), &[line(1, "07-05", r#","agentId":"a1""#)]);
    put(format!("{}/subagents/agent-a2.jsonl", id(1)), &[line(1, "08-02", r#","agentId":"a2""#)]);
    put(format!("{}.jsonl", id(2)), &[line(3, "07-01", "").replace("2.1.9", "2.1.1").replace("fix", "old"), line(2, "07-02", "")]);
    put(format!("{}/subagents/agent-a3.jsonl", id(2)), &[line(2, "07-03", r#","agentId":"a3""#)]);
    // 4: a Codex session, whose file is not named for its id alone
    let codex = d.join(format!("root/.codex/sessions/2026/07/06/rollout-2026-07-06T09-00-00-{}.jsonl", id(4)));
    fs::create_dir_all(codex.parent().unwrap()).unwrap();
    fs::write(codex, [
        format!(r#"{{"type":"session_meta","timestamp":"2026-07-06T02:00:00.000Z","payload":{{"id":"{}","cwd":"/w"}}}}"#, id(4)),
        r#"{"type":"response_item","timestamp":"2026-07-06T02:00:00.000Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}}"#.into(),
    ].map(|l| l + "\n").concat()).unwrap();
    let out = d.join("out");
    let run = || {
        crate::run_inner(crate::RunArgs {
            out: out.display().to_string(), roots: vec![d.join("root").display().to_string()], depth: 8, threads: 2, exclude: vec![], full: false,
            agent: Some("t@x".into()), jt_compat: false, only: vec![], kind: vec![], month: None, day: None, from: None, to: None, dry_run: false,
        }, None, false);
        let cols = ["sid", "tier", "copies", "n_rows", "cat", "first_ts", "last_ts", "months", "cwd", "branch", "version", "title"];
        let mut v = crate::parse::tests::table(&out.join("meta/sessions.parquet"), &cols);
        v.sort();
        v
    };
    let row = |sid: String, tier: &str, own: &str, from: &str, to: &str, months: &str| {
        format!("{sid}|{tier}|{own}|shop|2026-{from}T02:00:00.000Z|2026-{to}T02:00:00.000Z|[{months}]|/w|fix|2.1.9|")
    };
    let mut want = vec![
        row(id(1), "main", "0|0", "07-05", "08-02", "2026-07, 2026-08"),
        row("a1".into(), "subagent", "1|1", "07-05", "07-05", "2026-07"),
        row("a2".into(), "subagent", "1|1", "08-02", "08-02", "2026-08"),
        row(id(2), "main", "1|2", "07-01", "07-02", "2026-07"),
        row("a3".into(), "subagent", "1|1", "07-03", "07-03", "2026-07"),
        row(id(3), "main", "0|0", "07-01", "07-01", "2026-07").replace("|fix|2.1.9|", "|||"),
        row(id(4), "main", "1|1", "07-06", "07-06", "2026-07").replace("|shop|", "|codex (no cwd in path)|").replace("|fix|2.1.9|", "|||"),
    ];
    want.sort();
    assert_eq!(run(), want);
    assert_eq!(run(), want, "from the caches");
    // its own file turns up: one row, the file's
    put(format!("{}.jsonl", id(1)), &[line(1, "07-04", "")]);
    let at = want.iter().position(|r| r.starts_with(&id(1))).unwrap();
    want[at] = row(id(1), "main", "1|1", "07-04", "07-04", "2026-07");
    assert_eq!(run(), want);
    let _ = fs::remove_dir_all(&d);
}

/// One row for each session, whatever its file is called: two omp sessions with a task of one name, a task's own task, a rollout
/// with another time in its name, and files with names or in places that no agent gives them. Before #156 the rows of the last
/// were of no session; then a row said their file was deleted.
#[test]
fn a_session_is_told_by_its_file_whatever_it_is_called() {
    let h = crate::carry::tests::Home::new("names");
    let id = |n: u32| format!("{n:08}-0000-4000-8000-000000000000");
    let omp = |n: u32, rows: u32| {
        let mut v = vec![format!(r#"{{"type":"session","version":3,"id":"{}","timestamp":"2026-12-01T01:00:00.000Z","cwd":"/w/{n}"}}"#, id(n)) + "\n"];
        v.extend((0..rows).map(|i| format!(r#"{{"type":"message","timestamp":"2026-12-01T02:{i:02}:00.000Z","message":{{"role":"user","content":"{n} {i}"}}}}"#) + "\n"));
        v
    };
    let claude = |n: u32, rows: u32| -> Vec<String> {
        (0..rows).map(|i| format!(r#"{{"type":"user","sessionId":"{}","timestamp":"2026-12-02T02:{i:02}:00.000Z","cwd":"/w/{n}","message":{{"role":"user","content":"{n} {i}"}}}}"#, id(n)) + "\n").collect()
    };
    let codex = [format!(r#"{{"type":"session_meta","timestamp":"2026-12-03T02:00:00.000Z","payload":{{"id":"{}","cwd":"/w/9"}}}}"#, id(9)) + "\n",
                 r#"{"type":"response_item","timestamp":"2026-12-03T02:00:00.000Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}}"#.to_string() + "\n"];
    let (top, rollout) = (".omp/agent/sessions/-w", |t: u32| format!(".codex/sessions/2026/12/03/rollout-2026-12-03T{t:02}-00-00-{}.jsonl", id(9)));
    for n in [1, 2] {
        h.write(&format!("{top}/2026-12-01T01-00-00-000Z_{}.jsonl", id(n)), &omp(n, 1));
        h.write(&format!("{top}/2026-12-01T01-00-00-000Z_{}/Review.jsonl", id(n)), &omp(10 + n, 1 + n));
    }
    h.write(&format!("{top}/2026-12-01T01-00-00-000Z_{}/Review/Look.jsonl", id(1)), &omp(21, 4));
    h.write(".claude/projects/-w/kept-by-hand.jsonl", &claude(5, 5));
    h.write(".grokbot/sessions/a/chat.jsonl", &claude(6, 2));
    h.write("mirror/.grokbot/sessions/a/chat.jsonl", &claude(6, 2)[..1]);
    h.write(".grokbot/sessions/b/chat.jsonl", &claude(7, 1));
    h.write(&rollout(9), &codex);
    h.index("out", "t@x", &[], &[]);
    fs::rename(h.path(&rollout(9)), h.path(&rollout(10))).unwrap();
    let out = h.index("out", "t@x", &[], &[]);
    let told = |out: &Path| {
        let mut v = crate::parse::tests::table(&out.join("meta/sessions.parquet"), &["sid", "tier", "parent_sid", "copies", "n_rows", "text_msgs", "cwd"]);
        v.iter_mut().for_each(|s| *s = s.replace("-0000-4000-8000-000000000000", "").replace("000000", ""));
        v.sort();
        v
    };
    let mut want = vec!["01|main||1|1|1|/w/1", "02|main||1|1|1|/w/2", "05|main||1|5|5|/w/5", "06|main||2|2|2|/w/6", "07|main||1|1|1|/w/7", "09|main||1|1|1|/w/9",
                        "11|subagent|01|1|2|2|/w/11", "12|subagent|02|1|3|3|/w/12", "21|subagent|01|1|4|4|/w/21"];
    assert_eq!(told(&out), want);
    // every row of the months is of one session
    let rows = crate::parse::tests::month_rows(&out.join("2026-12.parquet")).len();
    assert_eq!(rows, 20);

    // a file that is gone keeps its place, and the number of omp's file format is no version
    fs::remove_file(h.path(&format!("{top}/2026-12-01T01-00-00-000Z_{}/Review.jsonl", id(1)))).unwrap();
    fs::remove_file(h.path(".claude/projects/-w/kept-by-hand.jsonl")).unwrap();
    let mut st = crate::state::load(&out);
    st.values_mut().for_each(|s| s.ctx.meta.version = "3".into());
    crate::state::save(&out, &st);
    h.index("out", "t@x", &[], &[]);
    (want[2], want[6]) = ("05|main||0|5|5|/w/5", "11|subagent|01|0|2|2|/w/11");
    assert_eq!(told(&out), want);
    let versions = crate::parse::tests::table(&out.join("meta/sessions.parquet"), &["version"]);
    assert!(versions.iter().all(|v| v.is_empty()), "{versions:?}");

    // a task's name used again: each of the two has its rows and its folder, also when the file is gone
    let look = format!("{top}/2026-12-01T01-00-00-000Z_{}/Review/Look.jsonl", id(1));
    h.write(&look, &omp(22, 1));
    h.index("out", "t@x", &[], &[]);
    want.splice(8.., ["21|subagent|01|0|4|4|/w/21", "22|subagent|01|1|1|1|/w/22"]);
    assert_eq!(told(&out), want);
    fs::remove_file(h.path(&look)).unwrap();
    h.index("out", "t@x", &[], &[]);
    want[9] = "22|subagent|01|0|1|1|/w/22";
    assert_eq!(told(&out), want);
}

#[test]
fn a_response_over_a_months_end_is_counted_once() {
    // what month_agg makes of one session: `rs` = (response id, tokens, model, is it on an edge day)
    let k = Key::Id("b".into());
    let month = |rs: &[(&str, [i64; 4], Option<&str>, bool)]| {
        let mut m = MonthAgg::default();
        for (id, tok, model, edge) in rs {
            let u = Usage { out: tok[0], inp: tok[1], cache_read: tok[2], cache_write: tok[3],
                            models: model.iter().map(|x| (x.to_string(), 1)).collect() };
            m.usage.entry(k.clone()).or_default().add(&u);
            if *edge {
                m.edges.entry(k.clone()).or_default().insert(id.to_string(), Edge { tok: *tok, model: model.map(str::to_string) });
            }
        }
        m
    };
    let june = month(&[("a", [10, 1, 0, 0], Some("opus"), false), ("b\t\"\n", [7, 3, 100, 5], Some("opus"), true)]);
    // the later month's copy grew (it holds the response's last line), and names the model
    let july = month(&[("b\t\"\n", [9, 3, 100, 5], Some("opus"), true), ("c", [1, 1, 1, 1], Some("haiku"), true)]);
    // the same response a third time, without a model: nothing new
    let august = month(&[("c", [1, 1, 1, 1], None, true)]);
    let d = std::env::temp_dir().join(format!("relic-scan-test-{}-edges", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let mut all = Usages::default();
    let back = [&june, &july, &august].map(|m| {
        save_cache(&d.join("m.tsv"), "1\t2.3", "t@x", m);
        let back = load_cache(&d.join("m.tsv"), "1\t2.3", "t@x").expect("cache reads back");
        assert_eq!(back.edges, m.edges, "an id with a tab, a quote and a line end survives the cache");
        back
    });
    back.iter().for_each(|m| all.add(m, |k| k));
    let _ = fs::remove_dir_all(&d);
    assert_eq!(all.sum[&k], Usage { out: 10 + 9 + 1, inp: 1 + 3 + 1, cache_read: 100 + 1, cache_write: 5 + 1,
                                    models: BTreeMap::from([("opus".to_string(), 2), ("haiku".to_string(), 1)]) });
}

#[test]
fn the_first_and_the_last_day_are_the_edge() {
    for (t, want) in [("2026-07-01T00:00:00.000+07:00", true), ("2026-06-30T23:59:59.000+07:00", true), ("2026-06-29T23:59:59.000+07:00", false),
                      ("2024-02-28T12:00:00.000+07:00", false), ("2026-02-28T12:00:00.000+07:00", true), ("2024-02-29T12:00:00.000+07:00", true),
                      ("2026-12-31T12:00:00.000+07:00", true), ("2026-12-30T12:00:00.000+07:00", false), ("", false), ("ไทย", false)] {
        assert_eq!(at_the_edge(t), want, "{t}");
    }
}

/// However a file is renamed, moved, mirrored or copied by hand, its session has one row, with the files that are on disk and all
/// of its messages: what a new index says.
#[test]
fn a_session_has_one_row_wherever_its_files_go() {
    let h = crate::carry::tests::Home::new("places");
    let id = crate::carry::tests::uuid;
    let claude = |n: u32, min: std::ops::Range<u32>| -> Vec<String> {
        min.map(|i| format!(r#"{{"type":"user","sessionId":"{}","timestamp":"2026-12-02T02:{i:02}:00.000Z","cwd":"/w/{n}","message":{{"role":"user","content":"{n} {i}"}}}}"#, id(n)) + "\n").collect()
    };
    let omp = |n: u32| vec![format!(r#"{{"type":"session","version":3,"id":"{}","timestamp":"2026-12-01T01:00:00.000Z","cwd":"/w/{n}"}}"#, id(n)) + "\n",
                            format!(r#"{{"type":"message","timestamp":"2026-12-01T02:00:00.000Z","message":{{"role":"user","content":"omp {n}"}}}}"#) + "\n"];
    let told = |out: &Path| {
        let cols = ["sid", "tier", "parent_sid", "copies", "size", "n_rows", "first_ts", "last_ts", "cwd"];
        let mut v = crate::parse::tests::table(&out.join("meta/sessions.parquet"), &cols);
        v.iter_mut().for_each(|s| *s = s.replace("-0000-4000-8000-000000000000", "").replace("000000", "").replace("2026-12-02T02:", "").replace(":00.000Z", ""));
        v.sort();
        v
    };
    let step = |what: &str| {
        let out = h.index("out", "t@x", &[], &[]);
        let _ = fs::remove_dir_all(h.0.join("fresh"));
        assert_eq!(told(&out), told(&h.index("fresh", "t@x", &[], &[])), "{what}");
        told(&out).into_iter().map(|s| { let c: Vec<&str> = s.split('|').collect(); [&c[..4], &c[5..8]].concat().join("|") }).collect::<Vec<_>>()
    };
    let mv = |a: &str, b: &str| {
        fs::create_dir_all(h.path(b).parent().unwrap()).unwrap();
        fs::rename(h.path(a), h.path(b)).unwrap();
    };
    // two chats of one name; a chat; a session; a task of omp; two agents of an older Claude Code, whose session nobody saw
    let (gemini, grok, session) = (".gemini/tmp/x/chats/session-a.jsonl", ".grokbot/sessions/a/chat.jsonl", format!(".claude/projects/-w/{}.jsonl", id(5)));
    h.write("one/.thclaws/sessions/chat.jsonl", &claude(1, 0..2));
    h.write("two/.thclaws/sessions/chat.jsonl", &claude(2, 0..3));
    h.write(gemini, &claude(3, 0..2));
    h.write(grok, &claude(4, 0..2));
    h.write(&session, &claude(5, 0..2));
    let task = |of: u32| format!(".omp/agent/sessions/-w/2026-12-01T01-00-00-000Z_{}/0-Task.jsonl", id(of));
    h.write(&task(7), &omp(6));
    h.write(".claude/projects/-w/agent-1e6f7a8b.jsonl", &claude(9, 3..5));
    h.write(".claude/projects/-w/agent-5e6f7a8b.jsonl", &claude(9, 5..8));
    let mut want = vec!["01|main||1|2|00|01", "02|main||1|3|00|02", "03|main||1|2|00|01", "04|main||1|2|00|01", "05|main||1|2|00|01",
                        "06|subagent|07|1|1|2026-12-01T02:00|2026-12-01T02:00", "09|main||0|0|03|07"];
    assert_eq!(step("as they were made"), want);
    mv(gemini, ".gemini/tmp/x/chats/session-b.jsonl");
    mv(grok, ".grokbot/sessions/b/chat.jsonl");
    mv(&session, ".claude/projects/-w/kept-by-hand.jsonl");
    assert_eq!(step("under another name"), want);
    h.write("mirror/.grokbot/sessions/b/chat.jsonl", &claude(4, 0..2));
    h.write(&task(8), &omp(6));
    (want[3], want[5]) = ("04|main||2|2|00|01", "06|subagent|07|2|1|2026-12-01T02:00|2026-12-01T02:00");
    assert_eq!(step("with a copy"), want);
    fs::remove_file(h.path(".grokbot/sessions/b/chat.jsonl")).unwrap();
    h.write("mirror/.grokbot/sessions/b/chat.jsonl", &claude(4, 0..4));
    h.write(".claude/projects/-w/kept-by-hand.jsonl", &claude(5, 0..3));
    // the name of a task again, while a mirror holds the first one
    h.write(&format!("mirror/{}", task(7)), &omp(6));
    h.write(&task(7), &omp(16));
    want[3..].copy_from_slice(&["04|main||1|4|00|03", "05|main||1|3|00|02", "06|subagent|08|2|1|2026-12-01T02:00|2026-12-01T02:00", "09|main||0|0|03|07"]);
    want.push("16|subagent|07|1|1|2026-12-01T02:00|2026-12-01T02:00");
    assert_eq!(step("gone on"), want);
}

/// A session that only its subagents name: it began where the first of them did, and ran last with what the newest line of any of
/// them says, whichever comes first by its path; its project is that of one that is still there.
#[test]
fn the_newest_of_its_subagents_says_how_a_session_ran_last() {
    let h = crate::carry::tests::Home::new("newest");
    let id = crate::carry::tests::uuid(1);
    let agent = |home: &str, proj: &str, a: u32| format!("{home}/projects/{proj}/{id}/subagents/agent-a000000000000000{a}.jsonl");
    let line = |min: u32, cwd: &str, version: &str| {
        format!(r#"{{"type":"user","sessionId":"{id}","timestamp":"2026-12-01T02:{min:02}:00.000Z","cwd":"{cwd}","gitBranch":"b{min}","version":"{version}","message":{{"role":"user","content":"m{min}"}}}}"#) + "\n"
    };
    let (first, second) = ([line(2, "/w/b", "2.1.2"), line(9, "/w/b", "2.1.9")], [line(1, "/w/a", "2.1.1"), line(3, "/w/a", "2.1.3")]);
    h.write(&agent(".claude", "-w", 1), &first);
    h.write(&agent(".claude", "-w", 2), &second);
    // a backup that comes before both by its path, and has less
    h.write(&agent(".claude-backup", "-w", 1), &first[..1]);
    let lone = |out: &Path| {
        let cols = ["sid", "copies", "n_rows", "cwd", "branch", "version", "proj", "first_ts", "last_ts"];
        let v = crate::parse::tests::table(&out.join("meta/sessions.parquet"), &cols);
        v.into_iter().find(|s| s.starts_with(&id)).unwrap()[id.len()..].replace("2026-12-01T02:", "").replace(":00.000Z", "")
    };
    let out = h.index("out", "t@x", &[], &[]);
    assert_eq!(lone(&out), "|0|0|/w/a|b9|2.1.9|-w|01|09");
    fs::rename(h.path(".claude/projects/-w"), h.path(".claude/projects/-new")).unwrap();
    fs::remove_dir_all(h.path(".claude-backup")).unwrap();
    h.index("out", "t@x", &[], &[]);
    let fresh = h.index("fresh", "t@x", &[], &[]);
    assert_eq!((lone(&out), lone(&fresh)), ("|0|0|/w/a|b9|2.1.9|-new|01|09".into(), "|0|0|/w/a|b9|2.1.9|-new|01|09".into()));
}
