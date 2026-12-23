//! `relic-scan serve` / `up`, and the desktop app's window: OUT/meta/map.html on 127.0.0.1 only. One page, three views:
//!   /  /scan   Smart Scan: the files indexed, the index button        /banks  homes and repositories
//!   /scans    the scan log; Smart Scan also holds the contents sunburst (rows by kind, .jsonl kind, place)
//!   /health  checks computed from the index                            /map    the session star map
//!   /tree     homes -> repos -> sessions -> satellites
//!   /paths    every .jsonl the scan saw, by folder: indexed or not, and why (data: /paths.json)
//! and three endpoints for the page's "index" and "check changes" buttons:
//!   GET  /api/status   {"running", "job", "phase", "done", "total", "secs", "last_secs", "last_error", "runs", "ready", "check"}
//!   POST /api/run      starts an incremental run in this process (202), or 409 when a run or a check is going.
//!   POST /api/check    starts a dry run (202): scan and compare with the state, write nothing; the result is
//!                      "check" in the status (new, grown, rewritten, unchanged, gone, files, bytes, at) until a run.
//!   GET  /api/log?from=N  the server's output while a run or check goes (lines from N on, the next N, the live line)
//!   GET  /api/export?sid=…&months=…&fmt=md|jsonl  one session's rows as a download (Markdown or JSON lines)
//!   POST /api/run?only=…, /api/check?only=…  the same, over the files in that folder, or whose path holds that text
//!   POST /api/reveal?path=…|sid=…  show a .jsonl the scan saw (or a folder holding one) in Finder; other paths are
//!                      refused, and so is what is not there any more
//!   POST /api/stop     stop the run or check going on: it stops with nothing written, unless its merge has started
//!   GET  /api/config   the Settings (OUT/_config.json), the defaults, OUT and the version; POST saves (X-Relic)
//!   POST /api/pick     the desktop's folder picker (macOS choose folder); the chosen path, or 204 when cancelled
//!   POST /api/save?name=…  write the page's export (CSV/JSON body, up to 2 GB) to ~/Downloads and show it in Finder
//!   GET  /api/scans    the scan log (OUT/_scans.jsonl), newest first, without file lists
//!   GET  /api/scans/N  one entry with its file list (the files the run read, or a check would read, and gone ones)
//!                      Both POSTs need an `X-Relic: 1` header: a page on another site cannot send one without a CORS
//!                      preflight this server never answers, so only this page (or curl) can start them.
//! A request whose Host header names another machine gets 403: a web page can point a name of its own at 127.0.0.1. Names of the
//! tailnet and the one in RELIC_PAGE_URL pass, for a proxy that the user put in front.
//! Before the first run there is no map.html; every view then shows a welcome page with the same button.
//! The page is read from disk on every request, so a `relic-scan run` in another shell shows up on reload.

use std::io::{BufRead, BufReader, Read, Take, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use files::{pick_folder, reveal, reveal_target, save_export};

const WELCOME: &str = include_str!("welcome.html");

#[derive(Default)]
struct Job {
    running: bool,
    started: Option<Instant>,
    last_secs: Option<f64>,
    last_error: Option<String>,
    runs: u64,
    job: &'static str,                // "run" or "check": what is going, or went last
    check: Option<crate::Report>,     // the last check, until a run makes it stale
    stopped: bool,                    // the last run or check ended on Stop, with nothing written
}

struct Ctx {
    out: PathBuf,
    kind: Vec<String>,
    job: Mutex<Job>,
}

fn reply(mut s: TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                       body.len());
    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body));
}

fn json(s: TcpStream, status: &str, v: serde_json::Value) {
    reply(s, status, "application/json", v.to_string().as_bytes());
}

/// Say no to a request without its body. What still comes of that is read and dropped after the answer: a connection that is closed
/// over unread bytes is reset, and the client may never see the answer.
fn refuse(s: TcpStream, mut rest: Take<BufReader<TcpStream>>, status: &str, why: &str) {
    json(s, status, serde_json::json!({"error": why}));
    let _ = std::io::copy(&mut rest, &mut std::io::sink());
}

