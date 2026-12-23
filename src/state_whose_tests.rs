//! Whose title, folder and times a file gives: one that someone renamed or put back, a copy that lags behind, a damaged state.

use super::tests::{claude, rows, said, sessions};
use crate::carry::tests::{Home, title, uuid};
use std::fs;

const P: &str = ".claude/projects/-w";

/// A line of session `n` at this minute, in this folder, branch and version, as the last to say so.
fn line(n: u32, min: u32, what: &str) -> String {
    said(n, min, &format!("/{what}")).replace(&format!("\"b{n}\""), &format!("\"{what}\""))
}

/// A resumed session's file begins with the lines of the one it came from. When someone renames or copies it, no name says any
/// more whose it is; its last lines do, and the first session keeps its own title, size and last activity.
#[test]
fn a_renamed_file_is_of_the_session_that_went_on_in_it() {
    let one = [line(1, 1, "one"), title(1, "One")];
    let two = [&one[..], &[line(2, 9, "two"), title(2, "Two")]].concat();
    let (first, kept) = ("1|1|1|One|/one|one|2.1.9", format!("{P}/kept.jsonl"));
    for how in ["copied", "renamed"] {
        let h = Home::new(&format!("whose-{how}"));
        h.write(&claude(1), &one);
        h.write(&claude(2), &two);
        let out = h.index("out", "t@x", &[], &[]);
        assert_eq!(sessions(&out), [first, "2|1|2|Two|/one|two|2.1.9"]);
        let copies = if how == "copied" {
            h.write(&format!("{P}/{} copy.jsonl", uuid(2)), &two);
            2
        } else {
            fs::rename(h.path(&claude(2)), h.path(&kept)).unwrap();
            1
        };
        h.index("out", "t@x", &[], &[]);
        assert_eq!(sessions(&out), [first.to_string(), format!("2|{copies}|2|Two|/one|two|2.1.9")], "{how}");
        // a new index has only the name it is given: each row says whose it is
        let fresh = h.index("fresh", "t@x", &[], &[]);
        assert_eq!(sessions(&fresh), [first.to_string(), format!("2|{copies}|{copies}|Two|/one|two|2.1.9")], "{how}");
        // one line more, and none that gives a row: it is on disk still
        if how == "renamed" {
            h.write(&kept, &[&two[..], &[title(2, "Later")]].concat());
            h.index("out", "t@x", &[], &[]);
            assert_eq!(sessions(&out)[1], "2|1|2|Later|/one|two|2.1.9");
        }
    }
    // the file of the first was never seen: its folder is known, and not what the second went on to
    let h = Home::new("whose-alone");
    h.write(&kept, &two);
    assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), ["1|0|1||/one||", "2|1|1|Two|/one|two|2.1.9"]);
}

/// A copy under a name of its own that is gone: its title comes along with `carry`, as it stays in the older index.
#[test]
fn what_a_renamed_copy_said_comes_along() {
    let h = Home::new("whose-carried");
    let kept = format!("{P}/kept.jsonl");
    h.write(&claude(1), &[said(1, 1, "/w")]);
    h.write(&kept, &[said(1, 1, "/w"), title(1, "Kept")]);
    h.index("old", "t@x", &[], &[]);
    fs::remove_file(h.path(&kept)).unwrap();
    let old = h.index("old", "t@x", &[], &[]);
    let new = h.index("new", "t@x", &[], &[]);
    crate::carry::carry(&old, &new, 2, false).unwrap();
    assert_eq!((sessions(&old), sessions(&new)), (vec!["1|1|1|Kept|/w|b1|2.1.9".to_string()], sessions(&old)));
}

/// A session that begins with the lines of a file whose name says no session has them all, whichever of the two is read first.
#[test]
fn the_lines_of_a_renamed_file_are_read_for_another_session() {
    let h = Home::new("whose-fork");
    let one: Vec<String> = (1..4).map(|m| said(1, m, "/w")).collect();
    h.write(&format!("{P}/kept.jsonl"), &one);
    h.index("out", "t@x", &[], &[]);
    h.write(&claude(2), &[&one[..], &[said(2, 9, "/w")]].concat());
    let want = ["1|1|3||/w|b1|2.1.9", "2|1|4||/w|b2|2.1.9"];
    let (out, fresh) = (h.index("out", "t@x", &[], &[]), h.index("fresh", "t@x", &[], &[]));
    assert_eq!((sessions(&out), sessions(&fresh)), (want.map(String::from).to_vec(), want.map(String::from).to_vec()));
}

