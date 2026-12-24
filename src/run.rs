//! `relic-scan run`: scan, diff against OUT/_state.tsv, parse only what changed, merge the touched months, then
//! meta, map and the scan log. A dry run (`--dry-run`, the page's Check changes) stops after the diff.

use crate::*;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;

/// What a run found (and, unless it was a dry run, read): the diff between the disk and OUT/_state.tsv.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Report {
    pub dry_run: bool,
    pub new: u64,
    pub grown: u64,
    pub rewritten: u64,
    pub unchanged: u64,
    pub gone: u64,
    pub before_range: u64,
    /// files and bytes an index reads (for a dry run: would read)
    pub files: u64,
    pub bytes: u64,
    pub scan_secs: f64,
    pub secs: f64,
    /// unix seconds when it finished
    pub at: u64,
    /// folders the walk was refused (no permission)
    pub unreadable: u64,
    /// stopped on the page before anything was written
    pub stopped: bool,
    /// its line in OUT/_scans.jsonl (None when the log could not be written, e.g. a check of a folder not made yet)
    pub log: Option<usize>,
    /// the ledger's answers for new and rewritten paths (ledger.rs): copies not read, files read from a known version,
    /// files whose past changed
    pub copies: u64,
    pub resumed: u64,
    pub past_changed: u64,
    /// lines read that were not JSON (a torn write, bad UTF-8): skipped, the rest of their file is indexed
    pub bad_lines: u64,
    /// lines read whose record type the parser does not know, as "<agent> <type>" (drift.rs)
    pub unknown_types: std::collections::BTreeMap<String, u64>,
    /// months whose file is not the one that the last run left: gone, cut, or written by another program
    pub months_changed: Vec<crate::manifest::Changed>,
}


/// Runs `f` while a line on stderr shows the scan's live counters, so the walk never looks frozen.
fn with_ticker<T>(f: impl FnOnce() -> T) -> T {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let (t0, turns) = (std::time::Instant::now(), AtomicUsize::new(0));
    let r = ui::ticking(std::time::Duration::from_millis(200), || {
        let spin = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'][turns.fetch_add(1, Relaxed) % 10];
        ui::live(&format!("  {} {} ", ui::pink("scan"), ui::cyan(&spin.to_string())), 9,
                 &format!("{} entries walked · {} homes · {} .jsonl listed · {:.0}s", num(scan::WALKED.load(Relaxed)),
                          num(scan::HOMES.load(Relaxed)), num(scan::LISTED.load(Relaxed)), t0.elapsed().as_secs_f64()));
    }, f);
    if turns.into_inner() > 0 {
        ui::live("", 0, "");
        eprint!("\r");
    }
    r
}

pub fn run_cmd(a: RunArgs) {
    let _ = run_with(a, None);
}

/// What a run is doing now, for /api/status: 0 idle, 1 scan, 2 parse, 3 merge, 4 meta + map.
pub static PHASE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Set by the page's Stop button. The walk and the parse check it; a run that sees it before the merge stops with
/// nothing written (the next run reads the same bytes again). Once the merge starts the run finishes.
pub static CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `run` with the OUT lock already taken (the server takes it before it answers, so a busy OUT is a 409, not an exit).
/// A dry run takes no lock and writes nothing. `serving` makes a bad argument panic (the server reports it) instead of exit.
pub fn run_with(a: RunArgs, lock: Option<std::fs::File>) -> Report {
    let serving = lock.is_some();
    run_inner(a, lock, serving)
}