/// Does a Host header name this machine, or a way to it that its user made? A page on the web can point a host name of its own at
/// 127.0.0.1 (DNS rebinding); for the browser it is then of one origin with this server, and could read everything and send the
/// X-Relic header too. It cannot do that with a name of the tailnet (`tailscale serve` in front of this server), and `page`, the
/// address in RELIC_PAGE_URL, is the user's own word.
fn is_ours(host: &str, page: &str) -> bool {
    let name = |h: &str| {
        let h = h.trim().to_ascii_lowercase();
        h.rsplit_once(':').filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit())).map(|(name, _)| name.to_string()).unwrap_or(h)
    };
    let (host, page) = (name(host), name(page.rsplit("://").next().unwrap_or("").split('/').next().unwrap_or("")));
    matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]") || host.ends_with(".ts.net") || !host.is_empty() && host == page
}

fn status(c: &Ctx) -> serde_json::Value {
    let j = c.job.lock().unwrap();
    let phase = ["idle", "scan", "parse", "merge", "meta"][crate::PHASE.load(Relaxed).min(4) as usize];
    serde_json::json!({
        "running": j.running, "job": j.job, "stopping": j.running && crate::CANCEL.load(Relaxed), "stopped": !j.running && j.stopped,
        "phase": phase, "check": j.check,
        "walked": crate::scan::WALKED.load(Relaxed), "listed": crate::scan::LISTED.load(Relaxed),
        "done": crate::parse::DONE.load(Relaxed), "total": crate::parse::TOTAL.load(Relaxed),
        "secs": j.started.filter(|_| j.running).map(|t| t.elapsed().as_secs_f64()),
        "last_secs": j.last_secs, "last_error": j.last_error, "runs": j.runs,
        "ready": c.out.join("meta").join("map.html").exists(),
        "out": c.out.display().to_string(), "kind": c.kind,
    })
}

/// What the first thread that panicked said, since `keep_cause`. A run works in many threads, and what comes out of them is
/// only "a scoped thread panicked", not that the disk is full.
static CAUSE: Mutex<Option<String>> = Mutex::new(None);

fn said(panic: &(dyn std::any::Any + Send)) -> Option<String> {
    let s = panic.downcast_ref::<String>().map(|s| s.as_str()).or_else(|| panic.downcast_ref::<&str>().copied())?;
    // the page has room for a few words: the cause first
    Some(s.strip_prefix("called `Result::unwrap()` on an `Err` value: ").unwrap_or(s).to_string())
}

fn keep_cause() {
    static HOOK: std::sync::Once = std::sync::Once::new();
    *CAUSE.lock().unwrap() = None;
    HOOK.call_once(|| {
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |p| {
            if let Some(why) = said(p.payload()) && let Ok(mut cause) = CAUSE.lock() {
                cause.get_or_insert(why);
            }
            print(p);
        }));
    });
}

/// A path the page draws itself: "/", "/map.html", or one lower-case word ("/scan", "/disk", a view a newer page adds).
/// Serving the page for any such word keeps a newer page working with an older server.
fn is_view(p: &str) -> bool {
    p == "/" || p == "/map.html" || (p.len() > 1 && p[1..].bytes().all(|b| b.is_ascii_lowercase()))
}

/// The query string of a request line, %-decoded (`+` is a space).
fn query(line: &str) -> std::collections::HashMap<String, String> {
    let target = line.split_whitespace().nth(1).unwrap_or("");
    let q = target.split_once('?').map(|(_, q)| q).unwrap_or("").split('#').next().unwrap_or("");
    let dec = |s: &str| {
        let b = s.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'+' => out.push(b' '),
                b'%' if i + 2 < b.len() => match std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                },
                c => out.push(c),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    q.split('&').filter(|p| !p.is_empty()).map(|p| { let (k, v) = p.split_once('=').unwrap_or((p, "")); (dec(k), dec(v)) }).collect()
}

