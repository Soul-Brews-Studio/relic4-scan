use super::tests::tmp;
use super::*;

fn line(typ: &str, rest: &str) -> String {
    format!(r#"{{"type":"{typ}","sessionId":"s1","timestamp":"2026-07-06T02:00:00.000Z",{rest}}}"#) + "\n"
}
fn queued(kind: &str, text: &str) -> String {
    line("attachment", &format!(r#""attachment":{{"type":"queued_command","prompt":"{text}","origin":{{"kind":"{kind}"}}}}"#))
}
fn user(typ: &str, role: &str, text: &str) -> String {
    line(typ, &format!(r#""message":{{"role":"{role}","content":"{text}"}}"#))
}
fn wrap(text: &str) -> String {
    user("api-request-blob", "user", &format!("The user sent a new message while you were working:\\n{text}\\n\\nThis is how it goes on"))
}

/// The queued rows of a file read in two runs, the first one ending after `cut` lines: (type, text).
fn rows(path: &Path, lines: &[String], cut: usize) -> Vec<String> {
    let mut out = vec![];
    fs::write(path, lines[..cut].concat()).unwrap();
    let mut ctx = Ctx::default();
    for _ in 0..2 {
        ctx = parse_file_chunked(path.to_str().unwrap(), &ctx, false, &Stats::default(), &mut |r| {
            if r.typ.as_deref().is_some_and(queued::is_queued) {
                assert_eq!((r.role.as_deref(), r.s), (Some("user"), "text"));
                out.push(format!("{}: {}", &r.typ.unwrap()["queued_command/".len()..], r.text.unwrap()));
            }
        }, 1 << 20).unwrap();
        fs::write(path, lines.concat()).unwrap();
    }
    out.sort();
    out
}

#[test]
fn a_queued_message_gets_a_row_only_when_no_row_next_to_it_says_it() {
    let d = tmp("queued");
    let dir = d.join(".claude/projects/-w");
    fs::create_dir_all(&dir).unwrap();
    let f = dir.join("s1.jsonl");
    let other = |n: usize| vec![user("assistant", "assistant", "working"); n];
    let one = |l: Vec<String>| rows(&f, &l, 0);
    let none: [&str; 0] = [];
    // no copy at all; the copy after it, before it, as a plain user line; short words too
    assert_eq!(one(vec![queued("human", "look at  the door")]), ["human: look at  the door"]);
    assert_eq!(one(vec![queued("human", "look at  the door"), wrap("look at the door")]), none);
    assert_eq!(one(vec![wrap("ok"), queued("human", "ok")]), none);
    assert_eq!(one(vec![queued("peer", "ok"), user("user", "user", "ok")]), none);
    // the words inside other text are no copy, and neither is a wrapper with another message, or a row not indexed
    assert_eq!(one(vec![queued("human", "ok"), user("user", "user", "ok then, go on"), wrap("not ok")]), ["human: ok"]);
    assert_eq!(one(vec![queued("channel", "ping"), user("api-request-blob", "system", "It came while you were working: ping")]), ["channel: ping"]);
    // the copy at the edge of NEAR and one line further
    for (n, want) in [(29, 0), (30, 1)] {
        assert_eq!(one([vec![queued("human", "ok")], other(n), vec![wrap("ok")]].concat()).len(), want, "{n} lines between, copy after");
        assert_eq!(one([vec![wrap("ok")], other(n), vec![queued("human", "ok")]].concat()).len(), want, "{n} lines between, copy before");
    }
    // a task's notification is no message
    assert_eq!(one(vec![queued("task-notification", "<task-notification>done</task-notification>")]), none);

    // a run that ends anywhere: never a message lost, and one too many only between a message and its copy
    let l = [vec![queued("human", "one")], other(3), vec![wrap("two")], other(2), vec![queued("human", "two"), queued("human", "three")], other(2),
             vec![wrap("three")], other(40), vec![queued("human", "four")]].concat();
    let cold = rows(&f, &l, 0);
    assert_eq!(cold, ["human: four", "human: one"]);
    for cut in 1..=l.len() {
        let mut want = cold.clone();
        if (9..=10 + 1).contains(&cut) {
            want.push("human: three".into());
            want.sort();
        }
        assert_eq!(rows(&f, &l, cut), want, "cut after line {cut}");
    }
    let _ = fs::remove_dir_all(&d);
}
