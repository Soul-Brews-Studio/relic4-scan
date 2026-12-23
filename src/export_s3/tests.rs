use super::*;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

#[test]
fn sigv4_matches_the_aws_documentation_example() {
    // "Example: GET Object" in the S3 Signature Version 4 docs (examplebucket, Range header)
    let c = Creds { key: "AKIAIOSFODNN7EXAMPLE".into(), secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(), token: None };
    let hs = vec![
        ("host".to_string(), "examplebucket.s3.amazonaws.com".to_string()),
        ("range".to_string(), "bytes=0-9".to_string()),
        ("x-amz-content-sha256".to_string(), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_string()),
        ("x-amz-date".to_string(), "20130524T000000Z".to_string()),
    ];
    let a = sign(&c, "us-east-1", "GET", "/test.txt", &hs, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "20130524T000000Z");
    assert!(a.contains("SignedHeaders=host;range;x-amz-content-sha256;x-amz-date"), "{a}");
    assert!(a.ends_with("Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"), "{a}");
}

#[test]
fn plain_http_is_only_for_this_machine_and_the_tailnet() {
    for h in ["localhost:3900", "127.0.0.1:9000", "odin.follow-rankine.ts.net:3900", "100.111.101.21:3900"] {
        assert!(private_host(h), "{h}");
    }
    for h in ["s3.example.com", "203.0.113.5:3900", "100.200.1.1", "192.168.1.5:9000"] {
        assert!(!private_host(h), "{h}");
    }
    assert_eq!(uri_encode("a b/2026-09.parquet"), "a%20b/2026-09.parquet");
}

type Store = Arc<Mutex<BTreeMap<String, (Vec<u8>, String)>>>;

/// A tiny S3: HEAD, GET and PUT in memory, path-style; it checks that the body matches x-amz-content-sha256 and that every
/// request is signed (Authorization with the five signed headers a PUT carries). An object named "!GET /bucket/key" is no
/// object: such a request gets no answer at all as often as it holds bytes, then the status it holds, if any. An object without a
/// hash has no x-amz-meta-sha256.
fn fake_s3() -> (String, Store, std::thread::JoinHandle<()>, Arc<Mutex<bool>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", l.local_addr().unwrap());
    let store: Store = Arc::default();
    let stop = Arc::new(Mutex::new(false));
    let (s2, stop2) = (store.clone(), stop.clone());
    l.set_nonblocking(true).unwrap();
    let h = std::thread::spawn(move || loop {
        if *stop2.lock().unwrap() {
            break;
        }
        let Ok((mut c, _)) = l.accept() else {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        };
        c.set_nonblocking(false).unwrap();
        let mut r = BufReader::new(c.try_clone().unwrap());
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        let (method, path) = { let mut p = line.split_whitespace(); (p.next().unwrap_or("").to_string(), p.next().unwrap_or("").to_string()) };
        let mut hdr: BTreeMap<String, String> = BTreeMap::new();
        loop {
            let mut h = String::new();
            r.read_line(&mut h).unwrap();
            if h.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                hdr.insert(k.trim().to_lowercase(), v.trim().to_string());
            }
        }
        let auth = hdr.get("authorization").cloned().unwrap_or_default();
        let signed_ok = auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIATEST/") && auth.contains("/us-east-1/s3/aws4_request");
        let mut content = vec![];
        let (cut, fault) = s2.lock().unwrap().get_mut(&format!("!{method} {path}")).map(|x| (x.0.pop().is_some(), x.1.clone())).unwrap_or_default();
        if cut {
            continue;
        }
        let resp = if let Some(status) = Some(fault).filter(|f| !f.is_empty()).or((!signed_ok).then(|| "403".into())) {
            format!("HTTP/1.1 {status} No\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
        } else if method == "PUT" {
            let n: usize = hdr.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
            let mut body = vec![0u8; n];
            r.read_exact(&mut body).unwrap();
            let ok = sha256_hex(&body) == hdr["x-amz-content-sha256"] && auth.contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date;x-amz-meta-sha256");
            if ok {
                s2.lock().unwrap().insert(path.clone(), (body, hdr["x-amz-meta-sha256"].clone()));
                "HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string()
            } else {
                "HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string()
            }
        } else {
            match s2.lock().unwrap().get(&path) {
                Some((b, m)) => {
                    if method == "GET" {
                        content = b.clone();
                    }
                    let hash = if m.is_empty() { String::new() } else { format!("x-amz-meta-sha256: {m}\r\n") };
                    format!("HTTP/1.1 200 OK\r\n{hash}content-length: {}\r\nconnection: close\r\n\r\n", b.len())
                }
                None => "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string(),
            }
        };
        c.write_all(&[resp.as_bytes(), &content].concat()).unwrap();
    });
    (addr, store, h, stop)
}