pub fn run_inner(a: RunArgs, lock: Option<std::fs::File>, serving: bool) -> Report {
    use std::sync::atomic::Ordering::Relaxed;
    // the server catches a panic and reports it; the CLI says why and exits
    let fail = |e: String| -> ! {
        if serving {
            panic!("{e}");
        }
        eprintln!("relic-scan: {e}");
        std::process::exit(1);
    };
    let (asked, out_path) = match (a.range(), a.out_dir()) {
        (Ok(g), Ok(o)) => (g, o),
        (Err(e), _) | (_, Err(e)) => fail(e),
    };
    let RunArgs { roots, depth, threads, exclude, full, agent, jt_compat, only, kind, dry_run, .. } = a;
    let out = out_path;
    let t0 = std::time::Instant::now();
    let outp = std::path::Path::new(&out);
    let lock = match lock {
        Some(l) => Some(l),
        None if dry_run => None,
        None => Some(lock_out(outp)),
    };
    // Another folder can stand at this path by the time this run writes, as when a new index takes the place of an old one: what it
    // has in hand is of the old one
    let holds = || lock.as_ref().map_or(Ok(()), |l| still_holds(l, outp));
    let range = range::Range::settle(outp, asked, !dry_run).unwrap_or_else(|e| fail(e));
    let out_flag = if out != out_dir(DEFAULT_OUT, &kind) { format!(" --out {}", tilde(&out)) } else { String::new() };
    if let Some(g) = &range {
        eprintln!("run: only rows from {} (Bangkok days) -> {}", g.human(), tilde(&out));
    }
    PHASE.store(1, Relaxed);
    for c in [&scan::WALKED, &scan::HOMES, &scan::LISTED, &parse::DONE, &parse::TOTAL] {
        c.store(0, Relaxed);
    }
    // the Settings page's choices, unless a flag says otherwise (--root replaces the roots, --exclude adds, --depth wins)
    let cfg = config::load(outp);
    let roots = if roots.is_empty() { cfg.roots.clone() } else { roots };
    let exclude: Vec<String> = exclude.into_iter().chain(cfg.exclude.iter().cloned()).collect();
    let depth = if depth == 8 { cfg.depth } else { depth };
    let given = agent.is_some();
    let agent = agent_for(outp, agent).unwrap_or_else(|e| fail(e));
    if !given && agent != default_agent() {
        eprintln!("run: the rows of this index are of {agent}, as this machine was called when it was made; new rows are too");
    }
    let (again, mut months_changed) = (crate::manifest::anew(outp), crate::manifest::check(outp, !dry_run).unwrap_or_else(|e| fail(e)));
    crate::manifest::say("run", &months_changed, again);
    for l in crate::manifest::still_lack(outp, &months_changed) {
        eprintln!("run: {l}; `relic-scan seals --verify{}` says what to do", crate::out_flag(outp));
    }
    if dry_run {
        crate::manifest::say_unread("run", outp);
    } else {
        crate::manifest::take(outp, "run", &months_changed, None, &holds).unwrap_or_else(|e| fail(format!("{e}. No row was read")));
    }
    let _ = scan::take_unreadable();
    let _ = scan::take_vaults();
    let known = sniff::Known::load(outp);
    let mut r = with_ticker(|| scan::run(&roots, depth, threads, &exclude, false, &known));
    if !dry_run && !CANCEL.load(Relaxed) {
        known.save(outp, &r.loose); // before --kind drops some of them
    }
    let unreadable = scan::take_unreadable();
    let vaults = scan::take_vaults();
    if !unreadable.is_empty() {
        eprintln!("run: {} folders could not be read (no permission); a transcript inside them is not seen", num(unreadable.len() as u64));
    }
    if !kind.is_empty() {
        r.files.retain(|f| kind.contains(&f.kind));
        r.loose.retain(|f| kind.contains(&f.agent));
    }
    let t_scan = t0.elapsed().as_secs_f64();
    if !dry_run {
        state::keep_unreadable(outp);
    }
    let mut st = state::load(outp);
    if !dry_run {
        ask_once(&mut st, threads);
    }
    let (mut new, mut grown, mut rewritten, mut unchanged) = (0u64, 0u64, 0u64, 0u64);
    let mut jobs = vec![];
    let (mut seen, asked) = (std::collections::HashSet::new(), only::Only::new(&only));
    let mut odd = 0u64;
    let mut early = 0u64;
    // listed by the walk but refused on open (macOS privacy, or another user's private folder): they could never be
    // read, so they are counted here, not as "new" on every run
    let mut unopenable: Vec<String> = vec![];
    let mut changes: Vec<scanlog::Change> = vec![];
    // files that begin with a version read before, and are read on from there
    let mut known: Vec<(String, ledger::Version)> = vec![];
    // the last state of files that are gone, or whose content is: their rows and their session stay (#146)
    let mut left: HashMap<String, state::FileState> = HashMap::new();
    for f in &r.files {
        if !asked.takes(&f.path) {
            continue;
        }
        if range.as_ref().is_some_and(|g| !g.may_hold(f.mtime)) {
            early += 1;
            continue;
        }
        if f.verdict == "not-transcript" {
            continue;
        }
        // _state.tsv is tab- and line-separated: such a path could not be saved, so it would be re-read every run
        if f.path.contains(['\t', '\n', '\r']) {
            odd += 1;
            continue;
        }
        seen.insert(f.path.clone());
        let mut status = "new";
        let start = match st.get_mut(&f.path) {
            None => {
                if full && sniff::sniff(&f.path).verdict == "not-transcript" {
                    continue;
                }
                if std::fs::File::open(&f.path).is_err() {
                    unopenable.push(f.path.clone());
                    continue;
                }
                new += 1;
                Some(parse::Ctx::default())
            }
            // unchanged first: same inode, same size -> no read at all (the prefix is checked only on growth).
            // st_dev is not compared: macOS gives the Data volume a new one after some reboots, which made every
            // file "rewritten" and re-read the whole store (issue #93). The path is the key; inode + prefix decide.
            Some(s) if s.ino == f.ino && f.size == s.ctx.offset => {
                s.size = f.size; // it could end in half a line when it was read, and that is gone
                unchanged += 1;
                None
            }
            // an archive is read whole
            Some(s) if s.ino != f.ino || f.size < s.ctx.offset || f.path.ends_with(".zst") || !s.is_start_of(&f.path) => {
                rewritten += 1;
                status = "rewritten";
                left.insert(f.path.clone(), s.clone());
                Some(parse::Ctx::default())
            }
            Some(s) => {
                grown += 1;
                status = "grown";
                // a copy that an older release recognised: its state has nothing of what its lines said
                if let Some(of) = s.copy_of.as_ref().filter(|_| !s.ctx.says()) {
                    known.push((f.path.clone(), ledger::Version::of(of, &s.ctx)));
                }
                Some(s.ctx.clone())
            }
        };
        if let Some(ctx) = start {
            changes.push((status, f.path.clone(), f.size, ctx.offset));
            jobs.push(parse::Job { path: f.path.clone(), size: f.size, verdict: f.verdict.clone(), ctx });
        }
    }
    // gone: known, and not on disk. Any other file this run did not meet is as it was: it looked at other roots or kinds, or
    // the file is excluded, before the range, or in a folder that is closed to it
    let other: HashSet<&str> = r.files.iter().filter(|f| f.verdict == "not-transcript").map(|f| f.path.as_str()).collect();
    let missed: Vec<String> = st.keys().filter(|k| !seen.contains(*k) && asked.takes(k)).cloned().collect();
    let (mut gone_paths, mut there): (Vec<String>, Vec<String>) = missed.into_iter().partition(|p| other.contains(p.as_str()) || state::is_gone(p));
    if !there.is_empty() {
        // a file met under another name has that one now (a folder whose name only changed its case still answers to the old one)
        let met: HashSet<(u64, u64)> = r.files.iter().filter(|f| seen.contains(&f.path)).map(|f| (f.dev, f.ino)).collect();
        gone_paths.extend(there.extract_if(.., |p| std::fs::metadata(p).is_ok_and(|m| met.contains(&(m.dev(), m.ino())))));
    }
    gone_paths.sort();
    let gone = gone_paths.len();
    for p in gone_paths {
        let s = st.remove(&p).expect("a file of the state");
        changes.push(("gone", p.clone(), 0, s.size));
        left.insert(p, s);
    }
    if !there.is_empty() && only.is_empty() && kind.is_empty() && range.is_none() {
        eprintln!("run: {} files of this index are on disk where this run did not look (another --root, --exclude, or a folder it may not read); \
                   they stay as they were read", num(there.len() as u64));
    }
    if early > 0 {
        eprintln!("run: skipped {} files last written before the range", num(early));
    }
    if odd > 0 {
        eprintln!("run: skipped {} files whose path holds a tab or a newline", num(odd));
    }
    if !unopenable.is_empty() {
        eprintln!("run: {} files could not be opened (no permission); they are listed in meta/unreadable.json", num(unopenable.len() as u64));
    }
    // the ledger: what each new or rewritten path is, wherever its lines were read before (ledger.rs)
    if !ledger::exists(outp) && !dry_run && !st.is_empty() {
        let tl = std::time::Instant::now();
        let n = ledger::seed(outp, &mut st, threads);
        eprintln!("ledger: seeded {} files from the state in {:.1}s -> {}/_ledger.tsv", num(n as u64), tl.elapsed().as_secs_f64(), out);
    }
    let mut copies: Vec<(String, ledger::Version)> = vec![];
    let (mut resumed, mut past_changed, mut never) = (0u64, 0u64, 0u64);
    // only a file read from its start is looked up; a run where files only grew does not open the ledger (#96)
    let fresh: Vec<String> = jobs.iter().filter(|j| j.ctx.offset == 0).map(|j| j.path.clone()).collect();
    if let Some(answers) = (!fresh.is_empty()).then(|| ledger::answer_all(outp, &fresh, threads)).flatten() {
        let answers: HashMap<String, ledger::Answer> = fresh.iter().cloned().zip(answers).collect();
        let at: HashMap<String, usize> = changes.iter().enumerate().map(|(i, c)| (c.1.clone(), i)).collect();
        jobs.retain_mut(|j| {
            let Some(a) = answers.get(&j.path) else { return true };
            let ci = at.get(&j.path).copied();
            match a {
                ledger::Answer::Same(v) => {
                    if let Some(i) = ci {
                        changes[i].0 = "copy";
                        changes[i].3 = j.size;
                    }
                    copies.push((j.path.clone(), v.clone()));
                    false
                }
                // an archive that holds more than was ever read of it is read whole: it cannot be opened in its middle
                ledger::Answer::Update(v) if !j.path.ends_with(".zst") => {
                    resumed += 1;
                    if let Some(i) = ci {
                        changes[i].0 = "resumed";
                        changes[i].3 = v.bytes;
                    }
                    j.ctx.offset = v.bytes;
                    known.push((j.path.clone(), v.clone()));
                    true
                }
                ledger::Answer::Update(_) => true,
                ledger::Answer::PastChanged => {
                    past_changed += 1;
                    if let Some(i) = ci {
                        changes[i].0 = "past-changed";
                    }
                    true
                }
                ledger::Answer::Never => {
                    never += 1;
                    true
                }
            }
        });
        eprintln!("ledger: {} copies (not read) · {} read from a known version · {} whose past changed · {} never seen",
                  num(copies.len() as u64), num(resumed), num(past_changed), num(never));
    }
    let bytes: u64 = jobs.iter().map(|j| j.size.saturating_sub(j.ctx.offset)).sum();
    eprintln!("run: scan {:.1}s · new {} · grown {} · rewritten {} · unchanged {} · gone {} · {:.2} GB to read",
              t_scan, num(new), num(grown), num(rewritten), num(unchanged), num(gone as u64), bytes as f64 / 1e9);
    let stopped = |r: Report| -> Report {
        eprintln!("run: stopped before writing anything; the next run reads the same bytes again");
        PHASE.store(0, Relaxed);
        Report { secs: t0.elapsed().as_secs_f64(), stopped: true, ..r }
    };
    if CANCEL.load(Relaxed) {
        return stopped(Report { dry_run, ..Default::default() });
    }
    let report = Report {
        dry_run, new, grown, rewritten, unchanged, gone: gone as u64, before_range: early, files: jobs.len() as u64, bytes,
        unreadable: unreadable.len() as u64, copies: copies.len() as u64, resumed, past_changed, months_changed: months_changed.clone(),
        scan_secs: t_scan, ..Default::default()
    };
    let range_label = range.as_ref().map(|g| g.label.clone());
    let (kind_l, only_l) = (kind.clone(), only.clone());
    // every run and every check leaves one line in OUT/_scans.jsonl, with the files it read (or would read)
    let finish = |mut r: Report, changes: Vec<scanlog::Change>, totals: Option<(i64, i64)>| {
        r.secs = t0.elapsed().as_secs_f64();
        r.at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let mut e = serde_json::to_value(&r).unwrap_or_default();
        if let Some(o) = e.as_object_mut() {
            o.remove("dry_run");
            o.remove("log");
            o.insert("job".into(), serde_json::json!(if r.dry_run { "check" } else { "index" }));
            o.insert("range".into(), serde_json::json!(range_label));
            o.insert("kind".into(), serde_json::json!(kind_l));
            o.insert("only".into(), serde_json::json!(only_l));
            if let Some((rows, sessions)) = totals {
                o.insert("rows".into(), serde_json::json!(rows));
                o.insert("sessions".into(), serde_json::json!(sessions));
            }
        }
        r.log = scanlog::append(outp, e, changes);
        PHASE.store(0, Relaxed);
        r
    };
    if dry_run {
        let what = if jobs.is_empty() { "nothing to read: the index is up to date".to_string() }
            else { format!("an index would read {} files, {:.2} GB", num(jobs.len() as u64), bytes as f64 / 1e9) };
        eprintln!("{}", ui::card(&ui::logo(), &[
            format!("{} · {}", ui::bold("dry run"), what),
            format!("new {} · grown {} · rewritten {} · unchanged {} · gone {}", num(new), num(grown), num(rewritten), num(unchanged), num(gone as u64)),
            ui::dim(&format!("scan {:.1}s · nothing written", t_scan)),
            format!("{} {}{}", ui::dim("→"), tilde(&out), range.as_ref().map(|g| ui::dim(&format!(" · only {}", g.human()))).unwrap_or_default()),
        ]));
        return finish(report, changes, None);
    }
    // where a known version goes on, or stands for the file: with all its lines said of the session
    let resumes = known.len();
    known.extend(copies.iter().cloned());
    // (a state in _gone.tsv may be a part, what a carry found that no other state says)
    let mut ctxs = ledger::resume(&known, |p| left.get(p).into_iter().chain(st.get(p)).collect(), threads);
    let copied = ctxs.split_off(resumes);
    let mut ctxs: HashMap<&String, parse::Ctx> = known.iter().map(|x| &x.0).zip(ctxs).collect();
    for j in jobs.iter_mut() {
        if let Some(c) = ctxs.remove(&j.path) {
            j.ctx = c;
        }
    }
    // a file that still begins with all it held has lost nothing: a sync that puts a new file in place of the old one
    for (p, v) in &known {
        if left.get(p).is_some_and(|s| v.is_of(s)) {
            left.remove(p);
        }
    }
    let sizes: std::collections::HashMap<String, (u64, u64, u64)> =
        r.files.iter().map(|f| (f.path.clone(), (f.dev, f.ino, f.size))).collect();
    let not_yet = |e: String| -> ! { fail(format!("{e}. The state is as it was: the next run reads the same lines again")) };
    let still = || holds().unwrap_or_else(|e| not_yet(e));
    still();
    PHASE.store(2, Relaxed);
    let parse::Parsed { ctx: done, bad_lines, unknown_types } = if jobs.is_empty() { Default::default() } else { parse::run_counted(jobs, outp, &agent, threads, jt_compat, false, range.as_ref()) };
    if CANCEL.load(Relaxed) && PHASE.load(Relaxed) == 2 {
        return stopped(report); // parse::run stopped before its merge: OUT and the state are as they were
    }
    if !unknown_types.is_empty() {
        eprintln!("run: {}", drift::say(&unknown_types));
    }
    // the list of the months is first, then the ledger, and last the state, which says what no run reads again
    still();
    months_changed.extend(crate::manifest::placed(outp, "run", again, &holds).unwrap_or_else(|e| not_yet(e)));
    let report = Report { bad_lines, unknown_types, months_changed, ..report };
    let mut read: Vec<(ledger::Version, &str)> = Vec::with_capacity(done.len() + copies.len());
    for (p, c) in done {
        read.push((ledger::Version::of(&p, &c), "read"));
        // a copy with a last line that is not whole yet is asked each time, and stays the copy it was
        let of = st.get(&p).filter(|s| (s.ctx.lines, s.ctx.chain) == (c.lines, c.chain)).and_then(|s| s.copy_of.clone());
        let s = state::FileState::of(&p, sizes.get(&p).copied().unwrap_or_default(), c, of);
        st.insert(p, s);
    }
    // a copy the ledger recognised: its state is the version it matched; its rows are that file's
    for ((p, v), mut c) in copies.iter().zip(copied) {
        let file = sizes.get(p).copied().unwrap_or_default();
        if p.ends_with(".zst") {
            c.offset = file.2; // as after reading it: what is compared with the file is its size on disk
        }
        read.push((ledger::Version { path: p.clone(), ..v.clone() }, "copy"));
        st.insert(p.clone(), state::FileState::of(p, file, c, (v.path != *p).then(|| v.path.clone())));
    }
    still();
    ledger::append(outp, &read).unwrap_or_else(|e| not_yet(e));
    state::keep_gone(outp, left.into_iter().map(|(p, s)| (p, vec![s])).collect(), &st, state::then); // before the state forgets them
    still();
    state::save(outp, &st);
    crate::manifest::settled(outp);
    // all that this run read is in the index now; what comes is made of it
    let still = || holds().unwrap_or_else(|e| fail(format!("{e}. All that this run read is in it, wherever it is now, and its next run makes the tables")));
    still();
    let t_parse = t0.elapsed().as_secs_f64() - t_scan;
    let t1 = std::time::Instant::now();
    PHASE.store(4, Relaxed);
    // the folders the walk was refused, for Health (the list may be long: the page shows the first ones)
    let _ = make_dir(outp, "meta");
    let _ = std::fs::write(outp.join("meta").join("unreadable.json"),
                           serde_json::json!({"count": unreadable.len(), "folders": unreadable.iter().take(500).collect::<Vec<_>>(),
                                              "files": unopenable.len(), "file_list": unopenable.iter().take(500).collect::<Vec<_>>()}).to_string());
    meta::jsonl(outp, &r, &st);
    // every ψ vault and its notes, as plain JSON (meta/vaults.json)
    let tv = std::time::Instant::now();
    let vs = crate::vault::index(vaults, outp, threads);
    still();
    eprintln!("vaults: {} ψ vaults · {} notes · {:.1} GB (+ {} worktree {}) in {:.1}s -> {}/meta/vaults.json", num(vs.vaults as u64),
              num(vs.notes), vs.bytes as f64 / 1e9, num(vs.worktrees as u64), if vs.worktrees == 1 { "copy" } else { "copies" },
              tv.elapsed().as_secs_f64(), out);
    let m = meta::build(outp, &agent, &st, threads);
    let t_meta = t1.elapsed().as_secs_f64();
    let t2 = std::time::Instant::now();
    still();
    map::build(outp, &agent);
    still();
    let t_map = t2.elapsed().as_secs_f64();
    eprintln!("run: done in {:.1}s · state {} files -> {}/_state.tsv", t0.elapsed().as_secs_f64(), num(st.len() as u64), out);
    let kind_flag = if !out_flag.is_empty() { out_flag } else { kind.iter().map(|k| format!(" --kind {k}")).collect() };
    let s = |x: f64| format!("{x:.1}s");
    eprintln!("{}", ui::card(&ui::logo(), &[
        format!("{} sessions · {} rows · {} files · {:.1} GB read", ui::bold(&num(m.sessions as u64)), ui::bold(&num(m.rows as u64)), num(m.files as u64),
                bytes as f64 / 1e9),
        format!("new {} · grown {} · rewritten {} · unchanged {}", num(new), num(grown), num(rewritten), num(unchanged)),
        ui::dim(&format!("scan {} · parse+merge {} · meta {} · map {} · total {}", s(t_scan), s(t_parse), s(t_meta), s(t_map),
                         s(t0.elapsed().as_secs_f64()))),
        format!("{} {}{}", ui::dim("→"), tilde(&out), range.as_ref().map(|g| ui::dim(&format!(" · only {}", g.human()))).unwrap_or_default()),
        format!("{} relic-scan serve{kind_flag}   {} relic-scan tui{kind_flag}", ui::pink("▸"), ui::pink("▸")),
    ]));
    finish(report, changes, Some((m.rows, m.sessions)))
}

