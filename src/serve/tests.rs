use super::files::viewer;
use super::*;
use crate::carry::tests::{Home, four_sessions, uuid};
use std::collections::HashMap;

#[test]
fn views_are_single_words() {
    for v in ["/", "/scan", "/disk", "/map.html", "/somefutureview"] {
        assert!(is_view(v), "{v}");
    }
    for v in ["/api/status", "/paths.json", "/favicon.ico", "/Scan", "/../etc", "/a-b"] {
        assert!(!is_view(v), "{v}");
    }
}

/// "open folder" finds the file of every session, not only of those whose id is the whole name of it.
#[test]
fn a_session_is_shown_by_its_own_file() {
    let (h, out) = four_sessions("reveal");
    let file = |sid: &str| reveal_target(&out, &HashMap::from([("sid".to_string(), sid.to_string())])).map(|t| t.0);
    let at = |p: String| Some(h.path(&p).display().to_string());
    assert_eq!(file(&uuid(1)), at(format!(".claude/projects/-w/{}.jsonl", uuid(1))));
    assert_eq!(file("a0123456789abcdef"), at(format!(".claude/projects/-w/{}/subagents/agent-a0123456789abcdef.jsonl", uuid(1))));
    assert_eq!(file(&uuid(2)), at(format!(".codex/sessions/2026/12/01/rollout-2026-12-01T01-00-00-{}.jsonl", uuid(2))));
    for none in [uuid(3), String::new(), "../../etc/passwd".into()] {
        assert_eq!(file(&none), None, "{none}");
    }
}

#[test]
fn a_failure_is_told_by_its_cause() {
    let said = |f: fn()| super::said(&*std::panic::catch_unwind(f).unwrap_err()).unwrap();
    assert!(said(|| drop(std::fs::File::open("/no/such/file").unwrap())).starts_with("Os { code: 2, "));
    assert_eq!(said(|| panic!("month {} is damaged", "2026-07")), "month 2026-07 is damaged");
    assert_eq!(said(|| panic!("no room")), "no room");
}

#[test]
fn query_strings_decode() {
    let q = query("GET /api/export?sid=ab-1&title=neo%20oracle+x&months=2026-09%2C2026-10&bad=%zz HTTP/1.1");
    assert_eq!(q["sid"], "ab-1");
    assert_eq!(q["title"], "neo oracle x");
    assert_eq!(q["months"], "2026-09,2026-10");
    assert_eq!(q["bad"], "%zz");
    assert!(query("POST /api/run HTTP/1.1").is_empty());
}

fn q(k: &str, v: &str) -> HashMap<String, String> {
    HashMap::from([(k.to_string(), v.to_string())])
}

/// What the server answers to these bytes.
fn ask(request: &[u8]) -> String {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (s, _) = l.accept().unwrap();
    let ctx = Arc::new(Ctx { out: PathBuf::from("/no/such/index"), kind: vec![], job: Mutex::default() });
    let server = std::thread::spawn(move || handle(s, &ctx));
    c.write_all(request).unwrap();
    let _ = c.shutdown(std::net::Shutdown::Write);
    let mut answer = String::new();
    c.read_to_string(&mut answer).unwrap();
    server.join().unwrap();
    answer
}

#[test]
fn only_the_names_of_this_machine_and_of_its_user_are_answered() {
    let page = "http://127.0.0.1:8787";
    for yes in ["127.0.0.1", " 127.0.0.1:8787\r\n", "LocalHost:1", "localhost", "[::1]", "[::1]:8787", "m9.tail0000.ts.net", "M9.tail0000.TS.net:8443"] {
        assert!(is_ours(yes, page), "{yes}");
    }
    let foreign = ["", ":8787", "attacker.example", "attacker.example:8787", "127.0.0.1.attacker.example:8787", "localhost.attacker.example", "0.0.0.0:8787", "::1",
                   "ts.net.attacker.example", "ts.net"];
    for no in foreign {
        assert!(!is_ours(no, page) && !is_ours(no, ""), "{no}");
    }
    // the address that the user gave the page
    for page in ["https://Relic.home.example", "https://relic.home.example:8443/", "http://relic.home.example/x"] {
        assert!(is_ours("relic.home.example", page) && is_ours("relic.home.example:443", page) && !is_ours("home.example", page), "{page}");
    }
}

