//! relic-scan — one binary that finds every AI-agent transcript on this machine and (next phases) parses it
//! into one file per Bangkok month. See docs/RESEARCH.md for the design and its sources.
//!
//!   relic-scan scan [--root DIR]... [--depth 8] [--json] [--index index.tsv]
//!       phase 1: find every agent home (.claude, .claude_bak, .claude2, .codex …) and index its .jsonl files
//!   relic-scan parse --index index.tsv --out DIR [--agent user@host] [--threads N] [--jt-compat]
//!       phase 2: parse every indexed file in parallel -> DIR/YYYY-MM.parquet, one file per Bangkok month
//!   relic-scan run --out DIR [--full] [--root DIR]... [--agent user@host]
//!       incremental: scan, diff against DIR/_state.tsv, parse only new bytes, rewrite only touched months,
//!       then meta (below)
//!   relic-scan run --month 2026-10 | --day 2026-10-22 | --from 2026-09-15 [--to 2026-10-15]
//!       only rows of those Bangkok days, into ~/.relic-scan/<kinds or all>@<range> (a folder that keeps its range)
//!   relic-scan up [--kind claude] [--port 8787]
//!       run (into ~/.relic-scan unless --out), then serve http://127.0.0.1:8787/map and /tree
//!   relic-scan serve [--out DIR] [--port 8787]
//!   relic-scan map --out DIR
//!       DIR/meta/{sessions,files}.parquet -> DIR/meta/map.html (session star map + query, one offline page)
//!   relic-scan meta --out DIR [--agent user@host]
//!       DIR/YYYY-MM.parquet + DIR/_state.tsv -> DIR/meta/files.parquet + DIR/meta/sessions.parquet
//!   relic-scan carry OLD --out DIR [--dry-run]
//!       the rows only the older index OLD still has, because their files are gone -> DIR (after a fresh `run`)

/// What is said on stderr can have no reader left (`relic-scan run 2>&1 | head`). std's macro panics then, and ended a run in its
/// middle. (Under test it is std's: the harness keeps what a test says.)
#[cfg(not(test))]
#[macro_export]
macro_rules! eprintln {
    ($($x:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr(), $($x)*);
    }};
}
#[cfg(not(test))]
#[macro_export]
macro_rules! eprint {
    ($($x:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::write!(::std::io::stderr(), $($x)*);
    }};
}
/// The same for stdout (`relic-scan log | head`): what was asked goes on to its end, and to its exit code.
#[cfg(not(test))]
#[macro_export]
macro_rules! println {
    ($($x:tt)*) => {{
        use ::std::io::Write as _;
        if let Err(e) = ::std::writeln!(::std::io::stdout(), $($x)*) {
            $crate::not_printed(e);
        }
    }};
}

/// Without a reader there is nothing to do; without room on the disk the output is not whole, and must not pass for it.
pub fn not_printed(e: std::io::Error) {
    if e.kind() != std::io::ErrorKind::BrokenPipe {
        eprintln!("relic-scan: cannot write the output: {e}");
        std::process::exit(1);
    }
}

pub mod carry;
pub mod config;
pub mod dirlist;
pub mod drift;
pub mod engine;
pub mod ledger;
pub mod links;
pub mod export;
pub mod export_s3;
pub mod manifest;
pub mod map;
pub mod meta;
pub mod only;
pub mod ops;
pub mod parse;
pub mod range;
pub mod run;
pub mod s3job;
pub mod scanlog;
pub mod scan;
pub mod serve;
pub mod sniff;
pub mod state;
pub mod tee;
pub mod tui;
pub mod ui;
pub mod vault;



pub use run::{run_cmd, run_inner, run_with, Report, CANCEL, PHASE};

/// Where run/meta/map/serve read and write when --out is not given.
pub const DEFAULT_OUT: &str = "~/.relic-scan";

