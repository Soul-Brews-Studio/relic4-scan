//! The `relic-scan` binary: the command line over the library (src/lib.rs has the commands' work).

use std::io::Write;

use clap::{Parser, Subcommand};
use relic_scan::{eprintln, println, *}; // its own two: std's have the same names as what `*` brings

#[derive(Parser)]
#[command(version, about = "Find and index every AI-agent transcript on this machine")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Find every agent home (.claude, .claude_bak, .claudebak, .claude2, .codex …) and index its .jsonl files
    Scan {
        /// where to look; repeatable (default: ~ and /opt/Code)
        #[arg(long = "root")]
        roots: Vec<String>,
        /// how deep below a root a home may sit
        #[arg(long, default_value_t = 8)]
        depth: usize,
        /// worker threads (0 = one per core)
        #[arg(long, default_value_t = 0)]
        threads: usize,
        /// print JSON (homes + totals) instead of the table
        #[arg(long)]
        json: bool,
        /// also write the file index (one line per file) for phase 2
        #[arg(long)]
        index: Option<String>,
        /// skip paths holding this text while looking for agent homes; repeatable (e.g. --exclude fixture-home). A home that is
        /// found is read whole, so this leaves out no single project
        #[arg(long)]
        exclude: Vec<String>,
        /// full scan: read each file's first complete lines and prove it is a transcript (slower, exact).
        /// Default is the light scan: names, folder shapes and path rules only, no file contents.
        #[arg(long)]
        full: bool,
    },
    /// Incremental: scan, then parse only new/grown/rewritten files from where they were left, then meta + map
    Run(RunArgs),
    /// One command: `run`, then serve the map and the tree on 127.0.0.1 (http://127.0.0.1:PORT/map · /tree)
    Up {
        #[command(flatten)]
        run: RunArgs,
        #[arg(long, default_value_t = 8787)]
        port: u16,
    },
    /// Serve OUT/meta/map.html on 127.0.0.1: /map (star map) and /tree (homes -> repos -> sessions)
    Serve {
        #[arg(long, default_value = DEFAULT_OUT)]
        out: String,
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// the --kind the run used: picks ~/.relic-scan/<kind> when --out is not given
        #[arg(long)]
        kind: Vec<String>,
    },
    /// Copy the sealed months and their seals to an S3-compatible store (AWS S3, Garage, MinIO); re-runnable, nothing is replaced unless --overwrite
    Export {
        #[arg(long, default_value = DEFAULT_OUT)]
        out: String,
        /// the --kind the run used: picks ~/.relic-scan/<kind> when --out is not given
        #[arg(long)]
        kind: Vec<String>,
        /// where to: s3://bucket/prefix. Endpoint and keys come from RELIC_S3_ENDPOINT, AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY
        #[arg(long)]
        to: String,
        /// the S3 endpoint (default: RELIC_S3_ENDPOINT, else AWS S3)
        #[arg(long)]
        endpoint: Option<String>,
        #[arg(long)]
        region: Option<String>,
        /// only look (HEAD, and GET for the two lists): say what would be sent, send nothing
        #[arg(long)]
        dry_run: bool,
        /// replace a sealed month that differs in the store (sealed again after a late row, written again by a newer version, or damaged there)
        #[arg(long)]
        overwrite: bool,
        /// compare the store with the local files; send nothing; exit 1 when they differ
        #[arg(long)]
        verify: bool,
        /// allow plain http to a host that is neither this machine nor on the tailnet
        #[arg(long)]
        insecure_http: bool,
        /// say what the store holds, one line per month (reads meta/months.json and export-manifest.json there); sends nothing
        #[arg(long)]
        list: bool,
    },
    /// What the relic chain is doing right now: the pass in flight with its stages and ETA, running processes, the hub, the S3 job
    Ops {
        #[arg(long, default_value = DEFAULT_OUT)]
        out: String,
        /// the --kind the run used: picks ~/.relic-scan/<kind> when --out is not given
        #[arg(long)]
        kind: Vec<String>,
        /// the snapshot as JSON (what the page and the menu-bar app read), once
        #[arg(long)]
        json: bool,
        /// redraw every 2 seconds until Ctrl-C
        #[arg(long)]
        watch: bool,
        /// do not ask the hub (no network)
        #[arg(long)]
        no_hub: bool,
    },
    /// The months and their seals (a closed month is made read-only; its seal has the time, the rows, and a hash of their keys and of the file); --verify checks each again
    Seals {
        #[arg(long, default_value = DEFAULT_OUT)]
        out: String,
        /// the --kind the run used: picks ~/.relic-scan/<kind> when --out is not given
        #[arg(long)]
        kind: Vec<String>,
        /// read every month again and compare it with its seal; writes nothing, exit code 1 when one changed, cannot be read or is gone,
        /// or lacks rows that it had
        #[arg(long)]
        verify: bool,
        /// take this month as it is: the rows that it lacks are gone for good, and neither a run nor --verify says so any more
        #[arg(long, value_name = "YYYY-MM")]
        accept: Vec<String>,
    },
    /// The scan log: every index run and check (dry run) with what it found; --diff N lists one entry's files
    Log {
        #[arg(long, default_value = DEFAULT_OUT)]
        out: String,
        /// the --kind the run used: picks ~/.relic-scan/<kind> when --out is not given
        #[arg(long)]
        kind: Vec<String>,
        /// how many entries, newest first
        #[arg(short, long, default_value_t = 20)]
        n: usize,
        /// list the files of entry N (the number in the first column)
        #[arg(long)]
        diff: Option<u64>,
    },
    /// Browse the sessions, repos and every .jsonl in the terminal (reads OUT/meta/*.parquet)
    Tui {
        #[arg(long, default_value = DEFAULT_OUT)]
        out: String,
        /// click a row to select it and click it again to open the page (`o` does the same); the terminal then needs Shift or Option to select text
        #[arg(long)]
        mouse: bool,
        /// the --kind the run used: picks ~/.relic-scan/<kind> when --out is not given
        #[arg(long)]
        kind: Vec<String>,
    },
    /// The month files + _state.tsv -> meta/files.parquet + meta/sessions.parquet (`run` does this as its last step)
    Meta {
        /// the directory `run` wrote
        #[arg(long, default_value = DEFAULT_OUT)]
        out: String,
        /// the --agent `run` used (default: the name in the index)
        #[arg(long)]
        agent: Option<String>,
        #[arg(long, default_value_t = 0)]
        threads: usize,
        /// the --kind the run used: picks ~/.relic-scan/<kind> when --out is not given
        #[arg(long)]
        kind: Vec<String>,
    },
    /// Add to a fresh index the rows only an older one still has, because their files are gone or were rewritten
    Carry {
        /// the older index; it is only read
        old: String,
        /// the fresh index `run` wrote
        #[arg(long, default_value = DEFAULT_OUT)]
        out: String,
        #[arg(long, default_value_t = 0)]
        threads: usize,
        /// the --kind the run used: picks ~/.relic-scan/<kind> when --out is not given
        #[arg(long)]
        kind: Vec<String>,
        /// only count, write nothing and take no lock
        #[arg(long)]
        dry_run: bool,
    },
    /// meta/sessions.parquet + meta/files.parquet -> meta/map.html: every session as a star, queryable in the browser
    Map {
        /// the directory `run` wrote
        #[arg(long, default_value = DEFAULT_OUT)]
        out: String,
        #[arg(long)]
        agent: Option<String>,
        /// the --kind the run used: picks ~/.relic-scan/<kind> when --out is not given
        #[arg(long)]
        kind: Vec<String>,
    },
    /// Parse every indexed file -> one Parquet file per Bangkok month (truth schema, copies folded)
    Parse {
        /// the file index from `scan --index`
        #[arg(long)]
        index: String,
        /// output directory: YYYY-MM.parquet per month
        #[arg(long)]
        out: String,
        /// the label written into machines/sources (default: the name in OUT, user@host for a new one)
        #[arg(long)]
        agent: Option<String>,
        /// worker threads (0 = one per core)
        #[arg(long, default_value_t = 0)]
        threads: usize,
        /// behave like jt: a file stops at a line longer than jt's 8 MB chunk
        #[arg(long)]
        jt_compat: bool,
        /// only files whose path has this text in it, or that are in this folder when it is the whole path of one (repeatable)
        #[arg(long)]
        only: Vec<String>,
        /// keep the per-thread raw parts (out/_parts)
        #[arg(long)]
        keep_parts: bool,
        /// also parse files the content sniff called not-transcript (prompt logs, journals, omx logs)
        #[arg(long)]
        all: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    let Some(cmd) = cli.cmd else { return banner() };
    match cmd {
        Cmd::Tui { out, kind, mouse } => tui::tui(std::path::Path::new(&out_dir(&out, &kind)), mouse),
        Cmd::Run(a) => run_cmd(a),
        Cmd::Export { out, kind, to, endpoint, region, dry_run, overwrite, verify, insecure_http, list } => {
            let o = relic_scan::export_s3::Opts { out: std::path::PathBuf::from(out_dir(&out, &kind)), to, endpoint, region, dry_run, overwrite, verify, insecure_http };
            if list {
                match relic_scan::export_s3::list::list(&o) {
                    Ok((rows, note)) => {
                        relic_scan::export_s3::list::table(&rows).iter().for_each(|l| println!("{l}"));
                        note.iter().for_each(|n| eprintln!("export: {n}"));
                    }
                    Err(e) => {
                        eprintln!("export: {e}");
                        std::process::exit(2);
                    }
                }
                return;
            }
            match relic_scan::export_s3::run(&o) {
                Ok(s) => {
                    // the counts last: the nightly script keeps only the end
                    s.notes.iter().for_each(|n| eprintln!("export: {n}"));
                    let some = |n: usize, what: &str| if n > 0 { format!(" · {n} {what}") } else { String::new() };
                    eprintln!("export: {} sent ({:.1} MB) · {} same · {} refused · {} differ · {} missing{}{}", s.uploaded, s.bytes as f64 / 1e6, s.same, s.refused, s.differs, s.missing,
                        some(s.changed, "changed here"), some(s.outdated, "older in the store"));
                    if s.refused + s.changed + s.differs + s.missing > 0 {
                        std::process::exit(1);
                    }
                }
                Err(e) => {
                    eprintln!("export: {e}");
                    std::process::exit(2);
                }
            }
        }
        Cmd::Ops { out, kind, json, watch, no_hub } => {
            let out = out_dir(&out, &kind);
            let links_on = relic_scan::links::enabled();
            loop {
                let v = relic_scan::ops::snapshot(std::path::Path::new(&out), !no_hub);
                let text = if json {
                    serde_json::to_string_pretty(&v).unwrap() + "\n"
                } else {
                    format!("{}relic ops · {}\n\n{}\n", if watch { "\x1b[2J\x1b[H" } else { "" }, chrono::Local::now().format("%H:%M:%S"), relic_scan::ops::render_linked(&v, &relic_scan::links::base(), &relic_scan::ops::hub_url(), links_on).join("\n"))
                };
                // a closed pipe (`| head`) ends the command quietly, it is not a panic
                if std::io::Write::write_all(&mut std::io::stdout(), text.as_bytes()).is_err() {
                    break;
                }
                if !watch || json {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        }
        Cmd::Seals { out, kind, verify, accept } => seals_cmd(std::path::Path::new(&out_dir(&out, &kind)), verify, &accept),
        Cmd::Log { out, kind, n, diff } => log_cmd(std::path::Path::new(&out_dir(&out, &kind)), n, diff),
        Cmd::Up { run, port } => {
            let out = run.out_dir().unwrap_or_else(|e| {
                eprintln!("relic-scan: {e}");
                std::process::exit(1);
            });
            let kind = run.kind.clone();
            run_cmd(run);
            serve::serve(std::path::Path::new(&out), port, kind);
        }
        Cmd::Serve { out, port, kind } => serve::serve(std::path::Path::new(&out_dir(&out, &kind)), port, kind),
        Cmd::Map { out, agent, kind } => {
            let out = out_dir(&out, &kind);
            let _lock = lock_out(std::path::Path::new(&out));
            map::build(std::path::Path::new(&out), &agent_or_exit(&out, agent));
        }
        Cmd::Meta { out, agent, threads, kind } => {
            let out = out_dir(&out, &kind);
            let outp = std::path::Path::new(&out);
            let _lock = lock_out(outp);
            if !outp.join("_state.tsv").is_file() {
                eprintln!("meta: no {out}/_state.tsv (run `relic-scan run --out {out}` first)");
                std::process::exit(1);
            }
            let st = state::load(outp); // empty when every transcript is gone: their sessions stay
            let _ = meta::build(outp, &agent_or_exit(&out, agent), &st, threads);
        }
        Cmd::Carry { old, out, threads, kind, dry_run } => {
            let (old, out) = (relic_scan::expand(&old), out_dir(&out, &kind));
            let out = std::path::Path::new(&out);
            let _lock = (!dry_run && out.exists()).then(|| lock_out(out));
            match relic_scan::carry::carry(std::path::Path::new(&old), out, threads, dry_run) {
                Ok(r) => relic_scan::carry::say(&r, &old, dry_run).iter().for_each(|l| eprintln!("carry: {l}")),
                Err(e) => {
                    eprintln!("carry: {e}");
                    std::process::exit(1);
                }
            }
        }
        Cmd::Parse { index, out, agent, threads, jt_compat, only, keep_parts, all } => {
            let agent = agent_or_exit(&out, agent);
            let _lock = lock_out(std::path::Path::new(&out)); // it writes the same raw parts and months as a run
            let mut jobs = parse::read_index(&index);
            let only = only::Only::new(&only);
            jobs.retain(|j| only.takes(&j.path));
            if !all {
                let before = jobs.len();
                jobs.retain(|j| !matches!(j.verdict.as_str(), "not-transcript" | "empty" | "unreadable"));
                if before != jobs.len() {
                    eprintln!("parse: skipping {} files the content sniff called not-transcript (--all to include)", before - jobs.len());
                }
            }
            eprintln!("parse: {} files from {index} · agent {agent}", jobs.len());
            let out = std::path::Path::new(&out);
            let stop = |e: String| -> ! {
                eprintln!("parse: {e}");
                std::process::exit(1)
            };
            // an index has a list of its months, which goes with them
            let index = manifest::path(out).exists();
            if index {
                let found = manifest::check(out, true).unwrap_or_else(|e| stop(e));
                manifest::say("parse", &found, false);
                manifest::take(out, "parse", &found, None, &|| Ok(())).unwrap_or_else(|e| stop(e));
            }
            let _ = parse::run_counted(jobs, out, &agent, threads, jt_compat, keep_parts, None);
            if index {
                manifest::placed(out, "parse", false, &|| Ok(())).unwrap_or_else(|e| stop(e));
            }
            manifest::settled(out);
        }
        Cmd::Scan { roots, depth, threads, json, index, exclude, full } => {
            let roots = if roots.is_empty() { vec!["~".to_string(), "/opt/Code".to_string()] } else { roots };
            let r = scan::run(&roots, depth, threads, &exclude, full, &Default::default());
            let (files, bytes, dups): (u64, u64, u64) =
                r.homes.iter().fold((0, 0, 0), |a, h| (a.0 + h.files, a.1 + h.bytes, a.2 + h.dup_files));
            if let Some(p) = &index {
                let mut f = std::io::BufWriter::new(std::fs::File::create(p).expect("create index"));
                writeln!(f, "path\thome\tkind\torigin\ttier\tagent\tverdict\tsize\tmtime_ms\tdev\tino").unwrap();
                for e in &r.files {
                    writeln!(f, "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}", e.path, e.home, e.kind, scan::origin(&e.home), scan::tier(&e.path),
                             e.agent, e.verdict, e.size, e.mtime, e.dev, e.ino).unwrap();
                }
            }
            if json {
                let v = serde_json::json!({
                    "roots": roots, "homes": r.homes, "files": files, "bytes": bytes, "dup_files": dups,
                    "secs_homes": r.secs_homes, "secs_files": r.secs_files,
                });
                println!("{}", serde_json::to_string_pretty(&v).unwrap());
                return;
            }
            let mut homes = r.homes.clone();
            homes.sort_by(|a, b| b.bytes.cmp(&a.bytes));
            let w = homes.iter().map(|h| tilde(&h.path).chars().count()).max().unwrap_or(4).clamp(4, 90);
            println!("{:<w$}  {:<7} {:<7} {:<5} {:>8} {:>8} {:>8} {:>6} {:>6} {:>8} {:>6}  NEWEST (BKK)", "HOME", "KIND", "ORIGIN", "BY", "FILES",
                     "CHATS", "EMPTY", "NOT", "DUP", "GB", "");
            for h in homes.iter().filter(|h| h.files > 0 || h.dup_files > 0) {
                let mut p = tilde(&h.path);
                if p.chars().count() > w {
                    p = format!("…{}", p.chars().skip(p.chars().count() - w + 1).collect::<String>());
                }
                println!("{:<w$}  {:<7} {:<7} {:<5} {:>8} {:>8} {:>8} {:>6} {:>6} {:>8} {:>6}  {}", p, h.kind, h.origin, h.found_by, num(h.files),
                         num(h.transcripts), num(h.empty_sessions), num(h.not_transcripts), num(h.dup_files), gb(h.bytes), "",
                         h.newest.clone().unwrap_or_default());
            }
            let mut by: std::collections::BTreeMap<&str, (u64, u64)> = Default::default();
            for h in &homes {
                let e = by.entry(h.origin.as_str()).or_default();
                e.0 += h.files;
                e.1 += h.bytes;
            }
            let (ch, em, nt) = homes.iter().fold((0, 0, 0), |a, h| (a.0 + h.transcripts, a.1 + h.empty_sessions, a.2 + h.not_transcripts));
            eprintln!("{} scan: {} transcripts · {} {} · {} not transcripts (prompt logs, runner journals, omx logs, data)",
                      if full { "full (content)" } else { "light (names + paths)" }, num(ch), num(em),
                      if full { "empty sessions" } else { "unknown shape" }, num(nt));
            eprintln!("by origin: {}", by.iter().map(|(k, (f, b))| format!("{k} {} files {} GB", num(*f), gb(*b))).collect::<Vec<_>>().join(" · "));
            let in_vault = r.loose.iter().filter(|f| f.kind == "vault").count();
            let vaults: std::collections::BTreeSet<&str> = r.loose.iter().filter(|f| f.kind == "vault").map(|f| f.home.as_str()).collect();
            let mut lv: std::collections::BTreeMap<&str, u64> = Default::default();
            for f in &r.loose {
                *lv.entry(f.verdict.as_str()).or_default() += 1;
            }
            eprintln!("loose .jsonl (outside every home, not parsed): {} · in ψ vaults {} ({} vaults) · elsewhere {} · {}",
                      num(r.loose.len() as u64), num(in_vault as u64), vaults.len(), num((r.loose.len() - in_vault) as u64),
                      lv.iter().map(|(k, v)| format!("{k} {}", num(*v))).collect::<Vec<_>>().join(" · "));
            let empty = homes.iter().filter(|h| h.files == 0 && h.dup_files == 0).count();
            eprintln!("{} homes ({} with no .jsonl) · {} files · {} GB · {} duplicate inodes folded · homes found in {:.2}s · files indexed in {:.2}s{}",
                      homes.len(), empty, num(files), gb(bytes), num(dups), r.secs_homes, r.secs_files,
                      index.map(|p| format!(" · index -> {p}")).unwrap_or_default());
        }
    }
}

fn log_cmd(out: &std::path::Path, n: usize, diff: Option<u64>) {
    let all = scanlog::read(out).unwrap_or_else(|e| {
        eprintln!("log: {e}");
        std::process::exit(1)
    });
    if all.is_empty() {
        eprintln!("log: no {} yet (every `run` and `run --dry-run` adds a line)", scanlog::path(out).display());
        std::process::exit(1);
    }
    let u = |e: &serde_json::Value, k: &str| e[k].as_u64().unwrap_or(0);
    let when = |e: &serde_json::Value| chrono::DateTime::from_timestamp(u(e, "at") as i64, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
    if let Some(i) = diff {
        let Some(e) = all.iter().find(|e| e["i"].as_u64() == Some(i)) else {
            eprintln!("log: no entry {i}");
            std::process::exit(1);
        };
        eprintln!("{} {} {} · {} files read · {} GB · ledger: {} copies, {} resumed, {} past changed", ui::bold(&format!("#{i}")), when(e),
                  e["job"].as_str().unwrap_or(""), num(u(e, "files")), gb(u(e, "bytes")), num(u(e, "copies")), num(u(e, "resumed")),
                  num(u(e, "past_changed")));
        changed(e).iter().for_each(|l| println!("{l}"));
        for c in e["diff"].as_array().into_iter().flatten() {
            let (st, p, size, from) = (c[0].as_str().unwrap_or(""), c[1].as_str().unwrap_or(""), c[2].as_u64().unwrap_or(0), c[3].as_u64().unwrap_or(0));
            let what = match st {
                "grown" | "resumed" => format!("+{}", human(size.saturating_sub(from))),
                "gone" => format!("was {}", human(from)),
                "copy" => "not read".to_string(),
                _ => human(size),
            };
            println!("{:<12} {:>12}  {}", st, what, tilde(p));
        }
        let (shown, total) = (e["diff"].as_array().map_or(0, |a| a.len()), u(e, "diff_total") as usize);
        if total > shown {
            eprintln!("… {} more (the log keeps the {} biggest reads)", num((total - shown) as u64), num(shown as u64));
        }
        return;
    }
    // copies, resumed and past changed: what the ledger answered for the new and rewritten paths (ledger.rs)
    println!("{:>5}  {:<16}  {:<6} {:>7} {:>7} {:>9} {:>6} {:>10} {:>7} {:>7} {:>6} {:>9} {:>7}  range", "#", "when", "job", "new", "grown",
             "rewritten", "gone", "unchanged", "copies", "resumed", "past", "read", "secs");
    for e in all.iter().rev().take(n) {
        println!("{:>5}  {:<16}  {:<6} {:>7} {:>7} {:>9} {:>6} {:>10} {:>7} {:>7} {:>6} {:>9} {:>7.1}  {}", u(e, "i"), when(e),
                 e["job"].as_str().unwrap_or(""), num(u(e, "new")), num(u(e, "grown")), num(u(e, "rewritten")), num(u(e, "gone")),
                 num(u(e, "unchanged")), num(u(e, "copies")), num(u(e, "resumed")), num(u(e, "past_changed")), human(u(e, "bytes")),
                 e["secs"].as_f64().unwrap_or(0.0), e["range"].as_str().unwrap_or(""));
        changed(e).iter().for_each(|l| println!("       {l}"));
    }
    eprintln!("{}", ui::dim("relic-scan log --diff N lists the files of entry N"));
}

/// The months whose file was not the one that the last run left, one line each.
fn changed(e: &serde_json::Value) -> Vec<String> {
    let all: Vec<relic_scan::manifest::Changed> = serde_json::from_value(e["months_changed"].clone()).unwrap_or_default();
    all.iter().map(|l| ui::pink(&l.to_string())).collect()
}

fn human(b: u64) -> String {
    if b >= 1_000_000_000 { format!("{:.2} GB", b as f64 / 1e9) } else if b >= 1_000_000 { format!("{:.1} MB", b as f64 / 1e6) } else { format!("{:.0} KB", b as f64 / 1e3) }
}

fn agent_or_exit(out: &str, asked: Option<String>) -> String {
    agent_for(std::path::Path::new(out), asked).unwrap_or_else(|e| {
        eprintln!("relic-scan: {e}");
        std::process::exit(1);
    })
}

/// `relic-scan seals`: the months with their seals, as the last run left them. With --verify each is read again and compared with
/// its entry. Nothing is written: a new seal for a month that is not as it was would hide it.
fn seals_cmd(out: &std::path::Path, check: bool, accept: &[String]) {
    use relic_scan::manifest::{list, lost, months_in, packed, path, rows, verify, Entry, Now};
    fn or_exit<T>(r: Result<T, String>) -> T {
        r.unwrap_or_else(|e| {
            eprintln!("seals: {e}");
            std::process::exit(1)
        })
    }
    if !path(out).exists() && !(check && !months_in(out).is_empty()) {
        eprintln!("seals: {} has no seals (no meta/months.json): `relic-scan run` makes them", out.display());
        std::process::exit(1);
    }
    if !accept.is_empty() {
        let _lock = lock_out(out);
        for m in accept {
            let n = or_exit(relic_scan::manifest::accept(out, m));
            eprintln!("seals: the month {m} is taken as it is: nobody misses the {} that it lacks any more", rows(n));
        }
    }
    let mut months: Vec<(Entry, Option<Now>)> = if check {
        let mut all = or_exit(verify(out));
        // a run writes a month before it renews its seal: what is not right is looked at once more when no run is at work
        if !all.iter().all(|x| x.1.is_right()) && let Some(_no_run) = relic_scan::lock_after_a_run(out) {
            all = or_exit(verify(out));
        }
        all.into_iter().map(|(e, now)| (e, Some(now))).collect()
    } else {
        or_exit(list(out)).into_iter().map(|e| (e, None)).collect()
    };
    months.sort_by(|a, b| a.0.month.cmp(&b.0.month));
    println!("{:<9} {:>10}  {:<20} {:>8}  status", "month", "rows", "sealed at", "resealed");
    for (e, now) in &months {
        let open = e.sealed_at.is_empty();
        let status = match now {
            None | Some(Now::Open) => if open { "open".to_string() } else { "sealed".to_string() },
            Some(Now::Matches) => "sealed, matches".to_string(),
            Some(Now::Rows) => "sealed, its rows match (an older seal: it does not cover their text)".to_string(),
            Some(Now::Changed(n)) => format!("CHANGED since the {}: {} now", if open { "last run" } else { "seal" }, rows(*n)),
            Some(Now::Text) => "CHANGED since the seal: the same rows by their keys, in another file (their text may differ)".to_string(),
            Some(Now::Spoiled(n)) => format!("SPOILED: not what the last run left, though its size and time are, {} now", rows(*n)),
            Some(Now::Damaged(why)) if packed(why) => format!("NOT READABLE for this program: {why}"),
            Some(Now::Damaged(why)) => format!("DAMAGED, cannot be read: {why}"),
            Some(Now::Closed(why)) => format!("NOT READABLE for this user: {why}"),
            Some(Now::Gone) => "GONE: the file is not there".to_string(),
            Some(Now::Unsealed(n)) => format!("not sealed yet: a run wrote it and did not come to its end, {} now", rows(*n)),
            Some(Now::Unknown(n)) => format!("not sealed yet: no run knows it, {} now", rows(*n)),
        };
        println!("{:<9} {:>10}  {:<20} {:>8}  {}", e.month, e.rows, if open { "-" } else { &e.sealed_at }, e.resealed, status);
    }
    let count = |f: &dyn Fn(&Now) -> bool| months.iter().filter(|x| x.1.as_ref().is_some_and(f)).count();
    let one = |n: usize| if n == 1 { ("month is", "it") } else { ("months are", "them") };
    let (bad, damaged, foreign) = (count(&Now::is_bad), count(&|n| matches!(n, Now::Damaged(why) if !packed(why))), count(&|n| matches!(n, Now::Damaged(why) if packed(why))));
    let (closed, spoiled) = (count(&|n| matches!(n, Now::Closed(_))), count(&|n| matches!(n, Now::Spoiled(_))));
    let new = count(&|n| !n.is_right() && !n.is_bad());
    if new > 0 {
        eprintln!("seals: {new} {} not sealed yet, and nothing is wrong with {}: `relic-scan run` seals {1}", one(new).0, one(new).1);
    }
    if bad > 0 {
        eprintln!("seals: {bad} {} not as the last run left {}", one(bad).0, one(bad).1);
        if damaged + foreign + closed + spoiled < bad {
            eprintln!("seals: put the file back if you have it as the last run left it. An older copy lacks what came after it: put that alone into \
                       another folder, make a new index, and `relic-scan carry` this one and that folder into it (AGENTS.md). The next run takes a \
                       CHANGED month as it is, and says so");
        }
        if spoiled > 0 {
            eprintln!("seals: a run does not see that a month is SPOILED before a row comes into it, and stops then. Put it back from a copy; without \
                       one leave it where it is, make a new index and `relic-scan carry` this one into it (AGENTS.md)");
        }
        if damaged > 0 {
            eprintln!("seals: a DAMAGED month stops every run that reads it. Put it back from a copy; without one, move it out of this folder, make a \
                       new index and `relic-scan carry` this one into it (AGENTS.md)");
        }
        if foreign > 0 {
            eprintln!("seals: what this program does not read is packed in another way: write it again with zstd (AGENTS.md)");
        }
        if closed > 0 {
            eprintln!("seals: what cannot be opened may be right: give this user the right to read it, or bring its disk back");
        }
    }
    let lost = lost(out);
    lost.iter().for_each(|l| eprintln!("seals: {l}"));
    if let Some(l) = lost.first() {
        eprintln!("seals: {}", l.advice());
        eprintln!("seals: if they are gone for good, `relic-scan seals --accept {}` takes the month as it is", l.month);
    }
    if check && bad + lost.len() > 0 {
        std::process::exit(1);
    }
}