#[test]
fn a_request_that_names_another_host_is_refused() {
    let get = |host: &str| ask(format!("GET /api/status HTTP/1.1\r\n{host}\r\n").as_bytes());
    for ok in ["", "Host: 127.0.0.1:8787\r\n", "HOST: LOCALHOST\r\n"] {
        assert!(get(ok).starts_with("HTTP/1.1 200 "), "{ok}");
    }
    assert!(get("Host: attacker.example:8787\r\n").starts_with("HTTP/1.1 403 "));
}

/// The answer comes before the body does, and a client that sends all of it first still gets it.
#[test]
fn a_body_that_is_too_big_is_refused_unread() {
    let post = |path: &str, length: u64| format!("POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {length}\r\n\r\n").into_bytes();
    let over = (32 << 20) + 1;
    let mut all = post("/api/config", over);
    assert!(ask(&all).starts_with("HTTP/1.1 413 "));
    all.resize(all.len() + over as usize, b' ');
    assert!(ask(&all).starts_with("HTTP/1.1 413 "));
    // an export may be bigger, up to 2 GB; without the X-Relic header it is refused, and unread as well
    assert!(ask(&post("/api/save?name=x.csv", over)).starts_with("HTTP/1.1 403 "));
    assert!(ask(&post("/api/save?name=x.csv", (2 << 30) + 1)).starts_with("HTTP/1.1 413 "));
}

#[test]
fn exports_save_under_plain_names_only() {
    let h = Home::new("save-names");
    for bad in ["../x.csv", "x.sh", ".hidden.csv", "a/b.json", "x y.csv", "ก.csv"] {
        let mut body = (&b"a"[..]).take(1);
        assert!(save_export(&h.0, &q("name", bad), &mut body).is_err(), "{bad}");
        assert_eq!(body.limit(), 1, "{bad} is refused before its body is read");
    }
    assert!(save_export(&h.0, &q("name", "x.csv"), &mut (&b""[..]).take(0)).is_err(), "an empty body is refused");
    assert!(!h.0.exists(), "and none of them made anything");
}

#[test]
fn an_export_is_saved_whole_or_not_at_all() {
    let h = Home::new("save-whole");
    let there = || std::fs::read_dir(&h.0).unwrap().flatten().map(|e| (e.file_name().into_string().unwrap(), e.metadata().unwrap().len())).collect::<Vec<_>>();
    // more than the 32 MB at which it was cut before
    let p = save_export(&h.0, &q("name", "x.csv"), &mut std::io::repeat(b'a').take(33 << 20)).unwrap();
    assert_eq!(Path::new(&p), h.0.join("x.csv"));
    let whole = vec![("x.csv".to_string(), 33u64 << 20)];
    assert_eq!(there(), whole);
    // one that breaks off leaves nothing of itself, and the older file of its name as it was
    for name in ["x.csv", "y.json"] {
        assert!(save_export(&h.0, &q("name", name), &mut (&b"half of it"[..]).take(20)).is_err());
        assert_eq!(there(), whole, "{name}");
    }
}

#[test]
fn what_is_gone_from_the_disk_is_not_shown() {
    let (h, out) = four_sessions("reveal-gone");
    let at = |p: &str| reveal_target(&out, &q("path", &h.path(p).display().to_string())).map(|t| t.1);
    let file = format!(".codex/sessions/2026/12/01/rollout-2026-12-01T01-00-00-{}.jsonl", uuid(2));
    assert_eq!((at(&file), at(".codex"), at(".claude"), at(".claude/other")), (Some(true), Some(false), Some(false), None));
    std::fs::remove_dir_all(h.path(".codex")).unwrap();
    assert_eq!((at(&file), at(".codex"), at(".claude")), (None, None, Some(false)));
}

#[cfg(target_os = "macos")]
#[test]
fn a_folder_that_is_an_app_is_shown_and_never_started() {
    let h = Home::new("viewer");
    h.write("Tool.app/Contents/Info.plist", &[]);
    h.write("Tool.app/.hidden", &[]);
    std::fs::create_dir_all(h.path("Empty.app")).unwrap();
    let at = |p: &str| h.path(p).display().to_string();
    let args = |p: &str, file: bool| viewer(&at(p), file).get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>();
    for (p, file, shown) in [("Tool.app", false, "Tool.app/Contents"), ("Empty.app", false, "Empty.app"), ("Tool.app/.hidden", true, "Tool.app/.hidden")] {
        assert_eq!(args(p, file), ["-R".to_string(), at(shown)]);
    }
}