#[derive(clap::Args)]
pub struct RunArgs {
    /// output directory: YYYY-MM.parquet per month, _state.tsv, meta/
    #[arg(long, default_value = DEFAULT_OUT)]
    pub out: String,
    #[arg(long = "root")]
    pub roots: Vec<String>,
    #[arg(long, default_value_t = 8)]
    pub depth: usize,
    #[arg(long, default_value_t = 0)]
    pub threads: usize,
    /// skip paths holding this text while looking for agent homes; repeatable (e.g. --exclude fixture-home). A home that is
    /// found is read whole, so this leaves out no single project
    #[arg(long)]
    pub exclude: Vec<String>,
    /// content-sniff NEW files (unchanged ones keep their verdict from the light scan)
    #[arg(long)]
    pub full: bool,
    #[arg(long)]
    pub agent: Option<String>,
    #[arg(long)]
    pub jt_compat: bool,
    /// only files whose path has this text in it, or that are in this folder when it is the whole path of one (repeatable)
    #[arg(long)]
    pub only: Vec<String>,
    /// only homes of this kind: claude, codex, omp, omx, thclaws, gemini, pi (repeatable); loose .jsonl are kept
    /// when their content says the same agent. Without --out it writes ~/.relic-scan/<kind> (kinds joined by +),
    /// so it never mixes with a run over every kind.
    #[arg(long)]
    pub kind: Vec<String>,
    /// only rows of this Bangkok month, YYYY-MM. Without --out it writes ~/.relic-scan/<kinds or all>@<month>; the
    /// rest of each file is read and left behind, so a range never writes into a folder indexed without one
    #[arg(long, conflicts_with_all = ["day", "from", "to"])]
    pub month: Option<String>,
    /// only rows of this Bangkok day, YYYY-MM-DD (same folder rule as --month)
    #[arg(long, conflicts_with_all = ["from", "to"])]
    pub day: Option<String>,
    /// only rows on or after this Bangkok day, YYYY-MM-DD or YYYY-MM (same folder rule as --month)
    #[arg(long)]
    pub from: Option<String>,
    /// only rows on or before this Bangkok day, YYYY-MM-DD or YYYY-MM (same folder rule as --month)
    #[arg(long)]
    pub to: Option<String>,
    /// only scan and compare with the state: print what an index would read (new, grown, rewritten, gone, bytes),
    /// write nothing and take no lock
    #[arg(long)]
    pub dry_run: bool,
}

impl RunArgs {
    /// The date range the flags ask for (None without --month/--day/--from/--to).
    pub fn range(&self) -> Result<Option<range::Range>, String> {
        range::Range::from_args(self.month.as_deref(), self.day.as_deref(), self.from.as_deref(), self.to.as_deref())
    }

    /// Where this run writes: --out, else ~/.relic-scan[/<kinds>], else with a range ~/.relic-scan/<kinds or all>@<range>.
    pub fn out_dir(&self) -> Result<String, String> {
        let Some(g) = self.range()? else { return Ok(out_dir(&self.out, &self.kind)) };
        if self.out != DEFAULT_OUT {
            return Ok(expand(&self.out));
        }
        let mut k = self.kind.clone();
        k.sort();
        k.dedup();
        let k = if k.is_empty() { "all".to_string() } else { k.join("+") };
        Ok(expand(&format!("{DEFAULT_OUT}/{k}@{}", g.label)))
    }
}

pub fn gb(b: u64) -> String {
    format!("{:.2}", b as f64 / 1e9)
}

pub fn num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What names this index in a command that somebody is to copy: nothing for the default one. A shell reads `~` only outside of quotes.
pub fn out_flag(out: &std::path::Path) -> String {
    let p = tilde(&out.to_string_lossy());
    let p = p.trim_end_matches('/');
    if p == DEFAULT_OUT {
        return String::new();
    }
    let (home, rest) = if p.starts_with("~/") { p.split_at(2) } else { ("", p) };
    let plain = |c: char| c.is_alphanumeric() || "/._-+@%:,=".contains(c);
    let rest = if !rest.is_empty() && rest.chars().all(plain) { rest.to_string() } else { format!("'{}'", rest.replace('\'', r"'\''")) };
    format!(" --out {home}{rest}")
}

/// The home folder, or a path in it, with `~`. /Users/nat2 is not in /Users/nat.
pub fn tilde(p: &str) -> String {
    tilde_of(&std::env::var("HOME").unwrap_or_default(), p)
}

pub(crate) fn tilde_of(home: &str, p: &str) -> String {
    match p.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
        _ => p.to_string(),
    }
}

/// What this machine is called now: user@host.
pub fn default_agent() -> String {
    let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_default();
    let host = std::process::Command::new("hostname").arg("-s").output().ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    format!("{user}@{host}")
}

