//! What becomes of a session when its file is replaced, archived, renamed, deleted, or not looked at.

use crate::carry::tests::{Home, title, uuid};
use crate::parse::tests::table;
use std::fs;
use std::io::Write;
use std::path::Path;

const P: &str = ".claude/projects/-w";

/// A Claude line of session `n` that says where it ran.
pub(super) fn said(n: u32, min: u32, cwd: &str) -> String {
    format!(r#"{{"type":"user","sessionId":"{}","timestamp":"2026-12-01T02:{min:02}:00.000Z","cwd":"{cwd}","gitBranch":"b{n}","version":"2.1.9","message":{{"role":"user","content":"m{min}"}}}}"#, uuid(n)) + "\n"
}
pub(super) fn claude(n: u32) -> String {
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
pub(super) fn sessions(out: &Path) -> Vec<String> {
    let mut v = table(&out.join("meta/sessions.parquet"), &["sid", "copies", "n_rows", "title", "cwd", "branch", "version"]);
    v.iter_mut().for_each(|s| *s = s.replace("-0000-4000-8000-000000000000", "").trim_start_matches('0').to_string());
    v.sort();
    v
}
pub(super) fn rows(out: &Path) -> Vec<String> {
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
    st.values_mut().for_each(|s| (s.ctx.meta, s.tail_hash) = Default::default());
    super::save(&out, &st);
    h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), ["1|1|1|One|/w|b1|2.1.9", "2|1|1|Two|/w|b2|2.1.9"]);
}

/// A file that is known by its lines, at another path or after a run that was cut off, says all that they say: an older version's
/// state of it can lack a title, and the one that a carry left holds only what no other state says.
#[test]
fn a_known_file_says_all_that_its_lines_say() {
    let h = Home::new("whole");
    h.write(&claude(1), &[title(1, "One"), said(1, 1, "/w")]);
    let out = h.index("out", "t@x", &[], &[]);
    let whole = |rows: u32| [format!("1|1|{rows}|One|/w|b1|2.1.9")];
    assert_eq!(sessions(&out), whole(1));
    // moved, and moved again and longer
    for (n, more) in [vec![], vec![said(1, 2, "/w")]].into_iter().enumerate() {
        let mut st = super::load(&out);
        st.values_mut().for_each(|s| (s.ctx.meta.title, s.tail_hash) = Default::default());
        super::save(&out, &st);
        fs::rename(h.path(".claude/projects"), h.path("away")).unwrap();
        fs::create_dir_all(h.path(".claude/projects")).unwrap();
        fs::rename(h.path("away").join(if n == 0 { "-w".into() } else { format!("-w{}", n - 1) }), h.path(&format!(".claude/projects/-w{n}"))).unwrap();
        fs::remove_dir(h.path("away")).unwrap();
        let f = h.path(&claude(1).replace("/-w/", &format!("/-w{n}/")));
        fs::OpenOptions::new().append(true).open(f).unwrap().write_all(more.concat().as_bytes()).unwrap();
        h.index("out", "t@x", &[], &[]);
        assert_eq!(sessions(&out), whole(1 + n as u32));
    }
    let mut st = super::load(&out);
    let (p, mut s) = st.drain().next().unwrap();
    let meta = s.ctx.meta.clone();
    s.ctx.meta = crate::engine::SessMeta { title: "One".into(), ..Default::default() };
    super::save(&out, &st);
    super::keep_gone(&out, [(p.clone(), vec![s])].into(), &st, super::both);
    h.index("out", "t@x", &[], &[]);
    assert_eq!(super::load(&out)[&p].ctx.meta, meta);
}

