//! What becomes of a session when its file is replaced, archived, renamed, deleted, or not looked at.

use crate::carry::tests::{Home, title, uuid};
use crate::parse::tests::table;
use std::fs;
use std::io::Write;
use std::path::Path;

const P: &str = ".claude/projects/-w";

/// A Claude line of session `n` that says where it ran.
fn said(n: u32, min: u32, cwd: &str) -> String {
    format!(r#"{{"type":"user","sessionId":"{}","timestamp":"2026-12-01T02:{min:02}:00.000Z","cwd":"{cwd}","gitBranch":"b{n}","version":"2.1.9","message":{{"role":"user","content":"m{min}"}}}}"#, uuid(n)) + "\n"
}
fn claude(n: u32) -> String {
    format!("{P}/{}.jsonl", uuid(n))
}
fn codex(min: u32, typ: &str, payload: &str) -> String {
    format!(r#"{{"timestamp":"2026-12-01T02:{min:02}:00.000Z","type":"{typ}","payload":{payload}}}"#) + "\n"
}
fn answer(min: u32) -> String {
    codex(min, "response_item", &format!(r#"{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"a{min}"}}]}}"#))
}
fn tokens(min: u32, total: u32, last: u32) -> String {
    let u = |n| format!(r#"{{"input_tokens":{n},"cached_input_tokens":0,"output_tokens":{n},"reasoning_output_tokens":0,"total_tokens":{n}}}"#);
    codex(min, "event_msg", &format!(r#"{{"type":"token_count","info":{{"total_token_usage":{},"last_token_usage":{}}}}}"#, u(total), u(last)))
}
fn rollout(n: u32) -> String {
    format!(".codex/sessions/2026/12/01/rollout-2026-12-01T09-00-00-{}.jsonl", uuid(n))
}

/// session (its last digits), files on disk, rows, title, cwd, branch, version
fn sessions(out: &Path) -> Vec<String> {
    let mut v = table(&out.join("meta/sessions.parquet"), &["sid", "copies", "n_rows", "title", "cwd", "branch", "version"]);
    v.iter_mut().for_each(|s| *s = s.replace("-0000-4000-8000-000000000000", "").trim_start_matches('0').to_string());
    v.sort();
    v
}
fn rows(out: &Path) -> Vec<String> {
    let mut v = table(&out.join("2026-12.parquet"), &["ts", "text", "sid", "model", "out_tokens"]);
    v.sort();
    v
}
fn lines_of(p: std::path::PathBuf) -> usize {
    fs::read_to_string(p).unwrap().lines().count()
}

/// A backup is put back, a disk is copied, rsync puts a new file in place of the old one: the content is known, so it is not
/// read again. What it said of the session was forgotten the first time, and in _gone.tsv the second time.
#[test]
fn a_file_that_is_replaced_or_goes_twice_keeps_what_it_said() {
    let h = Home::new("twice");
    let body = [title(1, "One"), said(1, 1, "/w/a")];
    h.write(&claude(1), &body);
    let want = |copies: u32, rows: u32| vec![format!("1|{copies}|{rows}|One|/w/a|b1|2.1.9")];
    for _ in 0..3 {
        let out = h.index("out", "t@x", &[], &[]);
        assert_eq!(sessions(&out), want(1, 1));
        assert!(!out.join("_gone.tsv").exists(), "nothing of it is gone");
        h.write(&claude(1), &body);
    }
    // longer under a new inode: read on from where it was, and the session began where it began
    h.write(&claude(1), &[&body[..], &[said(1, 2, "/w/a/sub")]].concat());
    let out = h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), want(1, 2));
    // deleted, there again with less, deleted again
    fs::remove_file(h.path(&claude(1))).unwrap();
    assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), want(0, 2));
    h.write(&claude(1), &[said(1, 3, "/w/b")]);
    assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), want(1, 3));
    fs::remove_file(h.path(&claude(1))).unwrap();
    assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), want(0, 3));
    assert_eq!(lines_of(out.join("_gone.tsv")), 2, "one line for the file");
}

