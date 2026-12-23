//! A run that is stopped ends. In a process of its own: the stop is one flag for all runs.

use relic_scan::parse::{run_counted, Ctx, Job};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

/// After a stop each thread takes at most one file more. The progress line went on until all files were taken, so a run with
/// more files than threads never ended, and kept the lock of its index.
#[test]
fn a_stop_during_the_parse_ends_the_run_with_files_left() {
    let d = std::env::temp_dir().join(format!("relic-scan-test-{}-stop", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let home = d.join(".claude/projects/-w");
    std::fs::create_dir_all(&home).unwrap();
    let jobs: Vec<Job> = (0..40).map(|n| {
        let p = home.join(format!("{n:08}-0000-4000-8000-000000000000.jsonl"));
        let line = format!(r#"{{"type":"user","timestamp":"2026-12-01T02:00:00.000Z","message":{{"role":"user","content":"m{n}"}}}}"#) + "\n";
        std::fs::write(&p, &line).unwrap();
        Job { path: p.display().to_string(), size: line.len() as u64, verdict: String::new(), ctx: Ctx::default() }
    }).collect();
    let out = d.join("out");
    std::fs::create_dir(&out).unwrap(); // a run has made and locked it by then
    relic_scan::CANCEL.store(true, Relaxed);
    let (said, end) = std::sync::mpsc::channel();
    let to = out.clone();
    std::thread::spawn(move || said.send(run_counted(jobs, &to, "t@x", 2, false, false, None).ctx.len()));
    let read = end.recv_timeout(Duration::from_secs(30)).expect("the run goes on 30 s after its stop");
    assert_eq!(read, 0, "nothing was read, as far as the state is told");
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0, "and nothing written");
    let _ = std::fs::remove_dir_all(&d);
}