/// A name with no id in it comes to hold another session (a chat that begins anew, a task's name used again): each of the two
/// keeps its rows, title and folder, when the file is written anew, when it is deleted, and in an index that takes both over.
#[test]
fn two_sessions_that_had_one_file_stay_two() {
    let omp = |n: u32, cwd: &str| vec![
        format!(r#"{{"type":"session","version":3,"id":"{}","timestamp":"2026-12-01T02:00:00.000Z","cwd":"{cwd}"}}"#, uuid(n)) + "\n",
        format!(r#"{{"type":"message","timestamp":"2026-12-01T02:0{n}:00.000Z","message":{{"role":"user","content":"omp {n}"}}}}"#) + "\n"];
    let claude = |n: u32, cwd: &str| if n == 5 { vec![title(5, "Five"), said(5, 1, cwd)] } else { vec![said(n, 2, cwd)] };
    let (five, six) = ("5|{}|1|Five|/one|b5|2.1.9", "6|{}|1||/two|b6|2.1.9");
    let task = format!(".omp/agent/sessions/-w/2026-12-01T01-00-00-000Z_{}/0-Task.jsonl", uuid(9));
    for (i, (file, omp_file)) in [(".grokbot/sessions/a/chat.jsonl", false), (".thclaws/sessions/chat.jsonl", false), (task.as_str(), true)].into_iter().enumerate() {
        let h = Home::new(&format!("reused-{i}"));
        let body = |n: u32, cwd: &str| if omp_file { omp(n, cwd) } else { claude(n, cwd) };
        let want = |of: &str, copies: u32| {
            let w = of.replace("{}", &copies.to_string());
            if omp_file { w.replace("Five", "").replace("|b5|2.1.9", "||").replace("|b6|2.1.9", "||") } else { w }
        };
        h.write(file, &body(5, "/one"));
        h.index("out", "t@x", &[], &[]);
        h.write(file, &body(6, "/two"));
        let out = h.index("out", "t@x", &[], &[]);
        assert_eq!(sessions(&out), [want(five, 0), want(six, 1)], "{file}");
        let new = h.index("new", "t@x", &[], &[]);
        crate::carry::carry(&out, &new, 2, false).unwrap();
        assert_eq!(sessions(&new), sessions(&out), "{file}");
        // emptied, it is of the last one still
        h.write(file, &[]);
        h.index("out", "t@x", &[], &[]);
        assert_eq!(sessions(&out), [want(five, 0), want(six, 1)], "{file}");
        fs::remove_file(h.path(file)).unwrap();
        h.index("out", "t@x", &[], &[]);
        assert_eq!(sessions(&out), [want(five, 0), want(six, 0)], "{file}");
        // no transcript is left on disk: the older index is all there is
        let new = h.index("last", "t@x", &[], &[]);
        crate::carry::carry(&out, &new, 2, false).unwrap();
        assert_eq!(sessions(&new), sessions(&out), "{file}");
    }
}

/// Of the copies of a session the one that goes on says what it is called: also when its last line has no time (a title has
/// none), when another comes first by its name, and when one was put back as it was before.
#[test]
fn the_copy_that_goes_on_says_the_title() {
    let h = Home::new("copies");
    let backup = claude(1).replace(".claude/", ".claude-backup/");
    let out = h.0.join("out");
    let named = |t: &str, copies: u32, rows: u32| {
        h.index("out", "t@x", &[], &[]);
        assert_eq!(sessions(&out), [format!("1|{copies}|{rows}|{t}|/w|b1|2.1.9")]);
        if copies > 0 {
            let _ = fs::remove_dir_all(h.0.join("fresh"));
            assert_eq!(table(&h.index("fresh", "t@x", &[], &[]).join("meta/sessions.parquet"), &["title"]), [t], "a new index");
        }
    };
    let (a, b) = (vec![said(1, 1, "/w"), title(1, "A")], vec![said(1, 1, "/w"), title(1, "A"), said(1, 2, "/w"), title(1, "B")]);
    for f in [&claude(1), &backup] {
        h.write(f, &a);
    }
    named("A", 2, 1);
    fs::OpenOptions::new().append(true).open(h.path(&claude(1))).unwrap().write_all(title(1, "New").as_bytes()).unwrap();
    named("New", 2, 1);
    h.write(&claude(1), &b);
    named("B", 2, 2);
    // the two change places
    h.write(&claude(1), &a);
    h.write(&backup, &b);
    named("B", 2, 2);
    // the last file that says it was a copy when it was read, and its original holds less by now
    h.write(&claude(1), &b);
    h.write(&backup, &b);
    named("B", 2, 2);
    h.write(&claude(1), &a);
    named("B", 2, 2);
    fs::remove_file(h.path(&claude(1))).unwrap();
    named("B", 1, 2);
    fs::remove_file(h.path(&backup)).unwrap();
    named("B", 0, 2);
}

/// A resumed session's file begins with the lines of the one it came from, or holds nothing else yet: they are its own too. The
/// same for a rollout: the id in its name is its session's.
#[test]
fn the_lines_of_another_session_are_read_as_its_own() {
    let h = Home::new("resumed");
    let body = |f: fn(u32) -> String| (1..5).map(f).collect::<Vec<_>>();
    let step = |what: &str| {
        let out = h.index("out", "t@x", &[], &[]);
        let _ = fs::remove_dir_all(h.0.join("fresh"));
        let fresh = h.index("fresh", "t@x", &[], &[]);
        assert_eq!((rows(&out), sessions(&out)), (rows(&fresh), sessions(&fresh)), "{what}");
        sessions(&out).iter().map(|s| s.split('|').take(3).collect::<Vec<_>>().join("|")).collect::<Vec<_>>()
    };
    let ours = body(|m| said(1, m, "/w"));
    h.write(&claude(1), &ours);
    h.write(&rollout(3), &body(answer));
    step("the first of each");
    h.write(&claude(2), &ours);
    h.write(&rollout(4), &body(answer));
    assert_eq!(step("they hold nothing else"), ["1|1|4", "2|1|4", "3|1|4", "4|1|4"]);
    h.write(&claude(2), &[&ours[..], &[said(2, 9, "/w")]].concat());
    h.write(&rollout(4), &[&body(answer)[..], &[answer(9)]].concat());
    assert_eq!(step("they go on"), ["1|1|4", "2|1|5", "3|1|4", "4|1|5"]);
}

/// What only a file that is gone said, its session has still: when that had no message of its own, and when an agent's file, in
/// whose name there is no session, was emptied.
#[test]
fn what_a_session_said_stays_without_its_messages() {
    let h = Home::new("mute");
    let agent = |n: u32| format!("{P}/{}/subagents/agent-a000000000000000{n}.jsonl", uuid(n));
    h.write(&claude(1), &[title(1, "One"), format!(r#"{{"type":"system","subtype":"x","sessionId":"{}","cwd":"/first","gitBranch":"main"}}"#, uuid(1)) + "\n"]);
    h.write(&agent(1), &[said(1, 1, "/sub")]);
    h.write(&agent(2), &[said(2, 1, "/w")]);
    let out = h.index("out", "t@x", &[], &[]);
    let want = |one: u32| vec![format!("1|{one}|0|One|/first|main|2.1.9"), "2|0|0||/w|b2|2.1.9".into(), "a0000000000000001|1|1||/sub|b1|2.1.9".into(),
                               "a0000000000000002|1|1||/w|b2|2.1.9".into()];
    assert_eq!(sessions(&out), want(1));
    fs::remove_file(h.path(&claude(1))).unwrap();
    fs::write(h.path(&agent(2)), "").unwrap();
    h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), want(0));
}

/// A copy can begin later, or go on after the file it was made of was emptied: where the session began, the earliest one says.
#[test]
fn a_session_began_where_its_earliest_copy_did() {
    let h = Home::new("began");
    h.write(&claude(1), &[said(1, 1, "/first"), said(1, 2, "/w")]);
    h.write(&format!(".claude-backup/projects/-w/{}.jsonl", uuid(1)), &[said(1, 5, "/later")]);
    let out = h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), ["1|2|3||/first|b1|2.1.9"]);
    fs::write(h.path(&claude(1)), "").unwrap();
    h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), ["1|2|3||/first|b1|2.1.9"]);
}