/// A session that is cut back: its file says what it is called now, though the messages that are gone from it were later. Those
/// are in the months still, so they count for when it was used last.
#[test]
fn a_file_that_was_cut_back_says_what_the_session_is_called() {
    let h = Home::new("back");
    h.write(&claude(1), &[said(1, 1, "/w"), said(1, 9, "/w"), title(1, "Old")]);
    let out = h.index("out", "t@x", &[], &[]);
    let last = || table(&out.join("meta/sessions.parquet"), &["last_ts", "last_ms"]);
    let before = last();
    h.write(&claude(1), &[said(1, 1, "/w"), title(1, "New")]);
    for copies in [1, 0] {
        h.index("out", "t@x", &[], &[]);
        assert_eq!((sessions(&out), last()), (vec![format!("1|{copies}|2|New|/w|b1|2.1.9")], before.clone()));
        let _ = fs::remove_file(h.path(&claude(1)));
    }
}

/// Cut back and gone on with between two runs, in its place: it begins as it did and is longer than it was.
#[test]
fn a_file_that_was_cut_back_and_went_on_is_read_again() {
    let h = Home::new("back-and-on");
    let far = format!("/w/{}", "x".repeat(super::PREFIX as usize));
    let line = |min: u32| said(1, min, &far);
    let (out, file) = (h.0.join("out"), h.path(&claude(1)));
    let texts = |lines: &[String]| {
        fs::write(&file, lines.concat()).unwrap();
        h.index("out", "t@x", &[], &[]);
        table(&out.join("2026-12.parquet"), &["text"]).join(" ")
    };
    h.write(&claude(1), &[line(1)]);
    assert_eq!(texts(&[line(1), line(2), line(3)]), "m1 m2 m3");
    assert!(!out.join("_gone.tsv").exists(), "it only grew");
    // a line ends where one ended before
    assert_eq!(texts(&[line(1), line(4), line(5), line(6)]), "m1 m2 m3 m4 m5 m6");
    // the state of an older release has no hash of the end: a line ended there, at least
    let old = |out: &Path| {
        let mut st = super::load(out);
        st.values_mut().for_each(|s| s.tail_hash = None);
        super::save(out, &st);
    };
    old(&out);
    assert_eq!(texts(&[line(1), line(7).replace("m7", "m7 is longer"), line(8), line(9), line(10)]), "m1 m2 m3 m4 m5 m6 m7 is longer m8 m9 m10");
    let gone = fs::read(out.join("_gone.tsv")).unwrap();
    old(&out);
    let grown = [line(1), line(7).replace("m7", "m7 is longer"), line(8), line(9), line(10), line(11)];
    assert!(texts(&grown).ends_with(" m10 m11"));
    assert!(fs::read(out.join("_gone.tsv")).unwrap() == gone, "it only grew");
}

