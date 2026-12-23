//! The merge gives the same month files, byte for byte, however many months are merged side by side (#150).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

/// The first `n` lines of three sessions over six months, and of a mirror of the first one: the same lines in another file.
fn write(root: &Path, n: usize) {
    for (file, sid) in [("-a/s1", "s1"), ("-b/s2", "s2"), ("-b/s3", "s3"), ("-mirror/s1", "s1")] {
        let lines: String = (0..n).map(|i| {
            let ts = format!("2026-0{}-{:02}T0{}:00:00.000Z", 1 + i % 6, 3 + i % 20, i % 9);
            let at = format!(r#""sessionId":"{sid}","timestamp":"{ts}","cwd":"/w""#);
            let line = match i % 3 {
                0 => format!(r#"{{"type":"user",{at},"message":{{"role":"user","content":"ask {i}"}}}}"#),
                1 => format!(r#"{{"type":"assistant",{at},"message":{{"id":"r{i}","model":"m{}","role":"assistant","usage":{{"output_tokens":{i}}},"content":[{{"type":"text","text":"say {i}"}},{{"type":"tool_use","id":"t{i}","name":"Bash","input":{{"command":"{}"}}}}]}}}}"#,
                             i % 2, "x".repeat(i * 7)),
                _ => format!(r#"{{"type":"user",{at},"message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t{}","content":"{}"}}]}}}}"#, i - 1, "ผล ".repeat(i)),
            };
            line + "\n"
        }).collect();
        let p = root.join(".claude/projects").join(format!("{file}.jsonl"));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, lines).unwrap();
    }
}

#[test]
fn the_month_files_are_the_same_with_any_threads_and_any_room() {
    let d = std::env::temp_dir().join(format!("relic-scan-test-{}-merge", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    let root = d.join("home");
    // a first run, and one that merges the other half of every file into the months that are there
    let halves = [90, 180].map(|n| {
        write(&root, n);
        ["1 1", "8 1", "8 64G", "3 200000"].map(|how| {
            let (threads, mem) = how.split_once(' ').unwrap();
            let out = d.join(how.replace(' ', "-"));
            let r = Command::new(env!("CARGO_BIN_EXE_relic-scan")).env("RELIC_SCAN_MEM", mem)
                .args(["run", "--agent", "t@x", "--threads", threads, "--root", root.to_str().unwrap(), "--out", out.to_str().unwrap()]).output().unwrap();
            assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
            let months: BTreeMap<String, Vec<u8>> = fs::read_dir(&out).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "parquet"))
                .map(|e| (e.file_name().to_string_lossy().into_owned(), fs::read(e.path()).unwrap())).collect();
            (how, months)
        })
    });
    for runs in &halves {
        assert_eq!(runs[0].1.len(), 6, "six months");
        for (how, months) in &runs[1..] {
            for (name, bytes) in months {
                assert!(bytes == &runs[0].1[name], "threads and memory {how}: {name} is not what one thread writes");
            }
            assert_eq!(months.len(), 6);
        }
    }
    assert!(halves[0][0].1 != halves[1][0].1, "the second run added rows");
    let _ = fs::remove_dir_all(&d);
}