/// What the state of a file says of its session can be wrong when an older version left it: a file that was put back, moved or
/// replaced had lost what its lines before that said (title, first folder, branch, version), and before #106 the version of omp
/// was the number of its file format. The files of such states (they have no tail_hash) are asked once, as far as they were read;
/// one that has changed is read again anyway, and one that cannot be opened waits.
fn ask_once(st: &mut HashMap<String, state::FileState>, threads: usize) {
    let old: Vec<String> = st.iter().filter(|(_, s)| s.ctx.lines > 0 && s.tail_hash.is_none()).map(|(p, _)| p.clone()).collect();
    let t = std::time::Instant::now();
    let said = ledger::each_path(&old, threads, |_, p| {
        let s = &st[p];
        let said = s.is_start_of(p).then(|| parse::told(p, s.ctx.lines)).flatten()?;
        Some(state::FileState::of(p, (s.dev, s.ino, s.size), s.ctx.clone().saying(said), s.copy_of.clone()))
    });
    let n = said.iter().flatten().count();
    old.into_iter().zip(said).for_each(|(p, s)| { s.and_then(|s| st.insert(p, s)); });
    if n > 0 {
        eprintln!("run: this index is of an older version: its {} files were asked again what they say of their session, once, in {:.1}s",
                  num(n as u64), t.elapsed().as_secs_f64());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn args(root: &std::path::Path, out: &std::path::Path, dry_run: bool) -> RunArgs {
        RunArgs {
            out: out.display().to_string(), roots: vec![root.display().to_string()], depth: 8, threads: 2, exclude: vec![], full: false,
            agent: Some("t@x".into()), jt_compat: false, only: vec![], kind: vec![], month: None, day: None, from: None, to: None, dry_run,
        }
    }

    #[test]
    fn a_dry_run_reports_the_diff_and_writes_nothing() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-dry", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (root, out) = (d.join("root"), d.join("out"));
        let proj = root.join(".claude/projects/-tmp-x");
        std::fs::create_dir_all(&proj).unwrap();
        let f = proj.join("0b867d73-405b-4b03-8c46-aee7648f1bd7.jsonl");
        let line = r#"{"type":"user","sessionId":"s1","timestamp":"2026-07-01T00:00:00.000Z","message":{"role":"user","content":"hello"}}"#;
        std::fs::write(&f, format!("{line}\n")).unwrap();

        let r = run_inner(args(&root, &out, true), None, false);
        assert_eq!((r.new, r.files, r.unchanged), (1, 1, 0));
        assert!(r.dry_run && r.bytes > 0);
        assert!(!out.join("_state.tsv").exists() && !out.join(".lock").exists() && !out.join("meta/sniff.tsv").exists(), "a dry run writes nothing");

        let r = run_inner(args(&root, &out, false), None, false);
        assert_eq!((r.new, r.dry_run), (1, false));
        assert!(out.join("_state.tsv").exists());

        let r = run_inner(args(&root, &out, true), None, false);
        assert_eq!((r.new, r.grown, r.unchanged, r.files, r.bytes), (0, 0, 1, 0, 0));

        let more = format!("{}\n", line.replace("hello", "again"));
        std::fs::OpenOptions::new().append(true).open(&f).unwrap().write_all(more.as_bytes()).unwrap();
        let r = run_inner(args(&root, &out, true), None, false);
        assert_eq!((r.grown, r.files, r.bytes), (1, 1, more.len() as u64), "a check sees exactly the appended bytes");
        // the log: the index and the two checks after it (the first check had no folder to write into)
        let log = scanlog::read(&out).unwrap();
        assert_eq!(log.iter().map(|e| e["job"].as_str().unwrap()).collect::<Vec<_>>(), ["index", "check", "check"]);
        assert_eq!(log[0]["diff"][0][0], "new");
        assert_eq!(log[2]["diff"], serde_json::json!([["grown", f.display().to_string(), std::fs::metadata(&f).unwrap().len(),
                                                       std::fs::metadata(&f).unwrap().len() - more.len() as u64]]));
        assert!(log[0]["rows"].as_i64().unwrap() > 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// macOS changes a host name by itself when another machine on the network has it. An index keeps the name it was made
    /// with: a run under another one stopped in the merge, and counted no row of the months it did not touch (#148).
    #[test]
    fn an_index_keeps_the_machine_name_it_was_made_with() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-name", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (root, out, other) = (d.join("root"), d.join("out"), d.join("other"));
        let proj = root.join(".claude/projects/-tmp-x");
        std::fs::create_dir_all(&proj).unwrap();
        let f = proj.join("0b867d73-405b-4b03-8c46-aee7648f1bd7.jsonl");
        let say = |day: &str, w: &str| {
            let line = format!(r#"{{"type":"user","sessionId":"s1","timestamp":"{day}T02:00:00.000Z","message":{{"role":"user","content":"{w}"}}}}"#) + "\n";
            std::fs::OpenOptions::new().create(true).append(true).open(&f).unwrap().write_all(line.as_bytes()).unwrap();
        };
        // the rows of the session table after a run, and the names in the months
        let run = |out: &std::path::Path, agent: Option<&str>| {
            run_inner(RunArgs { agent: agent.map(str::to_string), ..args(&root, out, false) }, None, false);
            let rows = scanlog::read(out).unwrap().last().unwrap()["rows"].as_i64().unwrap();
            let names: Vec<Vec<String>> = ["2026-07", "2026-08"].iter().filter(|m| out.join(format!("{m}.parquet")).exists())
                .map(|m| parse::tests::names(&out.join(format!("{m}.parquet")))).collect();
            (rows, names)
        };
        let t = || vec!["t@x".to_string()];
        say("2026-07-01", "one");
        assert_eq!(run(&out, Some("t@x")), (1, vec![t()]));
        say("2026-07-02", "two");
        say("2026-08-01", "three");
        assert_ne!(default_agent(), "t@x");
        assert_eq!(run(&out, None), (3, vec![t(), t()]), "one old row, one new row in its month, one in a new month");

        // a month that a run before #148 wrote under the name of that day: its rows count, and get the name with the next new one
        run(&other, Some("t@y"));
        let august = "2026-08.parquet";
        std::fs::remove_file(out.join(august)).unwrap();
        std::fs::copy(other.join(august), out.join(august)).unwrap();
        say("2026-07-03", "four");
        assert_eq!(run(&out, None), (4, vec![t(), vec!["t@y".to_string()]]));
        say("2026-08-02", "five");
        assert_eq!(run(&out, None), (5, vec![t(), t()]));

        // a month from before all others, written while the machine had another name: the index is still what most months say,
        // and does not refuse the name it was made with
        let (june, july) = ("2026-06.parquet", "2026-07.parquet");
        std::fs::copy(other.join(august), out.join(june)).unwrap();
        assert_eq!(agent_for(&out, None).as_deref(), Ok("t@x"));
        assert_eq!(agent_for(&out, Some("t@y".into())).as_deref(), Ok("t@y"));
        std::fs::remove_file(out.join(june)).unwrap();
        // a month without names, as another tool may write one, says nothing
        let b = parse::merge::month_reader(&out.join(july)).build().unwrap().next().unwrap().unwrap();
        let bare = b.project(&(0..b.num_columns()).filter(|&i| b.schema().field(i).name() != "machines").collect::<Vec<_>>()).unwrap();
        let mut w = parquet::arrow::ArrowWriter::try_new(std::fs::File::create(d.join(july)).unwrap(), bare.schema(), None).unwrap();
        w.write(&bare).unwrap();
        w.close().unwrap();
        assert_eq!(agent_for(&d, None), Ok(default_agent()));
        std::fs::remove_file(d.join(july)).unwrap();

        assert_eq!(agent_for(&out, Some("t@x".into())).as_deref(), Ok("t@x"));
        assert!(agent_for(&out, Some("t@y".into())).is_err(), "two machines in one index");
        assert_eq!(agent_for(&d, Some("t@y".into())).as_deref(), Ok("t@y"), "a new one takes the name it is given");
        assert_eq!(agent_for(&d, None), Ok(default_agent()));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Another folder is put at the path of the index while a run is at work, as when a new one takes its place: the state of the old
    /// one must not come into it.
    #[test]
    fn a_run_does_not_write_its_state_into_another_index() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-swapped", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (root, out) = (d.join("root"), d.join("out"));
        std::fs::create_dir_all(root.join(".claude/projects/-w")).unwrap();
        let line = r#"{"type":"user","sessionId":"s1","timestamp":"2026-07-01T00:00:00.000Z","message":{"role":"user","content":"hello"}}"#;
        let write = |body: String| std::fs::write(root.join(".claude/projects/-w/0b867d73-405b-4b03-8c46-aee7648f1bd7.jsonl"), body).unwrap();
        write(format!("{line}\n"));
        run_inner(args(&root, &out, false), None, false);
        write(format!("{line}\n{}\n", line.replace("hello", "again")));
        let state = || std::fs::read(out.join("_state.tsv")).unwrap();
        let (before, held) = (state(), try_lock_out(&out).unwrap());
        std::fs::remove_file(out.join(".lock")).unwrap(); // the lock of another folder is another file
        std::fs::write(out.join(".lock"), "").unwrap();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_inner(args(&root, &out, false), Some(held), true)));
        let why = *r.unwrap_err().downcast::<String>().unwrap();
        assert!(why.contains("is not the folder any more that this run began with") && state() == before, "{why}");
        assert_eq!(run_inner(args(&root, &out, false), None, false).grown, 1);
        assert_ne!(state(), before);
        // one that was moved away is not made anew, or the index that takes its place would land inside it
        assert!((0..2).all(|_| make_dir(&out, "meta/cache").is_ok()) && out.join("meta/cache").is_dir());
        assert!(make_dir(&d.join("away"), "meta/cache").is_err() && !d.join("away").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The rows, the state and the ledger name their files whole, from whatever folder the run was started.
    #[test]
    fn a_relative_root_is_made_whole() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-relative-root", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let out = d.join("out");
        std::fs::create_dir_all(d.join("root/.claude/projects/-w")).unwrap();
        let line = r#"{"type":"user","sessionId":"s1","timestamp":"2026-07-01T00:00:00.000Z","message":{"role":"user","content":"hello"}}"#;
        std::fs::write(d.join("root/.claude/projects/-w/0b867d73-405b-4b03-8c46-aee7648f1bd7.jsonl"), format!("{line}\n")).unwrap();
        let up: String = std::env::current_dir().unwrap().components().skip(1).map(|_| "../").collect();
        let root = std::path::PathBuf::from(format!("{up}{}", d.join("root").display().to_string().trim_start_matches('/')));
        assert!(root.is_relative() && root.is_dir());
        run_inner(args(&root, &out, false), None, false);
        assert!(state::load(&out).keys().all(|p| p.starts_with('/')) && state::load(&out).len() == 1);
        assert!(parse::tests::names(&out.join("2026-07.parquet")) == ["t@x"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A run where files only grew still appends to the ledger; a missing ledger is seeded by a run, never by a check (#96).
    #[test]
    fn the_ledger_is_kept_when_nothing_is_looked_up() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-lazy", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (root, out) = (d.join("root"), d.join("out"));
        let proj = root.join(".claude/projects/-tmp-x");
        std::fs::create_dir_all(&proj).unwrap();
        let f = proj.join("0b867d73-405b-4b03-8c46-aee7648f1bd7.jsonl");
        let line = |w: &str| format!(r#"{{"type":"user","sessionId":"s1","timestamp":"2026-07-01T00:00:00.000Z","message":{{"role":"user","content":"{w}"}}}}"#) + "\n";
        let grow = |w: &str| std::fs::OpenOptions::new().create(true).append(true).open(&f).unwrap().write_all(line(w).as_bytes()).unwrap();
        let hows = || -> Vec<String> {
            std::fs::read_to_string(ledger::path(&out)).unwrap().lines().skip(1).map(|l| l.rsplit('\t').next().unwrap().to_string()).collect()
        };
        grow("one");
        run_inner(args(&root, &out, false), None, false);
        grow("two");
        assert_eq!(run_inner(args(&root, &out, false), None, false).grown, 1);
        assert_eq!(hows(), ["read", "read"]);
        assert_eq!(ledger::load(&out, None).unwrap().by_first.values().map(|v| v.len()).collect::<Vec<_>>(), [2]);

        // an index from before the ledger: its state has no chains
        std::fs::remove_file(ledger::path(&out)).unwrap();
        let mut st = state::load(&out);
        st.values_mut().for_each(|s| s.ctx.chain = Default::default());
        state::save(&out, &st);
        run_inner(args(&root, &out, true), None, false);
        assert!(!ledger::exists(&out), "a check does not seed");
        run_inner(args(&root, &out, false), None, false);
        assert_eq!(hows(), ["seed"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A state from before #106 says "3" for an omp session: the next run puts omp's own version there without a new row (#106).
    #[test]
    fn a_format_number_kept_as_the_version_is_replaced_once() {
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-version", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (root, out) = (d.join("root"), d.join("out"));
        let dir = root.join(".omp/agent/sessions/-tmp-x");
        std::fs::create_dir_all(&dir).unwrap();
        let session = r#"{"type":"session","version":3,"id":"s1","timestamp":"2026-07-01T00:00:00.000Z","cwd":"/tmp/x"}"#;
        let line = |w: &str, more: &str| format!(r#"{{"type":"message","timestamp":"2026-07-01T00:00:01.000Z","message":{{"role":"user","content":"{w}"}}{more}}}"#) + "\n";
        let file = |n: u32| dir.join(format!("2026-07-01T00-00-00-000Z_0b867d73-405b-4b03-8c46-aee7648f1bd{n}.jsonl"));
        let (old, new) = (r#","runtime":{"version":"18.12.3"}"#, r#","runtime":{"version":"19.2.1"}"#);
        // unchanged, grown by a line without a version, one that never names a version, and a string before a number
        let string = line("f", r#","version":"7.1""#) + &line("g", r#","version":3"#);
        for (n, body) in [(1, line("a", old) + &line("b", new)), (2, line("c", new)), (3, line("d", "")), (4, string)] {
            std::fs::write(file(n), format!("{session}\n{body}")).unwrap();
        }
        run_inner(args(&root, &out, false), None, false);
        let mut st = state::load(&out);
        st.values_mut().for_each(|s| (s.ctx.meta.version, s.tail_hash) = ("3".into(), None));
        state::save(&out, &st);
        std::fs::OpenOptions::new().append(true).open(file(2)).unwrap().write_all(line("e", "").as_bytes()).unwrap();

        let versions = || {
            let st = state::load(&out);
            [1, 2, 3, 4].map(|n| st[&file(n).display().to_string()].ctx.meta.version.clone())
        };
        run_inner(args(&root, &out, true), None, false);
        assert_eq!(versions(), ["3", "3", "3", "3"], "a check writes nothing");
        let r = run_inner(args(&root, &out, false), None, false);
        assert_eq!((r.unchanged, r.grown, r.rewritten, r.new), (3, 1, 0, 0), "no file is indexed again for it");
        assert_eq!(versions(), ["19.2.1", "19.2.1", "", "7.1"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