/// Codex packs a rollout away as .jsonl.zst when it is done with it, and that can be after a few more messages.
#[test]
fn an_archive_is_read_whole_when_it_holds_more_than_was_read() {
    let h = Home::new("archive");
    let body = [codex(0, "session_meta", &format!(r#"{{"id":"{}","cwd":"/w"}}"#, uuid(1))), codex(0, "turn_context", r#"{"model":"gpt-a"}"#),
                answer(1), answer(2), answer(3)];
    let pack = |n: u32, lines: &[String]| {
        fs::write(h.path(&(rollout(n) + ".zst")), zstd::encode_all(lines.concat().as_bytes(), 3).unwrap()).unwrap();
    };
    h.write(&rollout(1), &body[..3]);
    h.write(&rollout(2), &body);
    let out = h.index("out", "t@x", &[], &[]);
    // 1 grew before it was packed, 2 did not
    fs::remove_file(h.path(&rollout(1))).unwrap();
    fs::remove_file(h.path(&rollout(2))).unwrap();
    pack(1, &body);
    pack(2, &body);
    h.index("out", "t@x", &[], &[]);
    let texts = |out: &Path| table(&out.join("2026-12.parquet"), &["text"]);
    assert_eq!(texts(&out), ["a1", "a2", "a3"]);
    // an archive that did not change is not looked into again
    let known = lines_of(out.join("_ledger.tsv"));
    h.index("out", "t@x", &[], &[]);
    assert_eq!(lines_of(out.join("_ledger.tsv")), known);
    // a longer one in the same file, whose first bytes can be the same
    let last = answer(4);
    pack(1, &[&body[..], &[last]].concat());
    h.index("out", "t@x", &[], &[]);
    assert_eq!(texts(&out), ["a1", "a2", "a3", "a4"]);
}

/// A file read on from a known version gives the rows and the table that an index from scratch gives: the model of the turn it
/// stopped in is known, and with it a fork's token lines count.
#[test]
fn a_file_read_on_from_a_known_version_is_as_if_read_whole() {
    let h = Home::new("on");
    let meta = |n: u32| codex(0, "session_meta", &format!(r#"{{"id":"{}","cwd":"/w/{n}"}}"#, uuid(n)));
    // a fork: its parent's first line stands in it as well
    let body = [meta(1), meta(2), codex(1, "turn_context", r#"{"model":"gpt-a"}"#), answer(2), tokens(2, 10, 10), tokens(3, 31, 21), answer(4), tokens(4, 61, 30)];
    let mirror = format!("mirror/{}", rollout(1));
    h.write(&rollout(1), &body[..5]);
    h.index("out", "t@x", &[], &[]);
    h.write(&rollout(1), &body);
    let out = h.index("out", "t@x", &[], &[]);
    let whole = |name: &str| {
        let fresh = h.index(name, "t@x", &[], &[]);
        assert_eq!((rows(&out), sessions(&out)), (rows(&fresh), sessions(&fresh)), "{name}");
    };
    assert!(rows(&out).iter().any(|r| r.contains("gpt-a|21")), "{:?}", rows(&out));
    whole("fresh");
    // a copy that came with less than the file has by now, and goes on in its own place
    h.write(&mirror, &body[..5]);
    h.index("out", "t@x", &[], &[]);
    fs::remove_file(h.path(&rollout(1))).unwrap();
    fs::OpenOptions::new().append(true).open(h.path(&mirror)).unwrap().write_all(body[5..].concat().as_bytes()).unwrap();
    h.index("out", "t@x", &[], &[]);
    whole("fresh 2");
}

/// Only a file that is not on disk is gone. One that a run does not meet stays as it was read, and with --kind a deleted file
/// is noticed as well.
#[test]
fn a_file_that_a_run_does_not_meet_is_not_gone() {
    let h = Home::new("elsewhere");
    let body = |n: u32| [said(n, 1, "/w"), title(n, "T")];
    h.write(&claude(1), &body(1));
    h.write(&format!("other/{}", claude(2)), &body(2));
    h.write(".gemini/tmp/x/chats/session-3.jsonl", &[said(3, 1, "/w")]);
    let out = h.index("out", "t@x", &[], &[]);
    let all = sessions(&out);
    assert_eq!(all.iter().map(|s| &s[..3]).collect::<Vec<_>>(), ["1|1", "2|1", "3|1"]);
    h.index("out", "t@x", &[], &["/other"]);
    assert_eq!(sessions(&out), all);
    h.index("out", "t@x", &["gemini"], &[]);
    assert_eq!(sessions(&out), all);
    assert!(!out.join("_gone.tsv").exists());

    fs::remove_file(h.path(&claude(1))).unwrap();
    h.index("out", "t@x", &["claude"], &[]);
    assert_eq!(sessions(&out), ["1|0|1|T|/w|b1|2.1.9", &all[1], &all[2]]);
    // a file moved out of the walk keeps its name only if it is still there under it
    fs::rename(h.path("other"), h.path("another")).unwrap();
    h.index("out", "t@x", &[], &["/another"]);
    assert_eq!(sessions(&out), ["1|0|1|T|/w|b1|2.1.9", "2|0|1|T|/w|b2|2.1.9", &all[2]]);
}

/// The power goes before the state is written: the lines are known then, and what they said is read again.
#[test]
fn a_run_that_was_cut_off_costs_no_title() {
    let h = Home::new("cut");
    h.write(&claude(1), &[said(1, 1, "/w"), title(1, "One")]);
    let out = h.index("out", "t@x", &[], &[]);
    let before = fs::read(out.join("_state.tsv")).unwrap();
    h.write(&claude(2), &[said(2, 1, "/w"), title(2, "Two")]);
    h.index("out", "t@x", &[], &[]);
    fs::write(out.join("_state.tsv"), before).unwrap();
    h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), ["1|1|1|One|/w|b1|2.1.9", "2|1|1|Two|/w|b2|2.1.9"]);

    // a state of an older release that says nothing: asked once
    let mut st = super::load(&out);
    st.values_mut().for_each(|s| s.ctx.meta = Default::default());
    super::save(&out, &st);
    h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), ["1|1|1|One|/w|b1|2.1.9", "2|1|1|Two|/w|b2|2.1.9"]);
}