/// The names in the rows of an index, the one that most of its months have first, and of two that are as many the earlier
/// month's. More than one: a release before v26.12.23 took the name of the day for the months it wrote. None: it has no rows yet.
pub(crate) fn agents_of(out: &std::path::Path) -> Vec<String> {
    use arrow::array::{Array, ListArray, StringArray};
    let months: Vec<_> = manifest::months_in(out).iter().map(|m| out.join(format!("{m}.parquet"))).collect();
    let name = |p: &std::path::PathBuf| {
        let b = parse::merge::open_month(p).ok()?;
        let mask = parquet::arrow::ProjectionMask::columns(b.parquet_schema(), ["machines"]);
        let row = b.with_projection(mask).with_batch_size(1).with_limit(1).build().ok()?.next()?.ok()?;
        let names = row.columns().first()?.as_any().downcast_ref::<ListArray>()?.value(0);
        let names = names.as_any().downcast_ref::<StringArray>()?;
        (0..names.len()).filter(|&i| !names.is_null(i)).map(|i| names.value(i).to_string()).find(|n| !n.is_empty())
    };
    let mut names: Vec<(usize, String)> = vec![];
    for n in months.iter().filter_map(name) {
        match names.iter_mut().find(|x| x.1 == n) {
            Some(x) => x.0 += 1,
            None => names.push((1, n)),
        }
    }
    names.sort_by_key(|x| std::cmp::Reverse(x.0));
    names.into_iter().map(|x| x.1).collect()
}

/// The name for rows that go into OUT: the index's own, whatever this machine is called now. macOS changes a host name by
/// itself when another machine on the network has the same one, and one machine under two names would be two (#148).
pub fn agent_for(out: &std::path::Path, asked: Option<String>) -> Result<String, String> {
    let has = agents_of(out);
    match asked {
        Some(a) if has.is_empty() || has.contains(&a) => Ok(a),
        Some(a) => Err(format!("the rows in {} are of {}: an index of {a} needs its own --out", tilde(&out.to_string_lossy()), has.join(" and "))),
        None => Ok(has.into_iter().next().unwrap_or_else(default_agent)),
    }
}

/// A leading ~ means $HOME (clap defaults are not expanded by a shell).
pub fn expand(p: &str) -> String {
    match p.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", std::env::var("HOME").unwrap_or_default()),
        _ => p.to_string(),
    }
}

/// The output directory. With --kind and no --out, each kind set gets its own folder (~/.relic-scan/claude), so a
/// kind-only run never shares a state with a run over every kind.
pub fn out_dir(out: &str, kind: &[String]) -> String {
    if kind.is_empty() || out != DEFAULT_OUT {
        return expand(out);
    }
    let mut k = kind.to_vec();
    k.sort();
    k.dedup();
    expand(&format!("{DEFAULT_OUT}/{}", k.join("+")))
}

/// Add whole lines to a file that only grows. A last line that a crash or a full disk has torn gets its end first: the next one
/// would be lost with it.
pub(crate) fn append_to(p: &std::path::Path, lines: &[u8]) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new().create(true).read(true).append(true).open(p)?;
    let mut last = *b"\n";
    if f.seek(SeekFrom::End(0))? > 0 {
        f.seek(SeekFrom::End(-1))?;
        f.read_exact(&mut last)?;
    }
    let end: &[u8] = if last == *b"\n" { b"" } else { b"\n" };
    f.write_all(&[end, lines].concat())
}

/// One writer per output directory: a second `run` (cron, another shell) on the same OUT would delete this one's
/// raw parts and race it on _state.tsv. The lock is released when the returned file is dropped (or the process ends).
pub fn lock_out(outp: &std::path::Path) -> std::fs::File {
    try_lock_out(outp).unwrap_or_else(|e| {
        eprintln!("relic-scan: {e}");
        std::process::exit(1);
    })
}

/// Keeps an index from being written while it is read in several steps. None when it has no lock: no run has written it here.
pub fn try_lock_to_read(dir: &std::path::Path) -> Result<Option<std::fs::File>, String> {
    let Ok(f) = std::fs::File::open(dir.join(".lock")) else { return Ok(None) };
    f.try_lock_shared().map_err(|_| format!("another relic-scan is writing {} (wait for it)", dir.display()))?;
    Ok(Some(f))
}

/// The lock of an index that is read again because it was not as expected: a run at work may have been the cause, and then this
/// waits for its end. None when it has no lock: no run has written it here.
pub fn lock_after_a_run(dir: &std::path::Path) -> Option<std::fs::File> {
    let f = std::fs::File::open(dir.join(".lock")).ok()?;
    if f.try_lock_shared().is_err() {
        eprintln!("a relic-scan is writing {}: waiting for its end", tilde(&dir.to_string_lossy()));
        f.lock_shared().ok()?;
    }
    Some(f)
}