/// A transcript that was put back to an older version is as new as what it holds, also when it is gone; a backup that went on
/// longer says what the session is called.
#[test]
fn a_file_that_was_put_back_is_as_old_as_what_it_holds() {
    let all = [line(1, 1, "old"), title(1, "Old"), line(1, 5, "mid"), title(1, "Mid"), line(1, 9, "new"), title(1, "New")];
    let backup = claude(1).replace(".claude/", ".claude-backup/");
    // `known`: a copy has been where the file is put back to, so the ledger recognises it
    for known in [false, true] {
        let h = Home::new(&format!("put-back-{known}"));
        h.write(&backup, &all[..if known { 2 } else { 4 }]);
        h.index("out", "t@x", &[], &[]);
        h.write(&claude(1), &all);
        h.write(&backup, &all[..4]);
        assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), ["1|2|3|New|/old|new|2.1.9"]);
        h.write(&claude(1), &all[..2]);
        let out = h.index("out", "t@x", &[], &[]);
        assert_eq!(sessions(&out), ["1|2|3|Mid|/old|mid|2.1.9"]);
        fs::remove_file(h.path(&claude(1))).unwrap();
        let new = h.index("new", "t@x", &[], &[]);
        crate::carry::carry(&out, &new, 2, false).unwrap();
        h.index("out", "t@x", &[], &[]);
        assert_eq!((sessions(&out), sessions(&new)), (vec!["1|1|3|Mid|/old|mid|2.1.9".to_string()], sessions(&out)), "known: {known}");
    }
}

/// The last line of a file can have an earlier time than one before it. The copy with the newest line is ahead all the same. Where a
/// session began, the copy with the oldest line says, also when it was renamed and its rows are of the file that it was.
#[test]
fn the_newest_and_the_oldest_line_tell_the_copies_apart() {
    let h = Home::new("ahead");
    let (ahead, behind) = (claude(1).replace(".claude/", "zz/.claude/"), claude(1));
    let now = [line(1, 1, "a"), line(1, 6, "a"), title(1, "Now"), line(1, 3, "a")];
    h.write(&behind, &[line(1, 1, "a"), line(1, 5, "a"), title(1, "Then")]);
    h.write(&ahead, &now);
    let out = h.index("out", "t@x", &[], &[]);
    assert_eq!(sessions(&out), ["1|2|4|Now|/a|a|2.1.9"]);

    // both copies have the first line. The one on disk says where it was, as in a new index, which reads it whole
    let h = Home::new("began");
    let backup = claude(1).replace(".claude/", ".claude-backup/");
    h.write(&backup, &[line(1, 1, "gone")]);
    h.write(&claude(1), &[line(1, 1, "here")]);
    h.index("out", "t@x", &[], &[]);
    fs::remove_file(h.path(&backup)).unwrap();
    fs::create_dir_all(h.path("zz/.claude/projects/-w")).unwrap();
    fs::rename(h.path(&claude(1)), h.path(&ahead)).unwrap();
    h.write(&ahead, &[line(1, 1, "here"), line(1, 6, "here")]);
    let (out, new) = (h.index("out", "t@x", &[], &[]), h.index("new", "t@x", &[], &[]));
    crate::carry::carry(&out, &new, 2, false).unwrap();
    assert_eq!((sessions(&out), sessions(&new)), (vec!["1|1|2||/here|here|2.1.9".to_string()], sessions(&out)));
}

/// A chat's file is named by whoever saved it: a UUID there is no session's id when its rows name another.
#[test]
fn a_chat_is_one_session_whatever_its_file_is_called() {
    let h = Home::new("chat");
    for (n, home) in [(1, ".grokbot"), (2, ".thclaws"), (3, ".gemini")] {
        let head = format!(r#"{{"type":"header","id":"chat-{n}","timestamp":"2026-12-01T02:00:00.000Z","cwd":"/w"}}"#) + "\n";
        let own = format!(r#"{{"type":"user","timestamp":"2026-12-01T02:0{n}:00.000Z","message":{{"role":"user","content":"m{n}"}}}}"#) + "\n";
        h.write(&format!("{home}/sessions/a/{}.jsonl", uuid(n)), &[head, own.clone()]);
        // without an id in it, the name is all there is
        h.write(&format!("{home}/sessions/a/{}.jsonl", uuid(n + 5)), &[own.replace("02:0", "03:0")]);
    }
    assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), ["6|1|1||||", "7|1|1||||", "8|1|1||||", "chat-1|1|1||/w||", "chat-2|1|1||/w||", "chat-3|1|1||/w||"]);
}