/// Start a run (or, with `dry`, a check that writes nothing) in a thread, over every file or only those that `only` asks for
/// (`crate::Only`); Err(message) when it cannot start.
fn start(c: &Arc<Ctx>, dry: bool, only: Option<String>) -> Result<(), String> {
    let mut j = c.job.lock().unwrap();
    if j.running {
        return Err(format!("a {} is already going", j.job));
    }
    // a check takes no lock: it only reads, so it may run beside a `relic-scan run` in another shell
    let lock = if dry { None } else { Some(crate::try_lock_out(&c.out)?) };
    crate::CANCEL.store(false, Relaxed); // here and not in the run: a Stop can come before its thread begins
    j.running = true;
    j.job = if dry { "check" } else { "run" };
    j.started = Some(Instant::now());
    j.last_error = None;
    drop(j);
    keep_cause();
    let c = c.clone();
    std::thread::spawn(move || {
        let args = crate::RunArgs {
            out: c.out.display().to_string(), roots: vec![], depth: 8, threads: 0, exclude: vec![], full: false, agent: None,
            jt_compat: false, only: only.into_iter().collect(), kind: c.kind.clone(), month: None, day: None, from: None, to: None, dry_run: dry,
        };
        // the run's own output (scan ticker, parse bar, summary card) goes to the page's output popup as well
        let cap = crate::tee::start();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::run_inner(args, lock, true)));
        if let Some(cap) = cap {
            crate::tee::stop(cap);
        }
        crate::PHASE.store(0, Relaxed);
        let mut j = c.job.lock().unwrap();
        j.running = false;
        j.stopped = matches!(&r, Ok(rep) if rep.stopped);
        crate::CANCEL.store(false, Relaxed);
        if !dry && !j.stopped {
            j.runs += 1;
            j.last_secs = j.started.map(|t| t.elapsed().as_secs_f64());
        }
        match &r {
            Ok(_) if j.stopped => {}
            Ok(rep) if dry => j.check = Some(rep.clone()),
            Ok(_) => j.check = None, // the index now holds what the check saw
            Err(_) => {}
        }
        if let Err(e) = r {
            j.last_error = CAUSE.lock().unwrap().take().or_else(|| said(&*e)).or(Some("the run panicked".into()));
        }
    });
    Ok(())
}

