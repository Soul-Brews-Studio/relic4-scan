//! `relic-scan seals` as a user runs it: it sees a sealed month that changed or is gone, and writes nothing (#149); and what a run
//! does with a month that lost its file, or whose file is damaged.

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
    assert!(fs::read_to_string(a.join("_scans.jsonl")).unwrap().lines().last().unwrap().contains(r#""months_lost":[{"month":"2026-07","had":3,"now":0}]"#));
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