/// An id is text from a transcript, and the state is separated by tabs.
#[test]
fn an_id_with_a_tab_stays_one() {
    let h = Home::new("tab");
    let file = ".thclaws/sessions/chat.jsonl";
    let head = r#"{"type":"header","id":"a\tb","timestamp":"2026-12-01T02:00:00.000Z","cwd":"/w"}"#.to_string() + "\n";
    let own = |m: u32| format!(r#"{{"type":"user","timestamp":"2026-12-01T02:0{m}:00.000Z","message":{{"role":"user","content":"m{m}"}}}}"#) + "\n";
    h.write(file, &[head, own(1)]);
    h.index("out", "t@x", &[], &[]);
    use std::io::Write;
    fs::OpenOptions::new().append(true).open(h.path(file)).unwrap().write_all(own(2).as_bytes()).unwrap();
    assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), ["a b|1|2||/w||"]);
}

/// A tab in a state file that became something else, or anything that became a tab: the values behind it stand in the wrong places.
/// Such a line is left out. The file is read again, and of one that is gone no wrong title is shown.
#[test]
fn a_line_that_lost_a_tab_is_left_out() {
    let h = Home::new("lost-tab");
    (1..=4).for_each(|n| h.write(&claude(n), &[title(n, "T"), said(n, 1, "/w")]));
    let out = h.index("out", "t@x", &[], &[]);
    let whole = sessions(&out);
    let (texts, state) = (rows(&out), fs::read(out.join("_state.tsv")).unwrap());
    let second = state.iter().enumerate().filter(|x| *x.1 == b'\n').nth(1).unwrap().0;
    let tabs: Vec<usize> = (second..state.len()).filter(|&i| state[i] == b'\t').take(super::COLUMNS.matches('\t').count()).collect();
    for (i, at) in tabs.into_iter().enumerate() {
        let mut b = state.clone();
        b[at] = [b'7', b'x'][i % 2];
        fs::write(out.join("_state.tsv"), &b).unwrap();
        // the file went on
        h.write(&claude(2), &[title(2, "T"), said(2, 1, "/w"), said(2, 2 + i as u32, "/w")]);
        h.index("out", "t@x", &[], &[]);
        assert_eq!((rows(&out).len(), sessions(&out)[0].clone(), sessions(&out)[2..].to_vec()), (texts.len() + 1 + i, whole[0].clone(), whole[2..].to_vec()), "tab {i}");
        assert!(sessions(&out)[1].ends_with("|T|/w|b2|2.1.9"), "tab {i}: {:?}", sessions(&out));
    }
    // the same for the files that are gone: nothing on disk says it again, so the title is lost, and no other is shown
    (1..=3).for_each(|n| fs::remove_file(h.path(&claude(n))).unwrap());
    h.index("out", "t@x", &[], &[]);
    let gone = fs::read_to_string(out.join("_gone.tsv")).unwrap();
    let damaged: Vec<String> = gone.lines().enumerate().map(|(i, l)| if i == 2 { l.replacen("\tT\t", "\tT ", 1) } else { l.to_string() }).collect();
    fs::write(out.join("_gone.tsv"), damaged.join("\n") + "\n").unwrap();
    crate::meta::build(&out, "t@x", &super::load(&out), 2);
    let titles: Vec<String> = sessions(&out).iter().map(|s| s.split('|').skip(3).collect::<Vec<_>>().join("|")).collect();
    assert_eq!(titles, ["T|/w|b1|2.1.9", "|||", "T|/w|b3|2.1.9", "T|/w|b4|2.1.9"]);
    // most lines are of an older version, with fewer columns: they are whole, and the first line is not asked
    let old: Vec<String> = gone.lines().skip(1).map(|l| l.split('\t').take(22).collect::<Vec<_>>().join("\t")).collect();
    fs::write(out.join("_gone.tsv"), format!("damaged\n{}\n", old.join("\n"))).unwrap();
    assert_eq!(super::load_gone(&out).len(), 3);
}

/// What cannot be opened is kept each time, and none is written over another.
#[test]
fn a_state_that_cannot_be_opened_is_kept_beside_the_one_before() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new("kept-twice");
    let out = h.index("out", "t@x", &[], &[]);
    for text in ["first", "second", "third"] {
        fs::write(out.join("_gone.tsv"), text).unwrap();
        fs::set_permissions(out.join("_gone.tsv"), fs::Permissions::from_mode(0o000)).unwrap();
        super::keep_unreadable(&out);
    }
    for (name, text) in [("_gone.tsv.bad", "first"), ("_gone.tsv.bad2", "second"), ("_gone.tsv.bad3", "third")] {
        fs::set_permissions(out.join(name), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(fs::read_to_string(out.join(name)).unwrap(), text);
    }
}