/// A line without a time has an empty one: it is not when the session began.
#[test]
fn a_line_without_a_time_is_no_beginning() {
    let h = Home::new("undated");
    h.write(&claude(1), &[r#"{"type":"summary","summary":"What was done","leafUuid":"x"}"#.to_string() + "\n", said(1, 1, "/w"), said(1, 3, "/w")]);
    let out = h.index("out", "t@x", &[], &[]);
    assert!(out.join("undated.parquet").exists());
    for t in ["sessions", "files"] {
        assert_eq!(table(&out.join(format!("meta/{t}.parquet")), &["n_rows", "first_ts", "last_ts"]), ["3|2026-12-01T02:01:00.000Z|2026-12-01T02:03:00.000Z"], "{t}");
    }
}

/// The last line is read before its end is written: that end is no line, and the lines after it have the numbers they have.
#[test]
fn a_line_end_that_comes_later_is_not_a_line() {
    let h = Home::new("end");
    let body = [said(1, 1, "/w"), said(1, 2, "/w"), said(1, 3, "/w")];
    h.write(&claude(1), &[body[0].clone(), body[1].trim_end().to_string()]);
    h.index("out", "t@x", &[], &[]);
    fs::write(h.path(&claude(1)), body.concat()).unwrap();
    let out = h.index("out", "t@x", &[], &[]);
    let fresh = h.index("fresh", "t@x", &[], &[]);
    let told = |out: &Path| (table(&out.join("meta/files.parquet"), &["lines", "n_rows"]), table(&out.join("2026-12.parquet"), &["text", "sources"]));
    assert_eq!(told(&out), told(&fresh));
    assert_eq!(crate::scanlog::read(&out).unwrap()[1]["bad_lines"], 0);

    // half a line that is taken back: the file is as long as it is
    let size = |out: &Path| table(&out.join("meta/files.parquet"), &["size"])[0].parse::<usize>().unwrap();
    h.write(&claude(1), &[body[0].clone(), body[1][..30].to_string()]);
    h.index("out", "t@x", &[], &[]);
    assert_eq!(size(&out), body[0].len() + 30);
    fs::write(h.path(&claude(1)), &body[0]).unwrap();
    h.index("out", "t@x", &[], &[]);
    assert_eq!(size(&out), body[0].len());
}

/// An older version lost what the first lines of a file say when it was replaced and went on. Its states have no hash of the end:
/// the files are asked once, and never again.
#[test]
fn an_index_of_an_older_version_asks_its_files_once() {
    let h = Home::new("older");
    let archive = rollout(2) + ".zst";
    h.write(&claude(1), &[title(1, "One"), said(1, 1, "/first"), said(1, 2, "/first/sub")]);
    h.write(&archive, &[]);
    fs::write(h.path(&archive), zstd::encode_all([codex(0, "session_meta", &format!(r#"{{"id":"{}","cwd":"/two"}}"#, uuid(2))), answer(1)].concat().as_bytes(), 3).unwrap()).unwrap();
    // its last line has no end
    h.write(&claude(3), &[title(3, "Three"), said(3, 1, "/w").trim_end().to_string()]);
    let out = h.index("out", "t@x", &[], &[]);
    let whole = sessions(&out);
    assert_eq!(whole, ["1|1|2|One|/first|b1|2.1.9", "2|1|1||/two||", "3|1|1|Three|/w|b3|2.1.9"]);
    let left = |old: bool| {
        let mut st = super::load(&out);
        for s in st.values_mut() {
            s.ctx.meta = crate::engine::SessMeta { cwd: "/first/sub".into(), version: "3".into(), ..Default::default() };
            if old {
                s.tail_hash = None;
            }
        }
        super::save(&out, &st);
        h.index("out", "t@x", &[], &[]);
        sessions(&out)
    };
    assert_eq!(left(true), whole);
    assert!(super::load(&out).values().all(|s| s.tail_hash.is_some()), "asked");
    assert_ne!(left(false), whole, "a state of today is taken as it is");
}

/// A file that is there and cannot be opened says nothing: its state stays as it was, and it is asked when it can be.
#[test]
fn a_file_of_an_older_index_that_is_closed_waits() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new("closed");
    let f = claude(1);
    h.write(&f, &[title(1, "One"), said(1, 1, "/first"), said(1, 2, "/first/sub")]);
    let out = h.index("out", "t@x", &[], &[]);
    let whole = sessions(&out);
    let mut st = super::load(&out);
    st.values_mut().for_each(|s| (s.ctx.meta.title, s.tail_hash) = (String::new(), None));
    super::save(&out, &st);
    let mode = |m| fs::set_permissions(h.path(&f), fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    let closed = fs::File::open(h.path(&f)).is_err(); // root reads anything
    h.index("out", "t@x", &[], &[]);
    mode(0o644);
    assert!(!closed || sessions(&out) == ["1|1|2||/first|b1|2.1.9"], "{:?}", sessions(&out));
    h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), whole);
}

/// It is asked as far as it was read, so only while it is what was read: one that was changed in its place is read again.
#[test]
fn a_file_of_an_older_index_that_was_changed_in_its_place_is_read_again() {
    let h = Home::new("in-place");
    let f = claude(1);
    h.write(&f, &[title(1, "One"), said(1, 1, "/w")]);
    let out = h.index("out", "t@x", &[], &[]);
    let mut st = super::load(&out);
    st.values_mut().for_each(|s| s.tail_hash = None);
    super::save(&out, &st);
    let was = fs::read_to_string(h.path(&f)).unwrap();
    fs::write(h.path(&f), was.replace("One", "Two").replace("m1", "m7")).unwrap(); // the same file, and as long
    h.index("out", "t@x", &[], &[]);
    std::io::Write::write_all(&mut fs::OpenOptions::new().append(true).open(h.path(&f)).unwrap(), said(1, 2, "/w").as_bytes()).unwrap();
    h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), ["1|1|3|Two|/w|b1|2.1.9"]); // the message that was in it, the one that is, and the new one
}

/// _gone.tsv is all there is of what a deleted file said. A line that is damaged costs what it holds, and a file that cannot be
/// opened is kept.
#[test]
fn a_damaged_line_of_the_gone_costs_only_itself() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new("damaged");
    (1..=5).for_each(|n| h.write(&claude(n), &[title(n, "T"), said(n, 1, "/w")]));
    h.index("out", "t@x", &[], &[]);
    (1..=4).for_each(|n| fs::remove_file(h.path(&claude(n))).unwrap());
    let out = h.index("out", "t@x", &[], &[]);
    let titles = |out: &Path| sessions(out).iter().map(|s| s.split('|').nth(3).unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(titles(&out), ["T", "T", "T", "T", "T"]);
    let gone = out.join("_gone.tsv");
    let mut b = fs::read(&gone).unwrap();
    let second = b.iter().enumerate().filter(|x| *x.1 == b'\n').nth(1).unwrap().0;
    b[second + 9] = 0xff;
    fs::write(&gone, &b).unwrap();
    fs::remove_file(h.path(&claude(5))).unwrap();
    h.index("out", "t@x", &[], &[]);
    assert_eq!(titles(&out), ["T", "", "T", "T", "T"]);
    assert_eq!(lines_of(gone.clone()), 1 + 4);

    fs::set_permissions(&gone, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(crate::carry::carry(&out, &h.index("new", "t@x", &[], &[]), 2, false).unwrap_err().contains("_gone.tsv cannot be read"));
    h.index("out", "t@x", &[], &[]);
    let kept = out.join("_gone.tsv.bad");
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(lines_of(kept), 1 + 4);
}
