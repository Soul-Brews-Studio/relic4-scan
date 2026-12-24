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

/// The state files as the last release left them, and without _gone.tsv: it did not write one.
fn as_of_954(out: &std::path::Path) {
    let text = fs::read_to_string(out.join("_state.tsv")).unwrap();
    let lines = text.lines().map(|l| l.split('\t').take(21).collect::<Vec<_>>().join("\t") + "\n");
    fs::write(out.join("_state.tsv"), lines.collect::<String>()).unwrap();
    let _ = fs::remove_file(out.join("_gone.tsv"));
}

/// That release noted of such a file only the session that it begins with. The file is asked, and a copy that is gone is of the
/// session of the file that it copies: the first session does not get the name of the one that was resumed from it. A copy that was
/// met later than its file is known as one, and says nothing itself; one that was read together with it is known by its lines.
#[test]
fn what_an_older_version_left_of_a_renamed_file_is_asked() {
    let one = [line(1, 1, "one"), title(1, "One")];
    let two = [&one[..], &[line(2, 9, "two"), title(2, "Two")]].concat();
    let copy = format!("{P}/{} copy.jsonl", uuid(2));
    for (file, gone, later) in [(format!("{P}/kept.jsonl"), false, false), (copy.clone(), false, false), (copy.clone(), true, false), (copy.clone(), true, true)] {
        let h = Home::new(&format!("whose-954-{}-{gone}-{later}", file == copy));
        h.write(&claude(1), &one);
        if file == copy {
            h.write(&claude(2), &two);
        }
        h.index("old", "t@x", &[], &[]);
        h.write(&file, &two);
        let old = h.index("old", "t@x", &[], &[]);
        as_of_954(&old);
        if later {
            let state = fs::read_to_string(old.join("_state.tsv")).unwrap();
            let of = h.path(&claude(2)).display().to_string();
            let line = |l: &str| match l.split('\t').collect::<Vec<_>>() {
                c if c[0].ends_with(" copy.jsonl") => [&c[..12], &[of.as_str()], &[""; 8]].concat().join("\t"),
                c => c.join("\t"),
            };
            fs::write(old.join("_state.tsv"), state.lines().map(|l| line(l) + "\n").collect::<String>()).unwrap();
        }
        if gone {
            fs::remove_file(h.path(&file)).unwrap();
        }
        let new = h.index("new", "t@x", &[], &[]);
        let want = sessions(&new);
        assert_eq!(want[0], "1|1|1|One|/one|one|2.1.9");
        crate::carry::carry(&old, &new, 2, false).unwrap();
        assert_eq!(sessions(&new), want, "{file}, gone: {gone}, later: {later}");
        h.index("old", "t@x", &[], &[]);
        assert_eq!(sessions(&old)[0], want[0], "{file}, gone: {gone}, later: {later}, run on");
    }
}

/// A file with lines of several sessions is the last one's. What the others were called is not its title, and it is no newer than
/// its own lines are.
#[test]
fn a_file_of_several_sessions_says_only_its_own_of_the_last() {
    let h = Home::new("whose-several");
    let of = |n: u32| [line(n, 40 - 10 * n, "w"), title(n, &format!("T{n}")), line(n, 41 - 10 * n, "w")]; // the third is the oldest
    (1..=3).for_each(|n| h.write(&claude(n), &of(n)));
    let last = of(3);
    h.write(".claude/notes/found.jsonl", &[&of(1)[..], &of(2), &[last[0].clone(), last[2].clone()]].concat());
    let titles = |out| sessions(out).iter().map(|s| s.split('|').nth(3).unwrap().to_string()).collect::<Vec<_>>();
    let out = h.index("out", "t@x", &[], &[]);
    assert_eq!(titles(&out), ["T1", "T2", "T3"]);
    // one more line of it, read from there on
    h.write(&claude(3), &[&last[..], &[title(3, "Now")]].concat());
    assert_eq!(titles(&h.index("out", "t@x", &[], &[])), ["T1", "T2", "Now"]);
}

/// The copy that was written to last says what the session is called, if it says that; if not, the newest one that does. So it is
/// with the branch and the version, and in whatever order the copies are met.
#[test]
fn an_old_title_does_not_win_over_a_newer_one() {
    let bare = |min: u32| said(1, min, "/old").replace(r#""gitBranch":"b1","version":"2.1.9","#, "");
    let old = [line(1, 1, "old").replace("2.1.9", "1.0"), title(1, "Old")];
    let new = [&old[..], &[line(1, 5, "new"), title(1, "New")]].concat();
    let copies = [old.to_vec(), new.clone(), vec![bare(9)]];
    for (i, order) in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]].iter().enumerate() {
        let h = Home::new(&format!("three-{i}"));
        order.iter().zip(["x", "y", "z"]).for_each(|(&c, home)| h.write(&claude(1).replace(".claude/", &format!("{home}/.claude/")), &copies[c]));
        assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), ["1|3|3|New|/old|new|2.1.9"], "{order:?}");
    }
    // put back to its first line, it went on without a word of its title: a backup has a newer one than it had
    let h = Home::new("three-back");
    h.write(&claude(1), &old);
    h.index("out", "t@x", &[], &[]);
    h.write(&claude(1).replace(".claude/", "backup/.claude/"), &new);
    h.write(&claude(1), &[old[0].clone(), said(1, 9, "/old")]);
    let (out, fresh) = (h.index("out", "t@x", &[], &[]), h.index("fresh", "t@x", &[], &[]));
    assert_eq!((sessions(&out), sessions(&fresh)), (vec!["1|2|3|New|/old|b1|2.1.9".to_string()], sessions(&out)));
    // moved, an older version put where it was, and the one that was moved is deleted later
    let h = Home::new("three-moved");
    h.write(&claude(1), &new);
    h.index("out", "t@x", &[], &[]);
    let moved = claude(1).replace("/-w/", "/-v/");
    fs::create_dir_all(h.path(&moved).parent().unwrap()).unwrap();
    fs::rename(h.path(&claude(1)), h.path(&moved)).unwrap();
    h.write(&claude(1), &old);
    assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), ["1|2|2|New|/old|new|2.1.9"]);
    fs::remove_file(h.path(&moved)).unwrap();
    assert_eq!(sessions(&h.index("out", "t@x", &[], &[])), ["1|1|2|New|/old|new|2.1.9"]);
}

