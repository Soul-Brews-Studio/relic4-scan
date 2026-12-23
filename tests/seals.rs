//! `relic-scan seals --verify` as a user runs it: it sees a sealed month that changed or is gone, and writes nothing (#149).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn relic_scan(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_relic-scan")).args(args).output().unwrap()
}

/// An index of one session that says these words in July 2026, a month that is closed.
fn index(d: &Path, name: &str, words: &[&str]) -> PathBuf {
    let (root, out) = (d.join(name), d.join(format!("{name}-out")));
    let dir = root.join(".claude/projects/-w");
    fs::create_dir_all(&dir).unwrap();
    let lines: String = words.iter().enumerate().map(|(i, w)| {
        format!(r#"{{"type":"user","sessionId":"s1","timestamp":"2026-07-0{}T02:00:00.000Z","message":{{"role":"user","content":"{w}"}}}}"#, i + 1) + "\n"
    }).collect();
    fs::write(dir.join("0b867d73-405b-4b03-8c46-aee7648f1bd7.jsonl"), lines).unwrap();
    run(&root, &out);
    out
}

/// What the run says on stderr.
fn run(root: &Path, out: &Path) -> String {
    let r = relic_scan(&["run", "--agent", "t@x", "--root", root.to_str().unwrap(), "--out", out.to_str().unwrap()]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    String::from_utf8_lossy(&r.stderr).into_owned()
}

#[test]
fn verify_sees_a_changed_and_a_missing_month_and_writes_nothing() {
    let d = std::env::temp_dir().join(format!("relic-scan-test-{}-seals", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    let (a, b) = (index(&d, "a", &["one", "two", "three"]), index(&d, "b", &["one"]));
    let (month, seals) = (a.join("2026-07.parquet"), a.join("meta/months.json"));
    let verify = || {
        let before = fs::read(&seals).unwrap();
        let r = relic_scan(&["seals", "--verify", "--out", a.to_str().unwrap()]);
        assert_eq!(fs::read(&seals).unwrap(), before, "the seals are only read");
        let line = String::from_utf8_lossy(&r.stdout).lines().find(|l| l.starts_with("2026-07")).unwrap_or("").to_string();
        (r.status.code(), line)
    };
    let (code, line) = verify();
    assert!(code == Some(0) && line.ends_with("sealed, matches"), "{code:?} {line}");

    fs::remove_file(&month).unwrap();
    fs::copy(b.join("2026-07.parquet"), &month).unwrap();
    for _ in 0..2 {
        let (code, line) = verify();
        assert!(code == Some(1) && line.ends_with("CHANGED since the seal: 1 rows now"), "each time it is asked: {code:?} {line}");
    }

    fs::remove_file(&month).unwrap();
    let (code, line) = verify();
    assert!(code == Some(1) && line.ends_with("GONE: the file is not there"), "{code:?} {line}");
    assert!(run(&d.join("a"), &a).contains("the file of the sealed month 2026-07 is gone, 3 rows with it"));
    assert!(fs::read_to_string(a.join("_scans.jsonl")).unwrap().lines().last().unwrap().contains(r#""months_gone":["2026-07"]"#));

    let r = relic_scan(&["seals", "--verify", "--out", d.join("a").to_str().unwrap()]);
    assert_eq!(r.status.code(), Some(1), "a folder without seals is no success");
    let _ = fs::remove_dir_all(&d);
}
