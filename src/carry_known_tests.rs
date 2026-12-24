//! What only the older index knows of a session that both have: a file that went on from it, the tokens of a response, where it began.

use super::*;

/// meta/sessions.parquet, whole but for where the files are.
fn all_of(out: &Path) -> Vec<String> {
    let mut v = parse::tests::table(&out.join("meta/sessions.parquet"), &["sid", "copies", "n_rows", "text_msgs", "first_ts", "last_ts", "title", "cwd", "branch",
                                                                          "via", "chat", "last_ms", "models", "model_msgs", "in_tokens", "out_tokens"]);
    v.iter_mut().for_each(|s| *s = s.replace("-0000-4000-8000-000000000000", "").replace("2026-12-01T", "").replace(":00.000Z", ""));
    v.sort();
    v
}
/// A Claude line of session `n` in this folder.
fn in_folder(n: u32, min: u32, cwd: &str, text: &str) -> String {
    line(n, min, text).replace(r#""message""#, &format!(r#""cwd":"{cwd}","gitBranch":"main","message""#))
}

/// An answer of session `n`: a line of the response `msg_<n>`, and the tokens that the API had counted so far.
fn answer(n: u32, min: u32, out: u32, text: &str) -> String {
    line(n, min, text).replace(r#""type":"user""#, r#""type":"assistant""#)
        .replace(r#""role":"user""#, &format!(r#""id":"msg_{n}","model":"opus","usage":{{"input_tokens":1,"output_tokens":{out}}},"role":"assistant""#))
        .replace(&format!(r#""content":"{text}""#), &format!(r#""content":[{{"type":"text","text":"{text}"}}]"#))
}

/// The index that saw everything, and a new one that takes it over, have the same messages and say the same of every session.
/// The sessions, the rows with their copies, and what was carried.
fn as_the_one_that_saw_all(h: &Home, name: &str) -> (Vec<String>, Vec<String>, Carried) {
    let old = h.index("old", "t@x", &[], &[]);
    let new = h.index(name, "t@x", &[], &[]);
    let r = carry(&old, &new, 2, false).unwrap();
    let said = |out: &Path| h.rows(out).iter().map(|r| r.split(" t@x:").next().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!((said(&new), all_of(&new)), (said(&old), all_of(&old)));
    let again = (fs::read(new.join("_gone.tsv")).ok(), h.rows(&new), all_of(&new));
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { read: r.read, unread: r.unread, ..Default::default() }, "nothing is left to take over");
    assert_eq!((fs::read(new.join("_gone.tsv")).ok(), h.rows(&new), all_of(&new)), again);
    (again.2, again.1, r)
}

/// The lines of a fork, and those a resumed session begins with, are of the session they come from as well. When its file is
/// deleted they are still on disk, so they are no rows that OUT has not.
#[test]
fn a_deleted_session_that_another_goes_on_from_comes_along() {
    let h = Home::new("forks");
    let codex = |min: u32, typ: &str, p: String| format!(r#"{{"timestamp":"2026-12-01T01:{min:02}:00.000Z","type":"{typ}","payload":{p}}}"#) + "\n";
    let meta = |n: u32| codex(0, "session_meta", format!(r#"{{"id":"{}","cwd":"/w/{n}"}}"#, uuid(n)));
    let said = |min: u32, t: &str| codex(min, "response_item", format!(r#"{{"type":"message","role":"user","content":[{{"type":"input_text","text":"{t}"}}]}}"#));
    let rollout = |n: u32| format!(".codex/sessions/2026/12/01/rollout-2026-12-01T01-00-00-{}.jsonl", uuid(n));
    let omp = |n: u32| format!(".omp/agent/sessions/-w/2026-12-01T01-00-00-000Z_{}.jsonl", uuid(n));
    let head = |n: u32| format!(r#"{{"type":"session","version":3,"id":"{}","timestamp":"2026-12-01T01:00:00.000Z","cwd":"/o/{n}"}}"#, uuid(n)) + "\n";
    let turn = |min: u32, t: &str| format!(r#"{{"type":"message","timestamp":"2026-12-01T02:{min:02}:00.000Z","message":{{"role":"user","content":"{t}"}}}}"#) + "\n";
    // each parent goes on after its fork was made
    let (c, o, l) = ([said(1, "c1"), said(2, "c2")], [turn(1, "o1"), turn(2, "o2")], [line(1, 1, "l1"), line(1, 2, "l2")]);
    h.write(&rollout(3), &[&[meta(3)], &c[..], &[said(3, "c3")]].concat());
    h.write(&rollout(4), &[&[meta(4), meta(3)], &c[..], &[said(4, "c4")]].concat());
    h.write(&omp(5), &[&[head(5)], &o[..], &[turn(3, "o3")]].concat());
    h.write(&omp(6), &[&[head(6)], &o[..], &[turn(4, "o4")]].concat());
    h.write(&format!("{P}/{}.jsonl", uuid(1)), &[&l[..], &[title(1, "First"), line(1, 3, "l3")]].concat());
    h.write(&format!("{P}/{}.jsonl", uuid(2)), &[&l[..], &[line(2, 4, "l4")]].concat());
    h.index("old", "t@x", &[], &[]);
    for f in [rollout(3), omp(5), format!("{P}/{}.jsonl", uuid(1))] {
        fs::remove_file(h.path(&f)).unwrap();
    }
    let (all, rows, r) = as_the_one_that_saw_all(&h, "new");
    assert_eq!((r.gone, r.lent), (3, 6));
    assert_eq!(rows, h.rows(&h.0.join("old")), "with every file they were in");
    assert_eq!(all.iter().map(|s| s.split('|').take(3).collect::<Vec<_>>().join("|")).collect::<Vec<_>>(),
               ["00000001|0|3", "00000002|1|3", "00000003|0|3", "00000004|1|3", "00000005|0|3", "00000006|1|3"]);
    // the forks go too: what they alone had is there
    fs::remove_file(h.path(&rollout(4))).unwrap();
    fs::remove_file(h.path(&omp(6))).unwrap();
    as_the_one_that_saw_all(&h, "newer");
}

/// A fork and the session it comes from are deleted, and of that one there is a copy in other bytes: its messages are of both, once.
#[test]
fn a_fork_beside_a_copy_in_other_bytes_comes_along_at_once() {
    let h = Home::new("fork-bytes");
    let codex = |min: u32, typ: &str, p: String| format!(r#"{{"timestamp":"2026-12-01T01:{min:02}:00.000Z","type":"{typ}","payload":{p}}}"#) + "\n";
    let said = |min: u32, role: &str, t: &str| codex(min, "response_item", format!(r#"{{"type":"message","role":"{role}","content":[{{"type":"input_text","text":"{t}"}}]}}"#));
    let rollout = |n: u32| format!(".codex/sessions/2026/12/01/rollout-2026-12-01T01-00-00-{}.jsonl", uuid(n));
    let begins = |n: u32| [codex(0, "session_meta", format!(r#"{{"id":"{}","cwd":"/w/{n}"}}"#, uuid(n))), codex(0, "turn_context", r#"{"model":"gpt-a"}"#.into())];
    let usage = r#"{"input_tokens":1,"cached_input_tokens":0,"output_tokens":50,"reasoning_output_tokens":0,"total_tokens":51}"#;
    let both = [said(2, "user", "asked"), said(3, "assistant", "answered"),
                codex(4, "event_msg", format!(r#"{{"type":"token_count","info":{{"total_token_usage":{usage},"last_token_usage":{usage}}}}}"#))];
    h.write(&rollout(1), &[&begins(1)[..], &both].concat());
    h.write(&rollout(2), &[&begins(2)[..], &both, &[said(5, "user", "in the fork")]].concat());
    h.write(&format!("mirror/{}", rollout(1)), &[&begins(1)[..], &both].concat().iter().map(|l| l.replace(r#","payload""#, r#","ordinal":1,"payload""#)).collect::<Vec<_>>());
    let old = h.index("old", "t@x", &[], &[]);
    [1, 2].into_iter().for_each(|n| fs::remove_file(h.path(&rollout(n))).unwrap());
    let new = h.index("new", "t@x", &[], &[]);
    let r = carry(&old, &new, 2, false).unwrap();
    assert_eq!((r.gone, r.lent, h.rows(&new)), (1, 2, h.rows(&old)));
    let (is, was) = (all_of(&new), all_of(&old));
    assert!(is[1].starts_with("00000002|0|3|") && is[1].ends_with("|[gpt-a]|[1]|1|50"), "{is:?}");
    assert_eq!((&is[0].replace("|1|2|", "|2|2|"), &is[1].replace("|0|3|", "|1|3|")), (&was[0], &was[1]));
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried::default(), "nothing is left to take over");
}

/// What a row says is as OUT read it, also when it takes a file from OLD.
#[test]
fn a_row_that_both_have_says_what_todays_rules_read() {
    let h = Home::new("content");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    h.write(&f(1), &[line(1, 1, "today")]);
    h.write(&f(2), &[line(1, 1, "today"), line(2, 1, "goes on")]);
    let old = h.index("old", "t@x", &[], &[]);
    fs::remove_file(h.path(&f(1))).unwrap();
    let new = h.index("new", "t@x", &[], &[]);
    edit(&old, |b| {
        let texts = StringArray::from_iter_values(col::<StringArray>(&b, "text").iter().map(|t| if t == Some("today") { "as it was read once" } else { "goes on" }));
        put(b, "text", texts)
    });
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { lent: 1, files: 1, ..Default::default() });
    assert_eq!(h.rows(&new), [format!("claude goes on t@x:{}:2", f(2)), format!("claude today t@x:{}:1 t@x:{}:1", f(1), f(2))]);
}

/// A file cut back inside a response, or a mirror made while one was written: the rows are there, and the line that has the
/// response's tokens is not.
#[test]
fn the_tokens_of_a_response_come_along() {
    let h = Home::new("tokens");
    let codex = |min: u32, typ: &str, p: &str| format!(r#"{{"timestamp":"2026-12-01T01:{min:02}:00.000Z","type":"{typ}","payload":{p}}}"#) + "\n";
    let rollout = format!(".codex/sessions/2026/12/01/rollout-2026-12-01T01-00-00-{}.jsonl", uuid(3));
    let usage = r#"{"input_tokens":70,"cached_input_tokens":0,"output_tokens":70,"reasoning_output_tokens":0,"total_tokens":140}"#;
    let body = [codex(0, "session_meta", &format!(r#"{{"id":"{}","cwd":"/w"}}"#, uuid(3))), codex(0, "turn_context", r#"{"model":"gpt-a"}"#),
                codex(1, "response_item", r#"{"type":"message","role":"assistant","content":[{"type":"output_text","text":"answer"}]}"#),
                codex(2, "event_msg", &format!(r#"{{"type":"token_count","info":{{"total_token_usage":{usage},"last_token_usage":{usage}}}}}"#))];
    let claude = |min: u32, out: u32, text: &str| answer(1, min, out, text);
    let live = format!("{P}/{}.jsonl", uuid(1));
    // its turn goes on in the file, and what said the model of the turn does not; and another agent that writes as Claude does
    let headless = rollout.replace(&uuid(3), &uuid(4));
    let four = |l: &str| l.replace(&uuid(3), &uuid(4)).replace("answer", "headless");
    h.write(&headless, &body[..3].iter().map(|l| four(l)).collect::<Vec<_>>());
    let gemini = ".gemini/tmp/x/chats/session-5.jsonl";
    let five = |min: u32, out: u32, t: &str| answer(5, min, out, t);
    h.write(gemini, &[five(1, 4, "third"), five(2, 800, "fourth")]);
    h.write(&rollout, &body);
    h.write(&live, &[claude(1, 3, "first"), claude(2, 900, "second")]);
    h.write(&format!("mirror/{live}"), &[claude(1, 3, "first")]);
    h.index("old", "t@x", &[], &[]);
    h.write(&rollout, &body[..3]);
    h.write(&headless, &[four(&body[0]), four(&body[2])]);
    h.write(gemini, &[five(1, 4, "third")]);
    fs::remove_file(h.path(&live)).unwrap();
    let (all, _, r) = as_the_one_that_saw_all(&h, "new");
    assert_eq!((r.gone, r.lent), (2, 4));
    let of: Vec<&str> = all.iter().map(|s| &s[s.rfind("|[").and_then(|i| s[..i].rfind("|[")).unwrap() + 1..]).collect();
    assert_eq!(of, ["[opus]|[1]|1|900", "[gpt-a]|[1]|70|70", "[gpt-a]|[1]|0|0", "[opus]|[1]|1|800"]);

    // the next index takes over the one that took them over, and one more that one
    let mut last = h.0.join("new");
    for next in ["second", "third"] {
        let new = h.index(next, "t@x", &[], &[]);
        assert_eq!(carry(&last, &new, 2, false).unwrap().lent, 4);
        assert_eq!(all_of(&new), all);
        last = new;
    }
    // that a file held more once is no reason not to read it when it is there again
    h.write(&live, &[claude(1, 3, "first"), claude(2, 900, "second")]);
    let copy_of = |out: &Path| state::load(out)[&h.path(&live).display().to_string()].copy_of.clone();
    h.index("third", "t@x", &[], &[]);
    assert_eq!((copy_of(&last), all_of(&last)[0].contains("|1|900")), (None, true));
    fs::remove_file(h.path(&live)).unwrap();

    // the file is packed away, whole: what OUT reads of it is right, whatever an older rule said
    let old = h.index("old", "t@x", &[], &[]);
    h.write(&rollout, &body);
    h.index("old", "t@x", &[], &[]);
    fs::remove_file(h.path(&rollout)).unwrap();
    fs::write(h.path(&(rollout.clone() + ".zst")), zstd::encode_all(body.concat().as_bytes(), 3).unwrap()).unwrap();
    let new = h.index("packed", "t@x", &[], &[]);
    edit(&new, |b| {
        let at = b.schema().index_of("msg_id").unwrap();
        let mut cols = b.columns().to_vec();
        cols[at] = Arc::new(StringArray::from(vec![None::<&str>; b.num_rows()]));
        RecordBatch::try_new(b.schema(), cols).unwrap()
    });
    manifest::take(&new, "test", &[], None, &|| Ok(())).unwrap();
    let mine = carry(&old, &new, 2, true).unwrap();
    assert_eq!(mine.lent, 3, "those of the deleted file and of the two that were cut back, not that of the packed one");
}

/// The same without what OLD knew of its files: a copy of the month in a folder of its own. The row that is gone says that its file
/// had more of the response. A ledger that is there and cannot be opened is no folder without one.
#[test]
fn the_tokens_of_a_response_come_along_with_the_month_alone() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new("tokens-alone");
    let live = format!("{P}/{}.jsonl", uuid(1));
    let lines = [answer(1, 1, 3, "first"), answer(1, 2, 900, "second")];
    // a response that is here whole, of a file that lost another one: an older rule counted more, and today's is right
    let other = format!("{P}/{}.jsonl", uuid(2));
    let whole = answer(2, 1, 5, "whole");
    h.write(&live, &lines);
    h.write(&other, &[whole.clone(), line(2, 2, "gone")]);
    let old = h.index("old", "t@x", &[], &[]);
    edit(&old, |b| {
        let more = Int64Array::from_iter(col::<Int64Array>(&b, "out_tokens").iter().map(|t| if t == Some(5) { Some(50) } else { t }));
        put(b, "out_tokens", more)
    });
    let alone = h.0.join("alone");
    fs::create_dir(&alone).unwrap();
    fs::copy(old.join("2026-12.parquet"), alone.join("2026-12.parquet")).unwrap();
    h.write(&live, &lines[..1]);
    h.write(&other, &[whole]);
    let new = h.index("new", "t@x", &[], &[]);
    let r = carry(&alone, &new, 2, false).unwrap();
    assert_eq!((r.gone, r.lent), (2, 1));
    let tokens = |out: &Path| columns(&out.join("2026-12.parquet"), &["text", "out_tokens"]).flat_map(|b| {
        (0..b.num_rows()).map(|i| (text(&b, "text", i).to_string(), col::<Int64Array>(&b, "out_tokens").is_valid(i).then(|| col::<Int64Array>(&b, "out_tokens").value(i)))).collect::<Vec<_>>()
    }).collect::<BTreeSet<_>>();
    let all = tokens(&new);
    assert_eq!(all.iter().filter_map(|x| x.1).sum::<i64>(), 905, "{all:?}");
    // the next one takes it over from there
    let next = h.index("next", "t@x", &[], &[]);
    assert_eq!((carry(&new, &next, 2, false).unwrap().lent, tokens(&next)), (1, all));

    fs::set_permissions(old.join("_ledger.tsv"), fs::Permissions::from_mode(0o0)).unwrap();
    let last = h.index("last", "t@x", &[], &[]);
    assert!(carry(&old, &last, 2, false).unwrap_err().contains("_ledger.tsv cannot be read: "));
}

/// Where a session began, and the channel it came in by, are its first: of a file that lost those lines OLD has them. A version
/// before could have them wrong: then the file says it, unless it has another first line now.
#[test]
fn the_folder_and_the_channel_a_session_began_with_come_along() {
    let h = Home::new("began");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    let from = |chat: u32| format!(r#"<channel source=\"plugin:discord:discord\" chat_id=\"{chat}\" user=\"u\">hi {chat}</channel>"#);
    let body = |n: u32| [in_folder(n, 1, "/first", &from(11)), in_folder(n, 2, "/first/sub", &from(90)), title(n, "T")];
    h.write(&f(1), &body(1));
    h.write(&f(2), &[&[title(2, "T")], &body(2)[..]].concat());
    h.index("old", "t@x", &[], &[]);
    h.write(&f(1), &body(1)[1..]);
    h.write(&f(2), &[&[title(2, "T")], &body(2)[1..]].concat());
    let (all, _, _) = as_the_one_that_saw_all(&h, "new");
    assert!(all.iter().all(|s| s.contains("|T|/first|main|plugin:discord:discord|11|")), "{all:?}");

    let old = h.index("wrong", "t@x", &[], &[]);
    let mut st = state::load(&old);
    st.values_mut().for_each(|s| (s.ctx.meta.cwd, s.ctx.meta.chat, s.tail_hash) = ("/wrong".into(), "7".into(), None));
    state::save(&old, &st);
    let new = h.index("right", "t@x", &[], &[]);
    let right = all_of(&new);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried::default());
    assert_eq!(all_of(&new), right);
}

/// A file that holds an older version again, as another copy does: what its longer version said is of no copy.
#[test]
fn a_session_that_was_put_back_keeps_what_its_later_lines_said() {
    let h = Home::new("back");
    let (live, backup) = (format!("{P}/{}.jsonl", uuid(1)), format!("backup/projects/-w/{}.jsonl", uuid(1)));
    let at_work = format!(r#"{{"type":"system","subtype":"x","sessionId":"{}","timestamp":"2026-12-01T01:05:00.000Z"}}"#, uuid(1)) + "\n";
    let body = [line(1, 1, "a"), line(1, 2, "b"), in_folder(1, 3, "/repo", "c"), title(1, "Late"), at_work];
    h.write(&backup, &body[..2]);
    h.write(&live, &body);
    h.index("old", "t@x", &[], &[]);
    // and someone is at work on its next line
    h.write(&live, &[&body[0], &body[1], &body[2][..20]].map(str::to_string));
    let (all, _, _) = as_the_one_that_saw_all(&h, "new");
    assert!(all[0].contains("|2|3|3|01:01|01:03|Late|/repo|main|"), "{all:?}");
    // two homes that changed places are each a copy of the other
    h.write(&live, &body);
    h.index("old", "t@x", &[], &[]);
    h.write(&backup, &body);
    h.write(&live, &body[..2]);
    h.index("old", "t@x", &[], &[]);
    for f in [&live, &backup] {
        fs::remove_file(h.path(f)).unwrap();
    }
    let new = h.index("newer", "t@x", &[], &[]);
    carry(&h.0.join("old"), &new, 2, false).unwrap();
    assert!(all_of(&new)[0].contains("|0|3|3|01:01|01:03|Late|/repo|main|"), "{:?}", all_of(&new));
}

/// No transcript is left on this disk: the new index has no row, and no name but that of the one it takes over.
#[test]
fn an_index_without_a_transcript_takes_the_older_one_over() {
    let h = Home::new("empty");
    let f = format!("{P}/{}.jsonl", uuid(1));
    h.write(&f, &[line(1, 1, "gone"), title(1, "One")]);
    let old = h.index("old", "old@name", &[], &[]);
    fs::remove_file(h.path(&f)).unwrap();
    let new = h.index("new", "old@name", &[], &[]);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { gone: 1, sessions: 1, files: 1, ..Default::default() });
    assert_eq!(h.rows(&new), [format!("claude gone old@name:{f}:1")]);
    assert_eq!(sessions(&new), ["1 0 One -w"]);
    assert_eq!(crate::agent_for(&new, Some("old@name".into())), Ok("old@name".into()), "its next run is of the same name");
}

/// This machine is called something else since OLD was made: the rows get the new index's name, and that is said.
#[test]
fn a_new_name_of_this_machine_is_said() {
    let h = Home::new("renamed");
    let f = |n| format!("{P}/{}.jsonl", uuid(n));
    h.write(&f(1), &[line(1, 1, "gone")]);
    h.write(&f(2), &[line(2, 1, "here")]);
    let old = h.index("old", "old@name", &[], &[]);
    fs::remove_file(h.path(&f(1))).unwrap();
    for (to, says) in [("new@name", true), ("old@name", false)] {
        let new = h.index(to, to, &[], &[]);
        for dry_run in [true, false] {
            let r = carry(&old, &new, 2, dry_run).unwrap();
            assert_eq!(r.renamed, says.then(|| (vec!["old@name".to_string()], to.to_string())));
            assert_eq!(say(&r, "old", dry_run).iter().any(|l| l.contains("`relic-scan run --agent old@name`")), says);
        }
        assert_eq!(h.rows(&new), [format!("claude gone {to}:{}:1", f(1)), format!("claude here {to}:{}:1", f(2))]);
    }
}

/// A home that moved, with a link to it in its old place: its files are those that OUT has read, and what was taken out of them
/// since is gone.
#[test]
fn a_home_that_moved_behind_a_link_is_the_same_home() {
    let h = Home::new("link");
    let f = format!("{P}/{}.jsonl", uuid(1));
    let body = [title(1, "One"), line(1, 1, "a"), line(1, 2, "b"), line(1, 3, "c")];
    h.write(&f, &body);
    let old = h.index("old", "t@x", &[], &[]);
    h.write(&f, &[body[1].clone(), body[3].clone()]);
    fs::create_dir_all(h.path("dot")).unwrap();
    fs::rename(h.path(".claude"), h.path("dot/.claude")).unwrap();
    std::os::unix::fs::symlink("dot/.claude", h.path(".claude")).unwrap();
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!(carry(&old, &new, 2, false).unwrap(), Carried { gone: 1, files: 1, ..Default::default() });
    assert_eq!(sessions(&new), ["1 1 One -w"]);
}

/// The file behind the link was another one when OUT read it: what the old path leads to now is still to be read.
#[test]
fn a_link_that_leads_to_another_file_is_looked_into() {
    let h = Home::new("another-file");
    let f = format!("{P}/{}.jsonl", uuid(1));
    h.write(&f, &[line(1, 1, "a")]);
    let old = h.index("old", "t@x", &[], &[]);
    fs::create_dir_all(h.path("dot")).unwrap();
    fs::rename(h.path(".claude"), h.path("dot/.claude")).unwrap();
    std::os::unix::fs::symlink("dot/.claude", h.path(".claude")).unwrap();
    // written into the same file: the inode stays
    let put = |l: String| fs::write(h.path("dot").join(&f), l).unwrap();
    put(line(1, 5, "of another file"));
    let new = h.index("new", "t@x", &[], &[]);
    put(line(1, 1, "a"));
    let r = carry(&old, &new, 2, false).unwrap();
    assert_eq!((r.read, r.unread, r.gone), (0, 1, 0));
}

/// One message in two lines that differ elsewhere, as in a file that recorded another folder: the line that is left stands for both.
/// It is of the session of the deleted file too, and has the tokens that only OLD knows.
#[test]
fn a_message_that_another_line_says_as_well_loses_nothing() {
    let h = Home::new("elsewhere");
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    let from = |n: u32, l: String, cwd: &str| l.replace(r#""message""#, &format!(r#""cwd":"{cwd}","gitBranch":"b{n}","message""#));
    let first = |cwd: &str| (1..=3).map(|min| from(1, line(1, min, &format!("m{min}")), cwd)).collect::<Vec<_>>();
    h.write(&f(1), &[&first("/w/1")[..], &[title(1, "One")]].concat());
    h.write(&f(2), &[&first("/w/2")[..], &[from(2, line(2, 4, "goes on"), "/w/2")]].concat());
    let half = |cwd: &str| from(3, answer(3, 1, 3, "part one"), cwd);
    h.write(&f(3), &[half("/w/3"), from(3, answer(3, 2, 900, "part two"), "/w/3")]);
    h.write(&format!("mirror/{}", f(3)), &[half("/m/3")]);
    h.index("old", "t@x", &[], &[]);
    [1, 3].into_iter().for_each(|n| fs::remove_file(h.path(&f(n))).unwrap());
    let (all, _, r) = as_the_one_that_saw_all(&h, "new");
    assert_eq!((r.gone, r.lent), (1, 4));
    assert!(all[0].starts_with("00000001|0|3|3|01:01|01:03|One|/w/1|b1|") && all[2].ends_with("|[1]|1|900"), "{all:?}");
    // a message is as this index read it, and its next run has nothing to add
    let lines = |out: &Path| parse::tests::table(&out.join("2026-12.parquet"), &["h", "text"]);
    let (new, was) = (h.0.join("new"), lines(&h.index("fresh", "t@x", &[], &[])));
    assert!(was.iter().all(|l| lines(&new).contains(l)), "{was:?}");
    h.index("new", "t@x", &[], &[]);
    assert_eq!(all_of(&new), all);
}

/// Releases before v26.12.23 took the name of the day, so an old index can have two. All its rows get the one of the new index.
#[test]
fn every_other_name_of_the_rows_is_said() {
    let h = Home::new("names");
    let f = |n| format!("{P}/{}.jsonl", uuid(n));
    h.write(&f(1), &[line(1, 1, "of november").replace("2026-12", "2026-11")]);
    let before = h.index("before", "first@name", &[], &[]);
    fs::remove_file(h.path(&f(1))).unwrap();
    h.write(&f(2), &[line(2, 1, "of december")]);
    let old = h.index("old", "t@x", &[], &[]);
    fs::copy(before.join("2026-11.parquet"), old.join("2026-11.parquet")).unwrap();
    for to in ["t@x", "t@y"] {
        let r = carry(&old, &h.index(to, to, &[], &[]), 2, true).unwrap();
        let said = say(&r, "old", true).join(" ");
        assert!(said.contains(&format!("are of first@name and of t@x. Those that come over would be of {to}, as this index is")), "{said}");
        assert!(!said.contains("--agent"), "no name of this index keeps both");
    }
}
