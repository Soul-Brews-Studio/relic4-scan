use super::*;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("relic-scan-test-{}-ledger-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}
fn line(i: usize, word: &str) -> String {
    format!(r#"{{"type":"user","sessionId":"s1","timestamp":"2026-07-01T00:{:02}:00.000Z","message":{{"role":"user","content":"{word} {i}"}}}}"#, i % 60) + "\n"
}
fn body(n: usize, word: &str) -> String {
    (0..n).map(|i| line(i, word)).collect()
}

#[test]
fn answers_same_update_past_changed_never() {
    let d = tmp("answers");
    let a = d.join("a.jsonl");
    fs::write(&a, body(10, "hello")).unwrap();
    let ap = a.to_str().unwrap();
    // the chain the parser keeps is the chain the ledger computes from the bytes
    let st = crate::parse::Stats::default();
    let ctx = crate::parse::parse_file(ap, &crate::parse::Ctx::default(), false, &st, &mut |_| {}).unwrap();
    assert_eq!(chain_upto(ap, ctx.offset, ctx.lines), Some((ctx.first, ctx.chain)));
    let mut l = Ledger::default();
    l.add(Version::of(ap, &ctx));
    let w = |name: &str, s: String| { let p = d.join(name); fs::write(&p, s).unwrap(); p.to_str().unwrap().to_string() };
    assert_eq!(answer(&l, &w("copy.jsonl", body(10, "hello"))), Answer::Same(Version::of(ap, &ctx)));
    assert_eq!(answer(&l, &w("half-line.jsonl", body(10, "hello") + "{\"type\":")), Answer::Same(Version::of(ap, &ctx)),
               "a last line still being written is not part of the version");
    assert_eq!(answer(&l, &w("grown.jsonl", body(12, "hello"))), Answer::Update(Version::of(ap, &ctx)));
    let mut edited = body(10, "hello");
    edited = edited.replacen("hello 3", "HELLO 3", 1);
    assert_eq!(answer(&l, &w("edited.jsonl", edited)), Answer::PastChanged);
    assert_eq!(answer(&l, &w("other.jsonl", body(10, "other"))), Answer::Never);
    assert_eq!(answer(&l, &w("empty.jsonl", String::new())), Answer::Never);
    let _ = fs::remove_dir_all(&d);
}

/// What only an older index has read is no version that a file can be a copy of: this one has yet to read it.
#[test]
fn a_version_that_only_an_older_index_knew_is_none_to_copy() {
    let d = tmp("knew");
    let a = d.join("a.jsonl");
    fs::write(&a, body(3, "hello")).unwrap();
    let ap = a.to_str().unwrap();
    let ctx = crate::parse::parse_file(ap, &crate::parse::Ctx::default(), false, &crate::parse::Stats::default(), &mut |_| {}).unwrap();
    append(&d, &[(Version::of(ap, &ctx), KNEW)]).unwrap();
    assert_eq!(answer(&load(&d, None).unwrap(), ap), Answer::Never);
    assert_eq!(load_of(&d, |_| true).by_first.len(), 1);
    append(&d, &[(Version::of(ap, &ctx), "read")]).unwrap();
    assert_eq!(answer(&load(&d, None).unwrap(), ap), Answer::Same(Version::of(ap, &ctx)));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_run_skips_copies_reads_updates_from_the_known_version_and_keeps_the_rows() {
    let d = tmp("run");
    let (root, out) = (d.join("root"), d.join("out"));
    let home = root.join(".claude/projects/-tmp-x");
    fs::create_dir_all(&home).unwrap();
    let name = "0b867d73-405b-4b03-8c46-aee7648f1bd7.jsonl";
    fs::write(home.join(name), body(20, "hello")).unwrap();
    let args = |dry_run| crate::RunArgs {
        out: out.display().to_string(), roots: vec![root.display().to_string()], depth: 8, threads: 2, exclude: vec![], full: false,
        agent: Some("t@x".into()), jt_compat: false, only: vec![], kind: vec![], month: None, day: None, from: None, to: None, dry_run,
    };
    let r1 = crate::run::run_inner(args(false), None, false);
    assert_eq!((r1.new, r1.copies), (1, 0));
    let rows = crate::parse::tests::month_rows(&out.join("2026-07.parquet"));
    // a mirror of that home, and another machine's copy that has two lines more
    let mirror = root.join(".relic-mirrors/mba/.claude/projects/-tmp-x");
    let other = root.join(".relic-mirrors/white/.claude/projects/-tmp-x");
    fs::create_dir_all(&mirror).unwrap();
    fs::create_dir_all(&other).unwrap();
    fs::write(mirror.join(name), body(20, "hello")).unwrap();
    fs::write(other.join(name), body(22, "hello")).unwrap();
    let r2 = crate::run::run_inner(args(false), None, false);
    assert_eq!((r2.new, r2.copies, r2.resumed, r2.past_changed), (2, 1, 1, 0));
    assert_eq!(r2.bytes, (line(20, "hello").len() + line(21, "hello").len()) as u64, "only the two new lines are read");
    let after = crate::parse::tests::month_rows(&out.join("2026-07.parquet"));
    assert_eq!(after.len(), rows.len() + 2, "the copy adds no row, the update adds its two");
    let st = crate::state::load(&out);
    let m = mirror.join(name).display().to_string();
    assert_eq!(st[&m].copy_of.as_deref(), Some(home.join(name).display().to_string().as_str()));
    assert_eq!(st[&m].ctx.lines, 20);
    let led = load(&out, None).unwrap();
    assert!(led.entries >= 3, "a read, a copy and an update are in the ledger");
    let _ = fs::remove_dir_all(&d);
}

/// A copy whose last line is not whole yet has the rows of the file it is a copy of, after each run, until a line comes in.
#[test]
fn a_copy_with_half_a_line_at_its_end_stays_a_copy() {
    let d = tmp("half-line");
    let (root, out) = (d.join("root"), d.join("out"));
    let (home, name) = (root.join(".claude/projects/-tmp-x"), "0b867d73-405b-4b03-8c46-aee7648f1bd7.jsonl");
    let copy = root.join("mirror/.claude/projects/-tmp-x").join(name);
    [home.as_path(), copy.parent().unwrap()].iter().for_each(|p| fs::create_dir_all(p).unwrap());
    fs::write(home.join(name), body(5, "hello")).unwrap();
    let run = || crate::run::run_inner(crate::RunArgs {
        out: out.display().to_string(), roots: vec![root.display().to_string()], depth: 8, threads: 2, exclude: vec![], full: false,
        agent: Some("t@x".into()), jt_compat: false, only: vec![], kind: vec![], month: None, day: None, from: None, to: None, dry_run: false,
    }, None, false);
    run();
    let (six, half) = (line(5, "hello"), 40);
    fs::write(&copy, body(5, "hello") + &six[..half]).unwrap();
    let is = || {
        let rows = crate::parse::tests::table(&out.join("meta/files.parquet"), &["path", "lines", "n_rows"]);
        let of = crate::state::load(&out)[copy.to_str().unwrap()].copy_of.clone();
        (of, rows.into_iter().filter(|r| r.contains("mirror")).map(|r| r.split_once('|').unwrap().1.to_string()).collect::<Vec<_>>())
    };
    for _ in 0..3 {
        run();
        assert_eq!(is(), (Some(home.join(name).display().to_string()), vec!["5|5".to_string()]));
    }
    fs::write(&copy, body(6, "hello")).unwrap();
    run();
    assert_eq!(is().0, None, "now it has a line that the other one has not");
    let _ = fs::remove_dir_all(&d);
}

/// The versions a run loads for its new files answer as the whole ledger does (#96).
#[test]
fn a_partial_load_answers_like_the_whole_ledger() {
    let d = tmp("partial");
    let w = |name: &str, s: String| { let p = d.join(name); fs::write(&p, s).unwrap(); p.to_str().unwrap().to_string() };
    let version = |p: &str| {
        let c = crate::parse::parse_file(p, &crate::parse::Ctx::default(), false, &crate::parse::Stats::default(), &mut |_| {}).unwrap();
        Version::of(p, &c)
    };
    assert!(!exists(&d) && load(&d, None).is_none() && answer_all(&d, &[], 2).is_none());
    // written longest first; two versions of 10 lines that differ in their last; many that nobody asks about
    let fork = body(9, "hello") + &line(9, "fork");
    let known = [w("v12.jsonl", body(12, "hello")), w("v10.jsonl", body(10, "hello")), w("fork.jsonl", fork.clone()), w("v5.jsonl", body(5, "hello"))];
    append(&d, &known.iter().map(|p| (version(p), "read")).collect::<Vec<_>>()).unwrap();
    append(&d, &(0..50).map(|i| (version(&w("x.jsonl", body(2, &format!("x{i}")))), "read")).collect::<Vec<_>>()).unwrap();
    let mut f = fs::OpenOptions::new().append(true).open(path(&d)).unwrap();
    std::io::Write::write_all(&mut f, b"123\t4\ttorn \xe0\xb8\n").unwrap(); // cut inside a Thai letter: the lines after it still count
    append(&d, &[(version(&w("late.jsonl", body(3, "late"))), "read")]).unwrap();

    let ask = [w("a.jsonl", body(12, "hello")), w("b.jsonl", body(11, "hello")), w("c.jsonl", fork.clone()), w("d.jsonl", fork + &line(10, "more")),
               w("e.jsonl", line(0, "hello") + &line(1, "other")), w("f.jsonl", body(4, "new")), w("g.jsonl", String::new()),
               w("h.jsonl", body(3, "late")), d.join("gone.jsonl").display().to_string()];
    let whole = load(&d, None).unwrap();
    let got = answer_all(&d, &ask, 3).unwrap();
    assert_eq!(got, ask.iter().map(|p| answer(&whole, p)).collect::<Vec<_>>());
    assert_eq!(got.iter().map(Answer::name).collect::<Vec<_>>(),
               ["same", "update", "same", "update", "past-changed", "never", "never", "same", "never"]);
    let Answer::Update(v) = &got[1] else { unreachable!() };
    assert_eq!((v.lines, v.path.as_str()), (10, known[1].as_str()), "the longest version that is a prefix");

    let hello = first_line(&known[0]).unwrap();
    let some = load(&d, Some(&HashSet::from([hello]))).unwrap();
    assert_eq!(some.by_first.keys().collect::<Vec<_>>(), [&hello]);
    assert_eq!(some.by_first[&hello], whole.by_first[&hello]);
    assert_eq!(whole.by_first[&hello].iter().map(|v| v.lines).collect::<Vec<_>>(), [5, 10, 10, 12]);
    assert_eq!((some.entries, whole.entries), (56, 56));
    let _ = fs::remove_dir_all(&d);
}

/// A run that dies while it writes the ledger leaves a torn line: the lines before it hold, and the next one does not go on from it.
#[test]
fn a_torn_line_hides_no_other_version() {
    let d = tmp("torn");
    let files: Vec<String> = (0..4).map(|i| { let p = d.join(format!("s{i}.jsonl")); fs::write(&p, body(3 + i, "hello")).unwrap(); p.display().to_string() }).collect();
    let version = |i: usize| {
        let c = crate::parse::parse_file(&files[i], &crate::parse::Ctx::default(), false, &crate::parse::Stats::default(), &mut |_| {}).unwrap();
        (Version::of(&files[i], &c), "read")
    };
    append(&d, &[version(0), version(1)]).unwrap();
    // the second line is torn inside its session
    let whole = fs::read(path(&d)).unwrap();
    let second = whole.iter().enumerate().filter(|x| *x.1 == b'\n').nth(1).unwrap().0 + 1;
    let cut = second + whole[second..].iter().enumerate().filter(|x| *x.1 == b'\t').nth(3).unwrap().0 + 1;
    fs::write(path(&d), &whole[..cut]).unwrap();
    append(&d, &[version(1), version(2), version(3)]).unwrap();
    assert_eq!(load(&d, None).unwrap().by_first.values().flatten().count(), 4);
    assert!(files.iter().all(|p| answer(&load(&d, None).unwrap(), p).name() == "same"));
    // a line that an older version wrote behind a torn one is of no session
    fs::write(path(&d), [&whole[..cut], &whole[second..]].concat()).unwrap();
    assert_eq!(load(&d, None).unwrap().by_first.values().flatten().count(), 1);
    fs::remove_file(path(&d)).unwrap();
    fs::create_dir(path(&d)).unwrap();
    assert!(append(&d, &[version(0)]).unwrap_err().contains("_ledger.tsv"));
    let _ = fs::remove_dir_all(&d);
}
