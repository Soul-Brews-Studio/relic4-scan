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
    // a Claude session's id is its file name; a codex rollout and a task-named omp subagent take the id inside the file
    assert_eq!(extract(&rx().uuid_file, &format!("{U}.jsonl"), 1), U);
    assert_eq!(extract(&rx().uuid_file, &format!("rollout-2026-07-01T00-00-00-{U}.jsonl"), 1), "");
    assert_eq!(extract(&rx().uuid_file, "GqlShapes.jsonl", 1), "");
    assert_eq!(home_of(&p), "/h/.claude");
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
    assert_eq!(month_of(".parquet"), None);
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
    m.usage.insert(("b".into(), "main".into()), a.clone());
    m.files.insert("/p".into(), Agg { n_rows: 1, sid: "a\tb\n\"".into(), ..Agg::default() });
    m.sids.insert("a\tb\n\"".into(), Named { first_ts: Some("2026".into()), last_ts: None, path: "/p".into() });
    let p = d.join("2026-07.tsv");
    save_cache(&p, "1\t2.3", "t@x", &m);
    let back = load_cache(&p, "1\t2.3", "t@x").expect("cache reads back");
    assert_eq!(back.usage[&("b".to_string(), "main".to_string())], a);
    assert_eq!((back.files["/p"].n_rows, back.files["/p"].sid.as_str()), (1, "a\tb\n\""), "an id is text from a transcript");
    assert_eq!(back.sids, m.sids);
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
    // 1: only its subagents are left, in two months; 2: a session with a subagent; 3: a line of it stands in the file of 2
    put(format!("{}/subagents/agent-a1.jsonl", id(1)), &[line(1, "07-05", r#","agentId":"a1""#)]);
    put(format!("{}/subagents/agent-a2.jsonl", id(1)), &[line(1, "08-02", r#","agentId":"a2""#)]);
    put(format!("{}.jsonl", id(2)), &[line(3, "07-01", ""), line(2, "07-02", "")]);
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
        row(id(3), "main", "0|0", "07-01", "07-01", "2026-07"),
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

    // a task's name used again: the rows of the first one are still a subagent's, not a session's of its own
    let look: Vec<String> = omp(22, 1).iter().map(|l| l.replace("/w/22", "/w/21")).collect();
    h.write(&format!("{top}/2026-12-01T01-00-00-000Z_{}/Review/Look.jsonl", id(1)), &look);
    h.index("out", "t@x", &[], &[]);
    want.splice(8.., ["21|subagent|01|0|0|0|/w/21", "22|subagent|01|1|5|5|/w/21"]);
    assert_eq!(told(&out), want);
}

#[test]
fn a_response_over_a_months_end_is_counted_once() {
    // what month_agg makes of one session: `rs` = (response id, tokens, model, is it on an edge day)
    let k = ("b".to_string(), "main".to_string());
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
    for m in [&june, &july, &august] {
        save_cache(&d.join("m.tsv"), "1\t2.3", "t@x", m);
        let back = load_cache(&d.join("m.tsv"), "1\t2.3", "t@x").expect("cache reads back");
        assert_eq!(back.edges, m.edges, "an id with a tab, a quote and a line end survives the cache");
        all.add(&back);
    }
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