fn handle(s: TcpStream, c: &Arc<Ctx>) {
    // a client that never finishes its request must not hold a thread forever
    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let mut rd = BufReader::new(match s.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    });
    let mut line = String::new();
    if rd.read_line(&mut line).is_err() {
        return;
    }
    let (mut relic_header, mut foreign, mut length) = (false, false, 0u64);
    let mut h = String::new();
    while rd.read_line(&mut h).is_ok_and(|n| n > 2) {
        let low = h.to_ascii_lowercase();
        relic_header |= low.starts_with("x-relic:");
        if let Some(v) = low.strip_prefix("content-length:") {
            length = v.trim().parse().unwrap_or(0);
        }
        if let Some(v) = low.strip_prefix("host:") {
            foreign |= !is_ours(v, &crate::links::base());
        }
        h.clear();
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");
    let path = path.split(['?', '#']).next().unwrap_or("/");
    let mut rest = rd.take(length); // what is still to come of the body
    if foreign {
        return refuse(s, rest, "403 Forbidden", "this server answers to 127.0.0.1, localhost and names of the tailnet (*.ts.net) only; for a proxy with another name set RELIC_PAGE_URL to its address");
    }
    // an export to save may be big and goes straight into its file; any other body (the settings) is small and is read here
    let save = method == "POST" && path == "/api/save";
    let max: u64 = if save { 2 << 30 } else { 32 << 20 };
    if length > max {
        return refuse(s, rest, "413 Content Too Large", &format!("more than {} MB", max >> 20));
    }
    let mut body = vec![];
    if !save && (rest.read_to_end(&mut body).is_err() || rest.limit() > 0) {
        return;
    }
    let page = c.out.join("meta").join("map.html");
    match (method, path) {
        ("GET", p) if is_view(p) => match std::fs::read(&page) {
            Ok(b) => reply(s, "200 OK", "text/html; charset=utf-8", &b),
            Err(_) => reply(s, "200 OK", "text/html; charset=utf-8", WELCOME.replace("{OUT}", &c.out.display().to_string()).as_bytes()),
        },
        ("GET", "/paths.json" | "/vaults.json") => {
            let p = page.with_file_name(&path[1..]);
            match std::fs::read(&p) {
                Ok(b) => reply(s, "200 OK", "application/json", &b),
                Err(e) => reply(s, "404 Not Found", "text/plain", format!("{}: {e}\n", p.display()).as_bytes()),
            }
        }
        ("GET", "/api/status") => json(s, "200 OK", status(c)),
        ("GET", "/api/months") => json(s, "200 OK", crate::meta::months(&c.out)),
        // a vault note's text for the reader: /api/note?path=… (markdown inside a listed vault only)
        ("GET", "/api/note") => match query(&line).get("path").and_then(|p| crate::vault::note_text(&c.out, p)) {
            Some(t) => reply(s, "200 OK", "text/markdown; charset=utf-8", t.as_bytes()),
            None => reply(s, "404 Not Found", "text/plain", b"not a note in a listed vault\n"),
        },
        // one vault's notes: /vaults/<id>.json
        ("GET", p) if p.starts_with("/vaults/") && p.ends_with(".json") => match crate::vault::notes_file(&c.out, &p[8..p.len() - 5]).map(std::fs::read) {
            Some(Ok(b)) => reply(s, "200 OK", "application/json", &b),
            _ => reply(s, "404 Not Found", "text/plain", b"no such vault\n"),
        },
        ("GET", "/api/log") => {
            // /api/log?from=N: the output lines from N on, the next N, and the line being redrawn
            let from = line.split_whitespace().nth(1).and_then(|u| u.split_once("from=")).and_then(|(_, v)| v.split('&').next())
                .and_then(|v| v.parse().ok()).unwrap_or(0);
            let (lines, next, live) = crate::tee::since(from);
            let j = c.job.lock().unwrap();
            json(s, "200 OK", serde_json::json!({"lines": lines, "next": next, "live": live, "running": j.running, "job": j.job}))
        }
        ("GET", "/api/export") => {
            // /api/export?sid=…&months=2026-09,2026-10&fmt=md|jsonl&title=…: one session's rows, as a download
            let q = query(&line);
            let sid = q.get("sid").cloned().unwrap_or_default();
            let months: Vec<String> = q.get("months").map(|m| m.split(',').map(str::to_string).collect()).unwrap_or_default();
            let md = q.get("fmt").map(String::as_str) != Some("jsonl");
            if sid.is_empty() || sid.contains(['/', '\\', '"']) {
                return json(s, "400 Bad Request", serde_json::json!({"error": "needs a session id"}));
            }
            match crate::export::session(&c.out, &sid, &months) {
                Ok(rows) => {
                    let body = if md { crate::export::markdown(q.get("title").map(String::as_str).unwrap_or(&sid), &sid, &rows) } else { crate::export::jsonl(&rows) };
                    let (ctype, ext) = if md { ("text/markdown; charset=utf-8", "md") } else { ("application/x-ndjson", "jsonl") };
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Disposition: attachment; filename=\"{sid}.{ext}\"\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len());
                    let mut s = s;
                    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
                }
                Err(e) => json(s, "500 Internal Server Error", serde_json::json!({"error": e})),
            }
        }
        // the newest 500; the months that a run found changed come from the whole log: a check every 15 minutes fills 500 in five days
        ("GET", "/api/scans") => match crate::scanlog::read(&c.out) {
            Ok(all) => json(s, "200 OK", serde_json::json!({"changed": crate::scanlog::changed(&all, 30.0),
                                                            "entries": all.iter().rev().take(500).map(crate::scanlog::summary).collect::<Vec<_>>()})),
            Err(e) => json(s, "200 OK", serde_json::json!({"entries": [], "changed": [], "error": e})),
        },
        ("GET", p) if p.starts_with("/api/scans/") => {
            let i: Option<u64> = p["/api/scans/".len()..].parse().ok();
            match crate::scanlog::read(&c.out).unwrap_or_default().into_iter().find(|e| e["i"].as_u64() == i && i.is_some()) {
                Some(e) => json(s, "200 OK", e),
                None => json(s, "404 Not Found", serde_json::json!({"error": "no such scan"})),
            }
        }
        ("GET", "/api/ops") => json(s, "200 OK", crate::ops::snapshot(&c.out, true)),
        ("GET", "/api/s3") => json(s, "200 OK", crate::s3job::status(&c.out)),
        ("POST", "/api/s3/check" | "/api/s3/send") if !relic_header => json(s, "403 Forbidden", serde_json::json!({"error": "needs the X-Relic header"})),
        ("POST", "/api/s3/check" | "/api/s3/send") => match crate::s3job::start(&c.out, path == "/api/s3/check") {
            Ok(()) => json(s, "200 OK", serde_json::json!({"started": true})),
            Err(e) => json(s, "409 Conflict", serde_json::json!({"error": e})),
        },
        ("GET", "/api/config") => json(s, "200 OK", serde_json::json!({
            "config": crate::config::load(&c.out), "defaults": crate::config::Config::default(),
            "out": c.out.display().to_string(), "kind": c.kind, "version": env!("CARGO_PKG_VERSION"),
        })),
        ("POST", "/api/config") if !relic_header => json(s, "403 Forbidden", serde_json::json!({"error": "needs the X-Relic header"})),
        ("POST", "/api/config") => match serde_json::from_slice::<crate::config::Config>(&body).map_err(|e| e.to_string())
            .and_then(|cfg| crate::config::save(&c.out, cfg)) {
            Ok(cfg) => json(s, "200 OK", serde_json::json!({"config": cfg})),
            Err(e) => json(s, "400 Bad Request", serde_json::json!({"error": e})),
        },
        ("POST", "/api/save") if !relic_header => refuse(s, rest, "403 Forbidden", "needs the X-Relic header"),
        ("POST", "/api/save") => match save_export(Path::new(&crate::expand("~/Downloads")), &query(&line), &mut rest) {
            Ok(p) => {
                let _ = reveal(&p, true);
                json(s, "200 OK", serde_json::json!({"path": p}))
            }
            Err(e) => refuse(s, rest, "400 Bad Request", &e),
        },
        ("POST", "/api/pick") if !relic_header => json(s, "403 Forbidden", serde_json::json!({"error": "needs the X-Relic header"})),
        ("POST", "/api/pick") => match pick_folder() {
            Some(p) => json(s, "200 OK", serde_json::json!({"path": p})),
            None => json(s, "204 No Content", serde_json::json!({})),
        },
        ("POST", "/api/stop") if !relic_header => json(s, "403 Forbidden", serde_json::json!({"error": "needs the X-Relic header"})),
        ("POST", "/api/stop") => {
            // Stop: honoured during the walk and the parse; once the merge has started the run finishes
            let j = c.job.lock().unwrap();
            let (running, merging) = (j.running, crate::PHASE.load(Relaxed) >= 3);
            if running && !merging {
                crate::CANCEL.store(true, Relaxed);
            }
            drop(j);
            json(s, if running && !merging { "202 Accepted" } else { "409 Conflict" }, status(c))
        }
        ("POST", "/api/reveal") if !relic_header => json(s, "403 Forbidden", serde_json::json!({"error": "needs the X-Relic header"})),
        ("POST", "/api/reveal") => match reveal_target(&c.out, &query(&line)) {
            Some((p, file)) => match reveal(&p, file) {
                Ok(()) => json(s, "200 OK", serde_json::json!({"path": p})),
                Err(e) => json(s, "500 Internal Server Error", serde_json::json!({"error": e.to_string()})),
            },
            None => json(s, "404 Not Found", serde_json::json!({"error": "not a file or folder this index holds"})),
        },
        ("POST", "/api/run" | "/api/check") if !relic_header => json(s, "403 Forbidden", serde_json::json!({"error": "needs the X-Relic header"})),
        ("POST", "/api/run" | "/api/check") => match start(c, path == "/api/check", query(&line).remove("only").filter(|o| !o.is_empty())) {
            Ok(()) => json(s, "202 Accepted", status(c)),
            Err(e) => json(s, "409 Conflict", serde_json::json!({"error": e})),
        },
        (_, "/favicon.ico") => reply(s, "204 No Content", "text/plain", b""),
        _ => reply(s, "404 Not Found", "text/plain", b"not found: try /map, /tree or /paths\n"),
    }
}