fn index_with_two_closed_months(d: &Path) {
    use crate::parse::tests::lines;
    let src = d.join("s.jsonl");
    std::fs::write(&src, lines(2, 10)).unwrap();
    let job = crate::parse::Job { path: src.to_str().unwrap().to_string(), size: std::fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx: Default::default() };
    crate::parse::run(vec![job], &d.join("out"), "t@x", 2, false, false, None);
    crate::manifest::build_at(&d.join("out"), "2026-08"); // 2026-07 is closed, so it is sealed
}

pub(super) fn opts(d: &Path, addr: &str) -> Opts {
    Opts { out: d.join("out"), to: "s3://relic-test/p".into(), endpoint: Some(addr.into()), region: None, dry_run: false, overwrite: false, verify: false, insecure_http: false }
}

#[test]
fn export_sends_sealed_months_once_and_refuses_to_replace_a_changed_one() {
    let d = crate::parse::tests::tmp("export-s3");
    index_with_two_closed_months(&d);
    // SAFETY: only these tests set these variables, and with the same values
    unsafe {
        std::env::set_var("AWS_ACCESS_KEY_ID", "AKIATEST");
        std::env::set_var("AWS_SECRET_ACCESS_KEY", "secret");
    }
    let (addr, store, h, stop) = fake_s3();
    let o = opts(&d, &addr);
    // a dry run reads only
    let dry = run(&Opts { dry_run: true, ..opts(&d, &addr) }).unwrap();
    assert_eq!((dry.uploaded, store.lock().unwrap().len()), (0, 0));
    // first export: the sealed month, months.json, then the manifest
    let a = run(&o).unwrap();
    assert!(a.uploaded >= 3 && a.refused == 0, "{a:?}");
    let keys: Vec<String> = store.lock().unwrap().keys().cloned().collect();
    assert!(keys.contains(&"/relic-test/p/2026-07.parquet".to_string()), "{keys:?}");
    assert!(keys.contains(&"/relic-test/p/meta/months.json".to_string()) && keys.contains(&"/relic-test/p/export-manifest.json".to_string()), "{keys:?}");
    assert!(!keys.iter().any(|k| k.contains("undated") || k.contains("_state")), "only sealed months and the seals: {keys:?}");
    // the stored month is byte for byte the local file
    let local = std::fs::read(d.join("out").join("2026-07.parquet")).unwrap();
    assert_eq!(store.lock().unwrap()["/relic-test/p/2026-07.parquet"].0, local);
    // second export: nothing to send but the manifest's own timestamp
    let b = run(&o).unwrap();
    assert_eq!((b.uploaded <= 1, b.same >= 2, b.refused), (true, true, 0), "{b:?}");
    // verify agrees
    let v = run(&Opts { verify: true, ..opts(&d, &addr) }).unwrap();
    assert_eq!((v.differs, v.missing), (0, 0), "{v:?}");
    // a sealed month changes (it is sealed again): refused by default, replaced with --overwrite
    store.lock().unwrap().get_mut("/relic-test/p/2026-07.parquet").unwrap().1 = "0".repeat(64);
    let c = run(&o).unwrap();
    assert_eq!(c.refused, 1, "{c:?}");
    assert_eq!(run(&Opts { verify: true, ..opts(&d, &addr) }).unwrap().differs, 1);
    let e = run(&Opts { overwrite: true, ..opts(&d, &addr) }).unwrap();
    assert_eq!((e.refused, e.uploaded >= 1), (0, true), "{e:?}");
    // months.json changes with every scan: verify calls it outdated, not a difference, and says the months are fine
    let mj = d.join("out").join("meta").join("months.json");
    let mut t = std::fs::read_to_string(&mj).unwrap();
    t.push('\n');
    std::fs::write(&mj, t).unwrap();
    let w = run(&Opts { verify: true, ..opts(&d, &addr) }).unwrap();
    assert_eq!((w.outdated, w.differs, w.missing), (1, 0, 0), "{w:?}");
    // --list: the sealed month, with the size and hash the manifest recorded; nothing is listed or sent
    let before = store.lock().unwrap().len();
    let l = list::list(&opts(&d, &addr)).unwrap().0;
    let m = l.iter().find(|r| r.month == "2026-07").expect("the sealed month is listed");
    assert_eq!(m.stored.as_ref().map(|s| s.0), Some(local.len() as u64), "{l:?}");
    assert!(l.iter().all(|r| r.month != "undated") && list::table(&l).iter().any(|t| t.starts_with("2026-07")), "{l:?}");
    assert_eq!(store.lock().unwrap().len(), before);
    // an empty prefix says so
    let err = list::list(&Opts { to: "s3://relic-test/none".into(), ..opts(&d, &addr) }).unwrap_err();
    assert!(err.contains("nothing was exported"), "{err}");
    *stop.lock().unwrap() = true;
    h.join().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn plain_http_to_a_public_host_is_refused_before_anything_is_sent() {
    let d = crate::parse::tests::tmp("export-s3-guard");
    unsafe {
        std::env::set_var("AWS_ACCESS_KEY_ID", "AKIATEST");
        std::env::set_var("AWS_SECRET_ACCESS_KEY", "secret");
    }
    let e = run(&Opts { endpoint: Some("http://s3.example.com".into()), ..opts(&d, "x") }).unwrap_err();
    assert!(e.contains("plain http"), "{e}");
    let e = run(&Opts { to: "bucket/no-scheme".into(), ..opts(&d, "http://127.0.0.1:1") }).unwrap_err();
    assert!(e.contains("s3://"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// The two lists in the store say what the store holds. A month it keeps as it was, because it was refused or its file is gone
/// here, keeps its seal, size and hash there (#152).
#[test]
fn a_month_the_store_keeps_stays_in_both_lists_as_it_is_there() {
    let d = crate::parse::tests::tmp("export-s3-kept");
    unsafe {
        std::env::set_var("AWS_ACCESS_KEY_ID", "AKIATEST");
        std::env::set_var("AWS_SECRET_ACCESS_KEY", "secret");
    }
    let (src, out) = (d.join("s.jsonl"), d.join("out"));
    let index = |days: &[&str]| {
        let lines: String = days.iter().map(|t| format!(r#"{{"type":"user","sessionId":"s","timestamp":"2026-{t}T02:00:00.000Z","message":{{"role":"user","content":"{t}"}}}}"#) + "\n").collect();
        fs::write(&src, &lines).unwrap();
        let job = crate::parse::Job { path: src.to_str().unwrap().into(), size: lines.len() as u64, verdict: String::new(), ctx: Default::default() };
        crate::parse::run(vec![job], &out, "t@x", 2, false, false, None);
        crate::manifest::build_at(&out, "2026-09");
    };
    index(&["06-02", "07-02", "08-02"]);
    let (addr, store, h, stop) = fake_s3();
    let object = |month: &str| {
        let s = store.lock().unwrap();
        let (body, sha) = &s[&format!("/relic-test/p/{month}.parquet")];
        (body.len() as u64, sha.clone())
    };
    // what the store says of itself: month, rows, and size and hash of the object
    let says = || list::list(&opts(&d, &addr)).unwrap().0.into_iter().map(|r| (r.month, r.rows.unwrap(), r.stored)).collect::<Vec<_>>();
    assert_eq!(run(&opts(&d, &addr)).unwrap().refused, 0);
    let first = ["2026-06", "2026-07", "2026-08"].map(|m| (m.to_string(), 1, Some(object(m)))).to_vec();
    assert_eq!(says(), first);

    // here June's file is gone and July got two late rows; the store keeps both months as they were
    fs::remove_file(out.join("2026-06.parquet")).unwrap();
    index(&["07-02", "07-03", "07-04", "08-02"]);
    let dry = run(&Opts { dry_run: true, ..opts(&d, &addr) }).unwrap();
    assert_eq!((dry.refused, dry.uploaded, says()), (1, 0, first.clone()));
    for _ in 0..2 {
        let r = run(&opts(&d, &addr)).unwrap();
        assert_eq!((r.refused, says()), (1, first.clone()), "{r:?}");
    }

    // sent now: July is what it is here, June is still what it was
    assert_eq!(run(&Opts { overwrite: true, ..opts(&d, &addr) }).unwrap().refused, 0);
    assert_eq!(says(), [first[0].clone(), ("2026-07".into(), 3, Some(object("2026-07"))), first[2].clone()]);
    assert_eq!(object("2026-07").0, fs::metadata(out.join("2026-07.parquet")).unwrap().len());
    // an object that is gone from the store leaves the lists as well
    store.lock().unwrap().remove("/relic-test/p/2026-06.parquet");
    run(&opts(&d, &addr)).unwrap();
    assert_eq!(says().iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["2026-07", "2026-08"]);
    *stop.lock().unwrap() = true;
    h.join().unwrap();
    let _ = fs::remove_dir_all(&d);
}

/// An index of three closed months in `out`, sent once; then June's file goes away here, and July gets two late rows.
pub(super) struct Sent {
    pub(super) d: PathBuf,
    pub(super) addr: String,
    pub(super) store: Store,
    server: Option<std::thread::JoinHandle<()>>,
    stop: Arc<Mutex<bool>>,
}

impl Sent {
    pub(super) fn new(name: &str) -> Self {
        let d = crate::parse::tests::tmp(name);
        // SAFETY: only these tests set these variables, and with the same values
        unsafe {
            std::env::set_var("AWS_ACCESS_KEY_ID", "AKIATEST");
            std::env::set_var("AWS_SECRET_ACCESS_KEY", "secret");
        }
        let (addr, store, h, stop) = fake_s3();
        let s = Sent { d, addr, store, server: Some(h), stop };
        s.index(&["06-02", "07-02", "08-02"]);
        assert_eq!(s.export().unwrap().uploaded, 5);
        s
    }
    fn index(&self, days: &[&str]) {
        let src = self.d.join("s.jsonl");
        let lines: String = days.iter().map(|t| format!(r#"{{"type":"user","sessionId":"s","timestamp":"2026-{t}T02:00:00.000Z","message":{{"role":"user","content":"{t}"}}}}"#) + "\n").collect();
        fs::write(&src, &lines).unwrap();
        let job = crate::parse::Job { path: src.to_str().unwrap().into(), size: lines.len() as u64, verdict: String::new(), ctx: Default::default() };
        crate::parse::run(vec![job], &self.d.join("out"), "t@x", 2, false, false, None);
        crate::manifest::build_at(&self.d.join("out"), "2026-09");
    }
    pub(super) fn june_goes_and_july_grows(&self) {
        fs::remove_file(self.d.join("out/2026-06.parquet")).unwrap();
        self.index(&["07-02", "07-03", "07-04", "08-02"]);
    }
    pub(super) fn export(&self) -> Result<Summary, String> {
        run_with(&opts(&self.d, &self.addr), &mut |_| {})
    }
    pub(super) fn verify(&self) -> Summary {
        run_with(&Opts { verify: true, ..opts(&self.d, &self.addr) }, &mut |_| {}).unwrap()
    }
    /// What the store says it holds: month, rows of its seal, size and hash.
    pub(super) fn says(&self) -> Vec<(String, Option<u64>, Option<(u64, String)>)> {
        list::list(&opts(&self.d, &self.addr)).unwrap().0.into_iter().map(|r| (r.month, r.rows, r.stored)).collect()
    }
    pub(super) fn object(&self, month: &str) -> (u64, String) {
        let s = self.store.lock().unwrap();
        let (body, sha) = &s[&at(&format!("{month}.parquet"))];
        (body.len() as u64, sha.clone())
    }
    pub(super) fn json(&self, key: &str) -> serde_json::Value {
        serde_json::from_slice(&self.store.lock().unwrap()[&at(key)].0).unwrap()
    }
    pub(super) fn put(&self, key: &str, v: Option<&[u8]>) {
        let mut s = self.store.lock().unwrap();
        match v {
            Some(b) => s.insert(at(key), (b.to_vec(), sha256_hex(b))),
            None => s.remove(&at(key)),
        };
    }
    /// Answer such a request with this status from now on; None: as usual again.
    pub(super) fn answer(&self, method: &str, key: &str, status: Option<u16>) {
        let (k, mut s) = (format!("!{method} {}", at(key)), self.store.lock().unwrap());
        match status {
            Some(c) => s.insert(k, (vec![], c.to_string())),
            None => s.remove(&k),
        };
    }
}

pub(super) fn at(key: &str) -> String {
    format!("/relic-test/p/{key}")
}

impl Drop for Sent {
    fn drop(&mut self) {
        *self.stop.lock().unwrap() = true;
        self.server.take().unwrap().join().unwrap();
        let _ = fs::remove_dir_all(&self.d);
    }
}

#[test]
fn a_store_that_is_busy_or_keeps_its_lists_to_itself_loses_no_month() {
    let s = Sent::new("export-s3-busy");
    let first = s.says();
    s.june_goes_and_july_grows();
    // June is not here any more, so only the store can say whether it has it: "busy" is no "no"
    for status in [503, 500, 429, 403] {
        s.answer("HEAD", "2026-06.parquet", Some(status));
        let e = s.export().unwrap_err();
        assert!(e.contains(&format!("HTTP {status}")) && e.contains("try again") == (status != 403), "{e}");
        assert_eq!(s.says(), first);
    }
    s.answer("HEAD", "2026-06.parquet", None);
    let r = s.export().unwrap();
    assert_eq!((r.refused, r.closed, s.says()), (1, false, first.clone()));
    // the store asked right after an export has nothing older in it, whatever it keeps
    let v = s.verify();
    assert_eq!((v.differs, v.outdated, v.missing), (1, 0, 0), "{v:?}");
    // GET is refused: a new month still goes there, and the months here are listed
    for key in ["export-manifest.json", "meta/months.json"] {
        s.answer("GET", key, Some(403));
    }
    s.index(&["07-02", "07-03", "07-04", "08-02", "05-02"]);
    let r = s.export().unwrap();
    assert!(r.closed && r.refused == 1 && s.object("2026-05").0 > 0, "{r:?}");
    assert!(s.json("export-manifest.json")["objects"]["p/2026-05.parquet"].is_object());
    // of July the store has another file than the one here, and its own seal cannot be read: none is better than a wrong one
    let months: Vec<String> = s.json("meta/months.json")["months"].as_array().unwrap().iter().map(|m| m["month"].as_str().unwrap().into()).collect();
    assert_eq!(months, ["2026-05", "2026-08"]);
}

#[test]
fn the_lists_follow_the_object_when_they_were_wrong_or_lost() {
    let s = Sent::new("export-s3-wrong");
    let (first, june, july) = (s.says(), s.object("2026-06"), s.object("2026-07"));
    // as before #152: the lists speak of the files that were never sent
    s.june_goes_and_july_grows();
    let (mut seals, mut manifest) = (s.json("meta/months.json"), s.json("export-manifest.json"));
    let here: serde_json::Value = serde_json::from_slice(&fs::read(s.d.join("out/meta/months.json")).unwrap()).unwrap();
    seals["months"][1] = here["months"][0].clone();
    assert_eq!((seals["months"][1]["month"].as_str(), seals["months"][1]["rows"].as_u64()), (Some("2026-07"), Some(3)));
    for m in ["06", "07"] {
        manifest["objects"][format!("p/2026-{m}.parquet")] = serde_json::json!({"size": 1, "sha256": "of a file that was never sent"});
    }
    s.put("meta/months.json", Some(seals.to_string().as_bytes()));
    s.put("export-manifest.json", Some(manifest.to_string().as_bytes()));
    for _ in 0..2 {
        s.export().unwrap();
        assert_eq!(s.says(), [first[0].clone(), ("2026-07".into(), None, Some(july.clone())), first[2].clone()], "sizes and hashes of the objects, no seal of another file");
        assert!(list::table(&list::list(&opts(&s.d, &s.addr)).unwrap().0).iter().any(|l| l.split_whitespace().take(2).eq(["2026-07", "—"]) && l.contains("no seal")));
        assert_eq!(s.verify().outdated, 0);
    }
    // the manifest is lost or damaged: the seals still name June, and its object says the rest
    for bad in [None, Some(&b""[..]), Some(&b"[1]"[..]), Some(&b"{\"objects\": \xff\xfe"[..])] {
        s.put("export-manifest.json", bad);
        s.export().unwrap();
        assert_eq!(s.says()[0], first[0], "{bad:?}");
    }
    // the seals are lost: the lists keep both objects, and July gets no seal of the file here
    s.put("meta/months.json", None);
    s.export().unwrap();
    assert_eq!(s.says(), [("2026-06".into(), None, Some(june)), ("2026-07".into(), None, Some(july)), first[2].clone()]);
    // sent now, it has its seal
    run_with(&Opts { overwrite: true, ..opts(&s.d, &s.addr) }, &mut |_| {}).unwrap();
    assert_eq!(s.says()[1], ("2026-07".into(), Some(3), Some(s.object("2026-07"))));
}

/// A bucket copied without the objects' metadata has no hashes: every month is refused, and the manifest keeps what it knew.
#[test]
fn a_store_without_hashes_keeps_those_of_its_manifest() {
    let s = Sent::new("export-s3-nohash");
    let (first, before) = (s.says(), s.json("export-manifest.json"));
    s.store.lock().unwrap().iter_mut().filter(|(k, _)| k.ends_with(".parquet")).for_each(|(_, o)| o.1.clear());
    s.june_goes_and_july_grows();
    for _ in 0..2 {
        assert_eq!(s.export().unwrap().refused, 2);
        assert_eq!(s.says(), first);
        assert_eq!(s.json("export-manifest.json")["objects"]["p/2026-06.parquet"], before["objects"]["p/2026-06.parquet"]);
    }
    // an entry of another size is not of this object
    s.put("2026-06.parquet", Some(b"another file"));
    s.store.lock().unwrap().get_mut(&at("2026-06.parquet")).unwrap().1.clear();
    s.export().unwrap();
    assert_eq!(s.says()[0], ("2026-06".into(), None, Some((12, String::new()))));
}

/// A file that is not the one that was sealed does not go to the store, not even with --overwrite: the copy there may be the
/// last good one.
#[test]
fn a_month_that_is_not_as_it_was_sealed_is_not_sent() {
    let s = Sent::new("export-s3-changed");
    let (first, july, file) = (s.says(), s.object("2026-07"), s.d.join("out/2026-07.parquet"));
    let good = fs::read(&file).unwrap();
    let put = |b: &[u8]| {
        let _ = fs::remove_file(&file);
        fs::write(&file, b).unwrap();
    };
    let mut bad = good.clone();
    bad[4..good.len() / 2].fill(0xff);
    put(&bad);
    for overwrite in [false, true] {
        let r = run_with(&Opts { overwrite, ..opts(&s.d, &s.addr) }, &mut |_| {}).unwrap();
        assert_eq!((r.changed, r.refused, r.uploaded, s.says()), (1, 0, 0, first.clone()), "{r:?}");
    }
    let v = s.verify();
    assert_eq!((v.changed, v.differs, v.missing, v.outdated), (1, 0, 0, 0), "{v:?}");
    // the store does not have it: no list names it either
    s.put("2026-07.parquet", None);
    assert_eq!(s.export().unwrap().changed, 1);
    let months = || s.says().into_iter().map(|r| r.0).collect::<Vec<_>>();
    assert_eq!((months(), s.verify().changed), (vec!["2026-06".into(), "2026-08".into()], 1));
    // an index of an older version has no hash of it: then the file must be one that can be read
    let list = s.d.join("out/meta/months.json");
    let mut j: serde_json::Value = serde_json::from_slice(&fs::read(&list).unwrap()).unwrap();
    assert_eq!(j["months"][1]["file_hash"].take().as_str().map(str::len), Some(32));
    j["months"][1]["file_hash"] = "".into();
    fs::write(&list, j.to_string()).unwrap();
    assert_eq!((s.export().unwrap().changed, months().len()), (1, 2));
    put(&good);
    assert_eq!(s.export().unwrap().changed, 0);
    assert_eq!((s.object("2026-07"), s.says()), (july, first));
}

/// --verify compares the manifest with what the store holds: wrong, older or missing. An export puts it right.
#[test]
fn verify_sees_a_manifest_that_is_wrong_or_lost() {
    let s = Sent::new("export-s3-manifest");
    let good = s.json("export-manifest.json");
    assert_eq!(s.verify().same, 5);
    let (mut wrong, mut less) = (good.clone(), good.clone());
    wrong["objects"]["p/2026-06.parquet"]["sha256"] = "of another file".into();
    less["objects"].as_object_mut().unwrap().remove("p/2026-06.parquet");
    for (bad, says) in [(Some(wrong.to_string()), (1, 0, 0)), (Some("{".to_string()), (1, 0, 0)), (Some(less.to_string()), (0, 1, 0)), (None, (0, 0, 1))] {
        s.put("export-manifest.json", bad.as_deref().map(str::as_bytes));
        let v = s.verify();
        assert_eq!((v.same, (v.differs, v.outdated, v.missing)), (4, says), "{bad:?} {v:?}");
        assert_eq!(s.export().unwrap().uploaded, 1);
        assert_eq!((s.json("export-manifest.json"), s.verify().same), (good.clone(), 5));
    }
}

/// A copy that was moved to another prefix is the same copy, also when its objects lost their hashes on the way.
#[test]
fn a_copy_that_was_moved_is_known_in_its_new_place() {
    let s = Sent::new("export-s3-moved");
    let first = s.says();
    let moved: Vec<_> = std::mem::take(&mut *s.store.lock().unwrap()).into_iter().map(|(k, (b, _))| (k.replace("/p/", "/q/"), (b, String::new()))).collect();
    s.store.lock().unwrap().extend(moved);
    let q = || Opts { to: "s3://relic-test/q".into(), ..opts(&s.d, &s.addr) };
    let says = || list::list(&q()).unwrap().0.into_iter().map(|r| (r.month, r.rows, r.stored)).collect::<Vec<_>>();
    assert_eq!(says(), first);
    fs::remove_file(s.d.join("out/2026-06.parquet")).unwrap();
    for _ in 0..2 {
        assert_eq!(run_with(&q(), &mut |_| {}).unwrap().refused, 2, "without a hash there is no telling that it is the same file");
        assert_eq!(says(), first);
    }
}

/// An export that was cut off before the lists leaves a month there that no list names, and its file can go away here.
#[test]
fn a_month_that_no_list_names_is_found() {
    let s = Sent::new("export-s3-unnamed");
    let years = three_years(&crate::manifest::bangkok_month());
    let (name, month) = (format!("{}.parquet", years[34]), years[34].clone());
    s.put(&name, Some(b"last month"));
    // not named, so nothing is lost when the store has no answer now
    s.answer("HEAD", &name, Some(503));
    s.export().unwrap();
    assert_eq!(s.says().len(), 3);
    s.answer("HEAD", &name, None);
    assert_eq!(s.verify().outdated, 1);
    s.export().unwrap();
    assert!(s.says().contains(&(month, None, Some((10, sha256_hex(b"last month"))))), "{:?}", s.says());
    assert_eq!(s.verify().outdated, 0);
    let v = three_years("2026-02");
    assert_eq!((v.len(), v[0].as_str(), v[9].as_str(), v[10].as_str(), v[35].as_str()), (36, "2023-03", "2023-12", "2024-01", "2026-02"));
}

/// A run that ends while an export goes can seal a month again: the list says what the file that was sent holds.
#[test]
fn a_run_that_ends_during_an_export_leaves_the_seals_right() {
    let s = Sent::new("export-s3-during");
    let during = |month: &str, days: &[&str]| {
        let mut n = 0;
        run_with(&Opts { overwrite: true, ..opts(&s.d, &s.addr) }, &mut |i| if i.key.contains(month) {
            n += 1;
            s.index(days);
        }).unwrap();
        assert_eq!(n, 1);
        (s.says()[1].clone(), s.object("2026-07"))
    };
    // before July goes, and right after it
    let (july, object) = during("2026-06", &["06-02", "07-02", "07-03", "07-04", "08-02"]);
    assert_eq!(july, ("2026-07".into(), Some(3), Some(object.clone())));
    assert_eq!(during("2026-07", &["06-02", "07-02", "07-03", "07-04", "07-05", "08-02"]), (july, object));
    // the next one sends what the run made
    let r = run_with(&Opts { overwrite: true, ..opts(&s.d, &s.addr) }, &mut |_| {}).unwrap();
    assert_eq!((r.uploaded, s.says()[1].clone()), (3, ("2026-07".into(), Some(4), Some(s.object("2026-07")))));
}
