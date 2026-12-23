//! `relic-scan seals` as a user runs it: it sees a sealed month that changed or is gone, and writes nothing (#149); and what a run
//! does with a month that lost its file, whose file is damaged, or that a run before it could not seal.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn relic_scan(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_relic-scan")).args(args).output().unwrap()
}

/// An index of one session that says these words in July 2026, a month that is closed.
fn index(d: &Path, name: &str, words: &[&str]) -> PathBuf {
    let (root, out) = (d.join(name), d.join(format!("{name}-out")));
    say(&root, 7, words);
    run(&root, &out);
    out
}

/// The session says these words in that month of 2026, after what it said before.
fn say(root: &Path, month: u32, words: &[&str]) {
    let dir = root.join(".claude/projects/-w");
    fs::create_dir_all(&dir).unwrap();
    let lines: String = words.iter().enumerate().map(|(i, w)| {
        format!(r#"{{"type":"user","sessionId":"s1","timestamp":"2026-{month:02}-0{}T02:00:00.000Z","message":{{"role":"user","content":"{w}"}}}}"#, i + 1) + "\n"
    }).collect();
    let f = dir.join("0b867d73-405b-4b03-8c46-aee7648f1bd7.jsonl");
    std::io::Write::write_all(&mut fs::OpenOptions::new().create(true).append(true).open(f).unwrap(), lines.as_bytes()).unwrap();
}

fn try_run(root: &Path, out: &Path) -> (bool, String) {
    let r = relic_scan(&["run", "--agent", "t@x", "--root", root.to_str().unwrap(), "--out", out.to_str().unwrap()]);
    (r.status.success(), String::from_utf8_lossy(&r.stderr).into_owned())
}

/// What the run says on stderr.
fn run(root: &Path, out: &Path) -> String {
    let (ok, said) = try_run(root, out);
    assert!(ok, "{said}");
    said
}

/// Its exit code and its lines on stdout.
fn seals(out: &Path, more: &[&str]) -> (Option<i32>, Vec<String>) {
    let r = relic_scan(&[&["seals", "--out", out.to_str().unwrap()], more].concat());
    (r.status.code(), String::from_utf8_lossy(&r.stdout).lines().map(str::to_string).collect())
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("relic-scan-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    d
}

fn put(from: &Path, to: &Path) {
    let _ = fs::remove_file(to);
    fs::write(to, fs::read(from).unwrap()).unwrap();
}

#[test]
fn verify_sees_a_changed_and_a_missing_month_and_writes_nothing() {
    let d = dir("seals");
    let (a, b) = (index(&d, "a", &["one", "two", "three"]), index(&d, "b", &["one"]));
    let (month, list) = (a.join("2026-07.parquet"), a.join("meta/months.json"));
    let verify = || {
        let before = fs::read(&list).unwrap();
        let r = relic_scan(&["seals", "--verify", "--out", a.to_str().unwrap()]);
        assert_eq!(fs::read(&list).unwrap(), before, "the seals are only read");
        let line = String::from_utf8_lossy(&r.stdout).lines().find(|l| l.starts_with("2026-07")).unwrap_or("").to_string();
        (r.status.code(), line)
    };
    let (code, line) = verify();
    assert!(code == Some(0) && line.ends_with("sealed, matches"), "{code:?} {line}");

    put(&b.join("2026-07.parquet"), &month);
    for _ in 0..2 {
        let (code, line) = verify();
        assert!(code == Some(1) && line.ends_with("CHANGED since the seal: 1 row now"), "each time it is asked: {code:?} {line}");
        let (code, lines) = seals(&a, &[]);
        assert!(code == Some(0) && lines[1].contains(" 3 ") && lines[1].ends_with(" sealed"), "the list shows the seal, and does not renew it: {lines:?}");
    }

    fs::remove_file(&month).unwrap();
    let (code, line) = verify();
    assert!(code == Some(1) && line.ends_with("GONE: the file is not there"), "{code:?} {line}");
    // the run that finds it has a new row for that month, which makes a new file of it
    say(&d.join("a"), 7, &["late"]);
    let lost = "the file of the month 2026-07 is gone, 3 rows with it";
    assert!(run(&d.join("a"), &a).contains(lost));
    assert!(fs::read_to_string(a.join("_scans.jsonl")).unwrap().lines().last().unwrap().contains(r#""months_changed":[{"month":"2026-07","had":3,"now":0,"gone":true,"same_keys":false}]"#));
    let log = |more: &[&str]| String::from_utf8_lossy(&relic_scan(&[&["log", "--out", a.to_str().unwrap()], more].concat()).stdout).into_owned();
    assert!(log(&[]).contains(lost) && log(&["--diff", "1"]).contains(lost), "{}", log(&[]));
    assert!(!run(&d.join("a"), &a).contains(lost), "it is said once");

    let none = d.join("none");
    for more in [&["--verify"][..], &[]] {
        assert_eq!(seals(&none, more).0, Some(1), "a folder without seals is no success");
        assert!(!none.exists(), "and none is made");
    }
    let _ = fs::remove_dir_all(&d);
}

/// A run that meets a month file it cannot read says which one and writes nothing; other months stay as they are.
#[test]
fn a_run_stops_before_a_damaged_month() {
    let d = dir("damaged");
    let (root, out) = (d.join("a"), index(&d, "a", &["one"]));
    say(&root, 8, &["two"]);
    run(&root, &out);
    let (july, august) = (out.join("2026-07.parquet"), out.join("2026-08.parquet"));
    let (whole, state) = (fs::read(&august).unwrap(), fs::read(out.join("_state.tsv")).unwrap());
    let cut = || {
        let _ = fs::remove_file(&august);
        fs::write(&august, &whole[..whole.len() / 2]).unwrap();
    };
    cut();
    say(&root, 7, &["late"]);
    let before = fs::read(&july).unwrap();
    for _ in 0..2 {
        let (ok, said) = try_run(&root, &out);
        assert!(!ok && said.contains("2026-08.parquet cannot be read as a month") && said.contains("Nothing was written"), "{said}");
        assert!(fs::read(&july).unwrap() == before && fs::read(out.join("_state.tsv")).unwrap() == state);
        let (code, lines) = seals(&out, &["--verify"]);
        assert!(code == Some(1) && lines[1].ends_with("sealed, matches") && lines[2].contains("DAMAGED, cannot be read"), "{lines:?}");
    }
    let _ = fs::remove_file(&august);
    fs::write(&august, &whole).unwrap();
    run(&root, &out);
    assert_eq!(seals(&out, &["--verify"]).0, Some(0));
    let _ = fs::remove_dir_all(&d);
}

/// A run that is at work has written a month and not yet its seal: `--verify` waits for its end and looks again.
#[test]
fn verify_waits_for_a_run_that_is_at_work() {
    let d = dir("at-work");
    let (a, b) = (index(&d, "a", &["one", "two"]), index(&d, "b", &["one"]));
    let (month, kept) = (a.join("2026-07.parquet"), d.join("kept"));
    fs::copy(&month, &kept).unwrap();
    let lock = fs::File::options().write(true).open(a.join(".lock")).unwrap();
    lock.lock().unwrap();
    put(&b.join("2026-07.parquet"), &month);
    let mut child = Command::new(env!("CARGO_BIN_EXE_relic-scan")).args(["seals", "--verify", "--out", a.to_str().unwrap()])
        .stderr(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut said = std::io::BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    std::io::BufRead::read_line(&mut said, &mut line).unwrap();
    assert!(line.contains("waiting for its end"), "{line}");
    put(&kept, &month);
    lock.unlock().unwrap();
    let r = child.wait_with_output().unwrap();
    assert!(r.status.success() && String::from_utf8_lossy(&r.stdout).contains("sealed, matches"), "{}", String::from_utf8_lossy(&r.stdout));
    let _ = fs::remove_dir_all(&d);
}

/// A run that fails after its months are in place (here: OUT/meta takes no file) leaves them right and not sealed. `--verify` says so
/// and sends nobody to a copy, and the next run finds no loss.
#[test]
fn a_run_that_failed_after_its_merge_is_no_damage() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir("unended");
    let (root, out) = (d.join("a"), index(&d, "a", &["one", "two"]));
    let mode = |m| fs::set_permissions(out.join("meta"), fs::Permissions::from_mode(m)).unwrap();
    say(&root, 7, &["late"]);
    mode(0o555);
    let (ok, said) = try_run(&root, &out);
    mode(0o755);
    assert!(!ok, "{said}");
    let r = relic_scan(&["seals", "--verify", "--out", out.to_str().unwrap()]);
    let (list, why) = (String::from_utf8_lossy(&r.stdout), String::from_utf8_lossy(&r.stderr));
    assert!(r.status.success() && list.contains("not sealed yet: a run wrote it and did not come to its end, 3 rows now"), "{list}{why}");
    assert!(why.contains("`relic-scan run` seals it") && !why.contains("copy"), "{why}");
    let said = run(&root, &out);
    assert!(said.contains("the last run did not come to its end") && !said.contains("the file of the month"), "{said}");
    assert!(!out.join("_unsealed.tsv").exists() && seals(&out, &["--verify"]).1[1].ends_with("sealed, matches"));
    assert!(!run(&root, &out).contains("did not come to its end"));
    let _ = fs::remove_dir_all(&d);
}

/// A carry that does not come to its end (here: OUT/meta takes no file): each run says to give it again, until that was done, and then
/// nobody does. When the new index has taken the older one's place in the meantime, nobody is told to carry it into itself.
#[test]
fn a_carry_without_an_end_is_said_until_it_is_given_again() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir("uncarried");
    let (root, old) = (d.join("a"), index(&d, "a", &["one"]));
    let old = fs::canonicalize(old).unwrap();
    let new = d.join("new");
    fs::remove_dir_all(&root).unwrap();
    say(&root, 6, &["june"]);
    run(&root, &new);
    let carry = |old: &std::path::Path, new: &std::path::Path| {
        let r = relic_scan(&["carry", old.to_str().unwrap(), "--out", new.to_str().unwrap()]);
        (r.status.success(), String::from_utf8_lossy(&r.stderr).into_owned())
    };
    let mode = |m| fs::set_permissions(new.join("meta"), fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);
    let (ok, said) = carry(&old, &new);
    mode(0o755);
    assert!(!ok && said.contains("Give this carry again"), "{said}");
    let begins = format!("`relic-scan carry {}` into this index did not come to its end", old.display());
    let again = format!("{begins}: give it again");
    assert!(run(&root, &new).contains(&again) && run(&root, &new).contains(&again));
    // the two `mv` of the upgrade
    let (away, out) = (d.join("away"), old.clone());
    fs::rename(&old, &away).unwrap();
    assert!(run(&root, &new).contains("If you moved it, give the carry again with its new path"));
    fs::rename(&new, &out).unwrap();
    for _ in 0..2 {
        let said = run(&root, &out);
        assert!(said.contains(&begins) && said.contains("is not there any more") && !said.contains(&again), "{said}");
    }
    let (ok, said) = carry(&away, &out);
    assert!(ok && !said.contains("did not come to its end"), "{said}");
    assert!(!out.join("_unsealed.tsv").exists() && !run(&root, &out).contains("did not come to its end"));
    assert_eq!(seals(&out, &["--verify"]).1.len(), 3, "June, July and the head line");
    let _ = fs::remove_dir_all(&d);
}

/// The month's file is lost, and a run went on without it. `carry` into that index would take its rows for some that today's rules do
/// not give, until they are there again; and a copy that is put back is not the file that the run left.
#[test]
fn a_loss_is_not_forgotten_by_the_next_run() {
    let d = dir("loss");
    let (root, out) = (d.join("a"), index(&d, "a", &["one", "two", "three"]));
    let (month, copy, old) = (out.join("2026-07.parquet"), d.join("copy"), d.join("old"));
    fs::copy(&month, &copy).unwrap();
    assert!(Command::new("cp").arg("-R").args([&out, &old]).status().unwrap().success());
    fs::remove_file(&month).unwrap();
    say(&root, 7, &["late"]);
    assert!(run(&root, &out).contains("the file of the month 2026-07 is gone, 3 rows with it"));
    let carry = || {
        let r = relic_scan(&["carry", old.to_str().unwrap(), "--out", out.to_str().unwrap()]);
        (r.status.code(), String::from_utf8_lossy(&r.stderr).into_owned())
    };
    let refused = |n: &str| {
        let (code, said) = carry();
        assert!(code == Some(1) && said.contains(&format!("the month 2026-07 lacks {n} that it had")) && said.contains("Make a new index"), "{said}");
        let r = relic_scan(&["seals", "--verify", "--out", out.to_str().unwrap()]);
        let why = String::from_utf8_lossy(&r.stderr).into_owned();
        assert!(r.status.code() == Some(1) && why.contains(&format!("lacks {n} that it had")) && why.contains("`relic-scan carry` this one into it"), "{why}");
    };
    refused("3 rows");
    assert!(run(&root, &out).contains("the month 2026-07 lacks 3 rows that it had"), "each run says it");
    put(&copy, &month);
    refused("1 row"); // it counts from when it is there
    let said = run(&root, &out);
    assert!(said.contains("is not the one that the last run left: it had 1 row then, and has 3 rows now") && said.contains("came after the copy"), "{said}");
    assert!(said.contains("the month 2026-07 lacks 1 row that it had"), "{said}");
    refused("1 row");
    // the way that the message says: a new index, and this one carried into it
    let new = d.join("new");
    run(&root, &new);
    let r = relic_scan(&["carry", out.to_str().unwrap(), "--out", new.to_str().unwrap()]);
    let said = String::from_utf8_lossy(&r.stderr);
    assert!(r.status.success() && said.contains("lacks 1 row that it had") && said.contains("cannot be carried over"), "{said}");
    assert!(seals(&new, &["--verify"]).0 == Some(0) && seals(&new, &[]).1[1].contains(" 4 "), "{:?}", seals(&new, &[]));
    let _ = fs::remove_dir_all(&d);
}

/// The file is lost, and the transcripts of its rows are deleted: a copy of it, alone in a folder, is carried into the new index too.
#[test]
fn a_copy_of_a_lost_month_is_carried_from_a_folder_of_its_own() {
    let d = dir("copy-alone");
    let (root, out, new, copy) = (d.join("a"), index(&d, "a", &["one", "two", "three"]), d.join("new"), d.join("copy"));
    fs::create_dir_all(&copy).unwrap();
    fs::rename(out.join("2026-07.parquet"), copy.join("2026-07.parquet")).unwrap();
    fs::remove_dir_all(&root).unwrap();
    say(&root, 7, &["late"]);
    assert!(run(&root, &out).contains("is gone, 3 rows with it"));
    run(&root, &new);
    let rows = |old: &Path| {
        let r = relic_scan(&["carry", old.to_str().unwrap(), "--out", new.to_str().unwrap()]);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        seals(&new, &[]).1[1].split_whitespace().nth(1).unwrap().to_string()
    };
    assert_eq!((rows(&out), rows(&copy), rows(&copy)), ("1".into(), "4".into(), "4".into()));
    assert_eq!(fs::read_dir(&copy).unwrap().flatten().filter(|e| e.path().extension().is_some()).count(), 1, "it is only read");
    let _ = fs::remove_dir_all(&d);
}

/// `rm OUT/*` leaves the folder `meta`. The next run reads everything again, and nobody misses the rows that are there.
#[test]
fn an_index_that_begins_anew_misses_nothing() {
    let d = dir("anew");
    let (root, out) = (d.join("a"), index(&d, "a", &["one", "two"]));
    fs::remove_file(out.join("2026-07.parquet")).unwrap();
    assert!(run(&root, &out).contains("is gone, 2 rows with it") && run(&root, &out).contains("lacks 2 rows"));
    for e in fs::read_dir(&out).unwrap().flatten().filter(|e| e.path().is_file()) {
        fs::remove_file(e.path()).unwrap();
    }
    assert_eq!(seals(&out, &["--verify"]).0, Some(1), "as long as it is not made anew");
    let said = run(&root, &out);
    assert!(!said.contains("the file of the month") && !said.contains("lacks"), "{said}");
    assert!(seals(&out, &["--verify"]).0 == Some(0) && !run(&root, &out).contains("lacks"));
    // the state and one month are gone, and the other one is there
    say(&root, 6, &["june"]);
    run(&root, &out);
    for name in ["_state.tsv", "_ledger.tsv", "2026-06.parquet"] {
        fs::remove_file(out.join(name)).unwrap();
    }
    let said = run(&root, &out);
    assert!(said.contains("the file of the month 2026-06 is gone, 1 row with it. Nothing here says which transcripts were read"), "{said}");
    assert!(seals(&out, &["--verify"]).0 == Some(0) && !run(&root, &out).contains("lacks"));
    // a month is taken as it is
    fs::remove_file(out.join("2026-06.parquet")).unwrap();
    assert!(run(&root, &out).contains("1 row with it. A run reads a transcript again only when it changed"));
    assert_eq!((seals(&out, &["--verify"]).0, seals(&out, &["--accept", "2026-05"]).0), (Some(1), Some(1)));
    assert_eq!((seals(&out, &["--accept", "2026-06"]).0, seals(&out, &["--verify"]).0), (Some(0), Some(0)));
    assert!(!run(&root, &out).contains("lacks"));
    let _ = fs::remove_dir_all(&d);
}

/// A dry run, and a carry of this index into another, make no new list. That it cannot be read is said by them as well.
#[test]
fn a_list_that_cannot_be_read_is_said_by_whoever_needs_it() {
    let d = dir("unread");
    let (root, out, new) = (d.join("a"), index(&d, "a", &["one"]), index(&d, "new", &["two"]));
    let list = out.join("meta/months.json");
    let good = fs::read(&list).unwrap();
    let said = |args: &[&str]| {
        let r = relic_scan(args);
        assert!(r.status.success());
        String::from_utf8_lossy(&r.stderr).contains("months.json cannot be read")
    };
    let (root, out, new) = (root.to_str().unwrap(), out.to_str().unwrap(), new.to_str().unwrap());
    for cut in [false, true] {
        fs::write(&list, if cut { &good[..good.len() / 2] } else { &good }).unwrap();
        assert_eq!(said(&["run", "--dry-run", "--agent", "t@x", "--root", root, "--out", out]), cut);
        assert_eq!(said(&["carry", out, "--out", new]), cut);
        assert_eq!(said(&["run", "--agent", "t@x", "--root", root, "--out", out]), cut);
    }
    let _ = fs::remove_dir_all(&d);
}

/// The list goes away, or a run is killed before it has one: the months are there, and `--verify` says so (#149).
#[test]
fn verify_needs_no_list() {
    let d = dir("no-list");
    let out = index(&d, "a", &["one", "two"]);
    fs::remove_file(out.join("meta/months.json")).unwrap();
    let (code, lines) = seals(&out, &["--verify"]);
    assert!(code == Some(0) && lines[1].starts_with("2026-07") && lines[1].contains("no run knows it, 2 rows now"), "{lines:?}");
    assert_eq!(seals(&out, &[]).0, Some(1), "there are no seals to show");
    let _ = fs::remove_dir_all(&d);
}

/// `relic-scan run 2>&1 | head -1`: nobody reads what it says after that, and the run goes to its end (it ended in its middle).
#[test]
fn a_run_whose_reader_goes_away_comes_to_its_end() {
    let d = dir("pipe");
    let (root, out) = (d.join("a"), index(&d, "a", &["one"]));
    say(&root, 7, &["late"]);
    let mut run = Command::new(env!("CARGO_BIN_EXE_relic-scan")).args(["run", "--root", root.to_str().unwrap(), "--out", out.to_str().unwrap()])
        .stderr(std::process::Stdio::piped()).spawn().unwrap();
    drop(run.stderr.take());
    assert!(run.wait().unwrap().success());
    let (code, lines) = seals(&out, &["--verify"]);
    assert!(code == Some(0) && lines[1].contains(" 2 ") && lines[1].ends_with("sealed, matches"), "{lines:?}");
    let _ = fs::remove_dir_all(&d);
}

/// `parse --out` writes the raw parts and months of a run: beside one it took that run's rows away. An index with no rows has a list
/// of seals, and that is empty.
#[test]
fn parse_waits_for_no_run_and_an_empty_index_has_its_list() {
    let d = dir("parse");
    let out = index(&d, "a", &["one"]);
    let list = d.join("index.tsv");
    assert!(relic_scan(&["scan", "--root", d.join("a").to_str().unwrap(), "--index", list.to_str().unwrap()]).status.success());
    let parse = || relic_scan(&["parse", "--index", list.to_str().unwrap(), "--out", out.to_str().unwrap()]);
    let lock = fs::File::options().write(true).open(out.join(".lock")).unwrap();
    lock.lock().unwrap();
    let r = parse();
    assert!(r.status.code() == Some(1) && String::from_utf8_lossy(&r.stderr).contains("another relic-scan is writing"));
    lock.unlock().unwrap();
    assert!(parse().status.success());
    let (root, empty) = (d.join("empty"), d.join("empty-out"));
    fs::create_dir_all(&root).unwrap();
    run(&root, &empty);
    assert_eq!([seals(&empty, &[]).0, seals(&empty, &["--verify"]).0], [Some(0); 2]);
    let _ = fs::remove_dir_all(&d);
}