/// A renamed file to which only lines without a message were added has no row: they are of the file that it was. It is known by its
/// first line, also when only the ledger has that: the last release wrote no _gone.tsv, and the first line can have been another since.
#[test]
fn a_renamed_file_without_a_new_message_is_on_disk() {
    let kept = format!("{P}/kept.jsonl");
    let all: Vec<String> = (1..4).map(|m| said(1, m, "/w")).collect();
    let snap = r#"{"type":"file-history-snapshot","messageId":"x","snapshot":{},"isSnapshotUpdate":false}"#.to_string() + "\n";
    for how in ["954", "a line put before", "cut at its beginning"] {
        let h = Home::new(&format!("whose-ledger-{}", how.len()));
        h.write(&claude(1), &all);
        h.index("out", "t@x", &[], &[]);
        let now = match how {
            "954" => all.clone(),
            "a line put before" => [std::slice::from_ref(&snap), &all[..]].concat(),
            _ => all[1..].to_vec(),
        };
        h.write(&claude(1), &now);
        h.index("out", "t@x", &[], &[]);
        fs::remove_file(h.path(&claude(1))).unwrap();
        h.write(&kept, &[&now[..], &[title(1, "Kept")]].concat());
        let out = h.index("out", "t@x", &[], &[]);
        if how == "954" {
            as_of_954(&out);
            h.index("out", "t@x", &[], &[]);
        }
        assert_eq!(sessions(&out), ["1|1|3|Kept|/w|b1|2.1.9"], "{how}");
    }
}

/// Where a session began the older index knows, when its file has lost its beginning since: also when what is left of the file says
/// the same folder. Another copy, that began later, can say another.
#[test]
fn the_folder_of_a_beginning_that_is_gone_comes_along() {
    for older in [false, true] {
        let h = Home::new(&format!("whose-began-{older}"));
        let other = claude(1).replace(".claude/", "mirror/.claude/");
        h.write(&claude(1), &[1, 2, 4, 5].map(|m| said(1, m, "/here")));
        h.write(&other, &[2, 4].map(|m| said(1, m, "/there")));
        h.index("old", "t@x", &[], &[]);
        h.write(&claude(1), &[4, 5].map(|m| said(1, m, "/here")));
        let old = h.index("old", "t@x", &[], &[]);
        if older {
            // the file had that beginning when the last release read it
            h.write(&claude(1), &[1, 2, 4, 5].map(|m| said(1, m, "/here")));
            h.index("old", "t@x", &[], &[]);
            as_of_954(&old);
            h.write(&claude(1), &[4, 5].map(|m| said(1, m, "/here")));
        }
        let new = h.index("new", "t@x", &[], &[]);
        let folder = |out| sessions(out)[0].split('|').nth(4).unwrap().to_string();
        assert_eq!(folder(&new), "/there");
        for _ in 0..2 {
            crate::carry::carry(&old, &new, 2, false).unwrap();
            assert_eq!(folder(&new), "/here", "older: {older}");
            h.index("new", "t@x", &[], &[]);
            assert_eq!(folder(&new), "/here", "older: {older}, one more run");
        }
    }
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

/// A session that begins with the lines of a file whose name says no session has them all, whichever of the two is read first; and
/// so has that file, when the other had only those lines at first.
#[test]
fn the_lines_of_a_renamed_file_are_read_for_another_session() {
    let one: Vec<String> = (1..4).map(|m| said(1, m, "/w")).collect();
    let (kept, fork) = (format!("{P}/kept.jsonl"), claude(2));
    for first in [&kept, &fork] {
        let h = Home::new(&format!("whose-fork-{}", *first == kept));
        h.write(first, &one);
        h.index("out", "t@x", &[], &[]);
        h.write(&fork, &[&one[..], &[said(2, 9, "/w")]].concat());
        h.write(&kept, &one);
        let want = ["1|1|3||/w|b1|2.1.9", "2|1|4||/w|b2|2.1.9"];
        let (out, fresh) = (h.index("out", "t@x", &[], &[]), h.index("fresh", "t@x", &[], &[]));
        assert_eq!((sessions(&out), sessions(&fresh)), (want.map(String::from).to_vec(), want.map(String::from).to_vec()), "{first} first");
    }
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
        b[at] = b"7x"[i % 2];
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
    // when it is the only line, the first one tells which of the two is damaged
    for older in [25, 21] {
        let [head, line] = [0, 2].map(|i| gone.lines().nth(i).unwrap().split('\t').take(older).collect::<Vec<_>>().join("\t"));
        for damaged in [line.replacen("\tT\t", "\tT ", 1), line.replacen("/w", "/\tw", 1)] {
            fs::write(out.join("_gone.tsv"), format!("{head}\n{damaged}\n")).unwrap();
            assert_eq!(super::load_gone(&out).len(), 0, "{older} columns: {damaged}");
        }
        fs::write(out.join("_gone.tsv"), format!("{head}\n{line}\n")).unwrap();
        assert_eq!(super::load_gone(&out).len(), 1);
    }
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