/// Err: another folder is at this path than the one that was locked, as when a new index takes the place of an old one
/// (AGENTS.md). What the run has in hand is of the old one.
pub fn still_holds(lock: &std::fs::File, outp: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let file = |m: std::io::Result<std::fs::Metadata>| m.ok().map(|m| (m.dev(), m.ino()));
    if file(lock.metadata()).is_some_and(|f| file(std::fs::metadata(outp.join(".lock"))) == Some(f)) {
        return Ok(());
    }
    Err(format!("{} is not the folder any more that this run began with, or its .lock was removed", outp.display()))
}

/// Make this folder inside OUT, but never OUT itself: one that was moved away while a run is at work would be there again, and the
/// index that takes its place would land inside it.
pub fn make_dir(outp: &std::path::Path, dir: &str) -> std::io::Result<()> {
    let mut at = outp.to_path_buf();
    dir.split('/').try_for_each(|name| {
        at.push(name);
        std::fs::create_dir(&at).or_else(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) })
    })
}

/// The OUT lock, or why it cannot be had.
pub fn try_lock_out(outp: &std::path::Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(outp).map_err(|e| format!("cannot create {}: {e}", outp.display()))?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(outp.join(".lock"))
        .map_err(|e| format!("cannot open {}/.lock: {e}", outp.display()))?;
    f.try_lock().map_err(|_| format!("another relic-scan is writing {} (wait for it, or use another --out)", outp.display()))?;
    // the rows and the months that a run was writing when it was killed: nobody else is at work here. A folder without a state is no
    // index, only named by mistake maybe, and what it has is somebody's own
    if outp.join("_state.tsv").exists() {
        let _ = std::fs::remove_dir_all(outp.join("_parts"));
        for e in std::fs::read_dir(outp).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".parquet.part")) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    Ok(f)
}

/// `relic-scan` with no command: the logo, what is already indexed, and the commands that matter.
pub fn banner() {
    eprintln!("\n  {}  {}\n", ui::logo(), ui::dim(&format!("v{} · every AI-agent transcript on this machine", env!("CARGO_PKG_VERSION"))));
    let base = expand(DEFAULT_OUT);
    let mut outs: Vec<String> = vec![base.clone()];
    if let Ok(rd) = std::fs::read_dir(&base) {
        let mut subs: Vec<String> = rd.flatten().filter(|e| e.path().join("meta").is_dir()).map(|e| e.path().display().to_string()).collect();
        subs.sort();
        outs.extend(subs);
    }
    let mut any = false;
    for o in outs {
        let st = std::path::Path::new(&o).join("_state.tsv");
        let Ok(md) = std::fs::metadata(&st) else { continue };
        let files = std::fs::read_to_string(&st).map(|t| t.lines().count().saturating_sub(1)).unwrap_or(0);
        let age = md.modified().ok().and_then(|m| m.elapsed().ok()).map(|d| d.as_secs()).unwrap_or(0);
        let ago = if age < 3600 { format!("{} min ago", age / 60) } else if age < 86400 { format!("{} h ago", age / 3600) } else { format!("{} d ago", age / 86400) };
        eprintln!("  {} {}  {}", ui::cyan("●"), tilde(&o), ui::dim(&format!("{} files indexed · last run {ago}", num(files as u64))));
        any = true;
    }
    if !any {
        eprintln!("  {} nothing indexed yet", ui::dim("○"));
    }
    let cmd = |c: &str, what: &str| eprintln!("  {}  {}", ui::pink(&format!("{c:<34}")), ui::dim(what));
    eprintln!();
    cmd("relic-scan up --kind claude", "index Claude transcripts, then serve the map on 127.0.0.1:8787");
    cmd("relic-scan up", "the same over every agent (claude, codex, omp, omx, …)");
    cmd("relic-scan tui [--kind claude]", "browse sessions, repos and paths in the terminal");
    cmd("relic-scan serve [--kind claude]", "serve /map /tree /paths without indexing again");
    cmd("relic-scan run [--kind claude]", "index only (incremental: new bytes only)");
    cmd("relic-scan run --dry-run", "only check: what an index would read, nothing written");
    cmd("relic-scan run --month 2026-10", "only one month (or --day, --from/--to), in a folder of its own");
    cmd("relic-scan --help", "every command and flag");
    eprintln!();
}