/// Bind 127.0.0.1:port (0 = any free port), or exit with a message.
pub fn bind(port: u16) -> TcpListener {
    TcpListener::bind(("127.0.0.1", port)).unwrap_or_else(|e| {
        eprintln!("serve: 127.0.0.1:{port}: {e} (another server? try --port)");
        std::process::exit(1);
    })
}

/// Serve OUT on an already bound listener until the process ends. `kind` is what the index button runs with.
pub fn serve_on(l: TcpListener, out: &Path, kind: Vec<String>) {
    let c = Arc::new(Ctx { out: out.to_path_buf(), kind, job: Mutex::default() });
    // Settings > auto check: once a minute, start a check when none has started for that long and nothing is running
    {
        let c = c.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                let every = crate::config::load(&c.out).auto_check_min as u64;
                let busy = { let j = c.job.lock().unwrap(); if let Some(t) = j.started { last = last.max(t); } j.running };
                if every > 0 && !busy && last.elapsed().as_secs() >= every * 60 && start(&c, true, None).is_ok() {
                    last = Instant::now();
                }
            }
        });
    }
    for s in l.incoming().flatten() {
        let c = c.clone();
        std::thread::spawn(move || handle(s, &c));
    }
}

pub fn serve(out: &Path, port: u16, kind: Vec<String>) {
    let l = bind(port);
    let port = l.local_addr().map(|a| a.port()).unwrap_or(port);
    let ready = out.join("meta").join("map.html").exists();
    eprintln!("serve: http://127.0.0.1:{port}/map · /tree · /paths  ({}{})  ctrl-c to stop", out.display(),
              if ready { "" } else { ", not indexed yet: the page has an index button" });
    serve_on(l, out, kind);
}

mod files;
#[cfg(test)]
mod tests;
