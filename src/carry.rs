//! `relic-scan carry OLD`: add to a fresh index the rows that only an older one still has, because nothing on disk gives
//! them any more (#137). A new reader rule reaches only files that are read again, so an index is made from scratch to
//! follow it; but a fresh index knows only the files of today.
//!
//! A row of OLD is missing when OUT has neither its line (s, h, idx) nor another copy of its message (content_key, as in the
//! merge). Its line is then looked for by its hash in the files it came from, wherever it stands now:
//!   gone    no file holds it: deleted, rewritten, or not to be opened -> into OUT, through the merge of every other row
//!   read    OUT has read it                                           -> left out: the rules of today give no such row
//!   unread  it is there, but OUT has not read it: newer than its last run, or not of its files, kinds or days (--root,
//!           --exclude, --kind, --month …)                             -> left out: the next run reads it, or none is to
//! OLD is only read. Its rows are first given the shape of today where a row says enough for that (`today`): the agent, which
//! asks only the path, a session that its line does not name but its file does (#147), and the text of a Codex tool result that
//! was stored as JSON, images included (#155). All else is as OLD read it.
//! A message that both have, in the same line or another, is as OUT read it, and OLD lends it what only OLD still knows: the file
//! of another session that held it too and is gone (the one a fork or a resumed session came from), and the model, the id and the
//! tokens of a response of which no file holds the rest any more. That these come from a file that held more goes along: the file
//! is a source of the row, and its version is in OUT's ledger, for the next index that takes this one over.
//! What OLD knows of the files that are gone, and of what a rewritten one said before, goes into OUT's _gone.tsv, and the
//! tables are made again, also when no row is missing: so every session with rows has its row in meta/sessions.parquet (#146).
//! Rows that OLD had lost before are missing in OUT too, but for those that a transcript still gives: that stays known.

use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;

use arrow::array::{Array, ArrayRef, BooleanArray, Int64Array, ListBuilder, RecordBatch, StringArray, StringBuilder};
use arrow::datatypes::Schema;
use arrow::ipc::writer::FileWriter;
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::RowSelection;

use crate::parse::merge::{LENT, month_reader, unreadable};
use crate::state::FileState;
use crate::{engine, ledger, manifest, map, meta, parse, range, scan, scanlog, state};

mod knew;
mod look;
mod say;
mod shape;
pub use say::say;
use knew::Knew;
use look::{Folders, Look, look};
use shape::{RESPONSE, only_response, response, sid_today, today, write_part};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Carried {
    /// rows of OLD that nothing on disk gives any more: carried over
    pub gone: u64,
    /// sessions of theirs that had no row in OUT
    pub sessions: u64,
    pub read: u64,
    pub unread: u64,
    /// rows that OUT has as well: a file of another session that held them too, or the tokens, taken over from OLD
    pub lent: u64,
    /// files that are gone or were rewritten, and said something of their sessions that only OLD knows: taken over
    pub files: u64,
    /// the names in OLD's rows, and the one they get here, if that is another for some
    pub renamed: Option<(Vec<String>, String)>,
    /// where most of the unread ones are
    pub unread_in: Option<String>,
    /// the months that lack rows then, which OLD or an index carried before had lost
    pub lacks: Vec<manifest::Lacks>,
}

/// A row that OUT has not: which month, which row of it, its line's hash, its session, when it was, its files and its response.
struct Lost {
    month: usize,
    row: usize,
    h: i64,
    sid: String,
    when: u64,
    files: Vec<usize>,
    id: u64,
    /// OUT, or an index that was carried into it before, had read this line: if the month lacks rows, this is one of them
    back: bool,
}

/// A row of OLD whose message OUT has, and what OLD may know of it that OUT does not: that it is of the sessions of these `files`
/// too, if they have the line no more; and of its response, if one of the files `of` it has lost lines since OLD read them.
struct Lent {
    month: usize,
    row: usize,
    h: i64,
    files: Vec<usize>,
    of: Vec<usize>,
    id: u64,
    /// the first of all its files, which says whose a row of Codex is
    first: usize,
}

/// What stands for a row: its stream, its line's hash, and which row of the line it is.
type Key = (usize, i64, i64);

/// What OUT has of a month, to be asked for each row of OLD.
#[derive(Default)]
struct Has {
    /// each row, with its response, and whether it says which model answered
    rows: HashMap<Key, (u64, bool)>,
    /// each row with each session it is of
    sessions: HashSet<u64>,
    /// each response, with its tokens
    tokens: HashMap<u64, [i64; 4]>,
    /// the session and time of each row, in order
    times: Vec<u64>,
}

impl Has {
    /// Row i of OLD, which is the row `at` (month, row, hash) there, says what the row `k` of OUT says. The files that it came from as
    /// well, of sessions that OUT's row is not of; and those that can have said more of its response.
    fn lacks(&self, k: Key, (month, row, h): (usize, usize, i64), (b, i): (&RecordBatch, usize), whose: &mut meta::Sessions, mut file: impl FnMut(&str) -> usize) -> Option<Lent> {
        let copies = parse::merge::Copies::new(b);
        let from = || copies.at(i).map(|c| c.0);
        let first = from().min().unwrap_or("");
        let sid = sid_today(text(b, "sid", i), first);
        let not_here = |p: &&str| whose.of(p, sid).is_some_and(|s| !self.sessions.contains(&hash((k, s))));
        let files: Vec<usize> = from().filter(not_here).map(&mut file).collect();
        // the tokens of a response are the largest that a line of it says; those of Codex have a line of their own, and the rules
        // for it have changed: where OUT has them, they are right
        let ((id, model), tokens) = response(b, i);
        let (has_id, has_model) = self.rows[&k];
        let more = || tokens.zip(self.tokens.get(&id)).is_some_and(|(t, h)| (0..4).any(|k| t[k] > h[k])) && from().any(|p| engine::engine_of(p) != "codex");
        let says_more = model && !has_model || id != 0 && (has_id == 0 || has_id == id && more());
        let of: Vec<usize> = if says_more { from().map(&mut file).collect() } else { vec![] };
        (!files.is_empty() || !of.is_empty()).then(|| Lent { month, row, h, files, of, id, first: file(first) })
    }
}

fn columns(p: &Path, names: &[&str]) -> impl Iterator<Item = RecordBatch> {
    let b = month_reader(p);
    let mask = ProjectionMask::columns(b.parquet_schema(), names.iter().copied());
    b.with_projection(mask).build().unwrap().map(move |b| b.unwrap_or_else(|e| unreadable(p, &e)))
}

/// These rows of a month file, whole; few at a time, because one row can hold several MB.
fn pick(p: &Path, rows: impl Iterator<Item = usize>) -> impl Iterator<Item = RecordBatch> {
    let b = month_reader(p);
    let total = b.metadata().file_metadata().num_rows() as usize;
    let rows = RowSelection::from_consecutive_ranges(rows.map(|r| r..r + 1), total);
    b.with_batch_size(128).with_row_selection(rows).build().unwrap().map(move |b| b.unwrap_or_else(|e| unreadable(p, &e)))
}

fn col<'a, T: 'static>(b: &'a RecordBatch, name: &str) -> &'a T {
    b.column_by_name(name).and_then(|c| c.as_any().downcast_ref::<T>()).unwrap_or_else(|| panic!("no column {name}"))
}

/// The streams are text, tools and thinking: no two names are of one length.
fn key(b: &RecordBatch, i: usize) -> Key {
    (col::<StringArray>(b, "s").value(i).len(), col::<Int64Array>(b, "h").value(i), col::<Int64Array>(b, "idx").value(i))
}

fn text<'a>(b: &'a RecordBatch, name: &str, i: usize) -> &'a str {
    let c = col::<StringArray>(b, name);
    if c.is_null(i) { "" } else { c.value(i) }
}

fn hash(x: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    x.hash(&mut h);
    h.finish()
}

/// The kinds OUT was indexed with; none when a run of it read every kind.
fn kinds(out: &Path) -> Result<Vec<String>, String> {
    let runs: Vec<Vec<String>> = scanlog::read(out)?.iter().filter(|e| e["job"] == "index")
        .map(|e| serde_json::from_value(e["kind"].clone()).unwrap_or_default()).collect();
    Ok(if runs.iter().any(|k| k.is_empty()) { vec![] } else { runs.concat() })
}

pub fn carry(old: &Path, out: &Path, threads: usize, dry_run: bool) -> Result<Carried, String> {
    if old.is_dir() && fs::canonicalize(old).ok() == fs::canonicalize(out).ok() {
        return Err("the older index and --out are the same folder".into());
    }
    // its rows are picked by their place in the month files, which are opened again for it: no run may write them between
    let _old = crate::try_lock_to_read(old)?;
    let months = |dir| manifest::months_in(dir).into_iter().collect::<BTreeSet<String>>();
    let (theirs, ours) = (months(old), months(out));
    if theirs.is_empty() {
        return Err(format!("no month files in {}", old.display()));
    }
    // empty when no transcript is left on disk: the older index is all there is then
    if !out.join("_state.tsv").is_file() {
        return Err(format!("no {0}/_state.tsv (run `relic-scan run --out {0}` first)", out.display()));
    }
    if let Some((p, why)) = [old, out].into_iter().flat_map(|d| state::unreadable(d).chain(ledger::unreadable(d))).next() {
        return Err(format!("{} cannot be read: {why}", p.display()));
    }
    let st = state::load(out);
    // a file that OUT has read, maybe under another path: a home that moved, with a link to it in its old place
    let by_ino: HashMap<u64, (&String, &FileState)> = st.iter().map(|(p, s)| (s.ino, (p, s))).collect();
    let here = |p: &str| st.get_key_value(p).or_else(|| {
        let ino = fs::metadata(p).ok()?.ino();
        by_ino.get(&ino).copied().filter(|x| x.1.is_start_of(p))
    });
    // a row that OUT lost with a month's file would pass for one that today's rules do not give
    let (found, theirs_found) = (manifest::check(out, true)?, manifest::check(old, false)?);
    let missing = |found: &[manifest::Changed], of: &Path, older: bool| -> Vec<String> {
        let still = manifest::still_lack(of, found).into_iter().filter(|l| older || l.had()).map(|l| l.to_string());
        found.iter().filter(|c| c.lost()).map(|c| c.to_string()).chain(still).collect()
    };
    if let Some(l) = missing(&found, out, false).first() {
        return Err(format!("{}: {l}. Make a new index and carry this one into it, and what else you have of it", out.display()));
    }
    manifest::say_unread("carry", old);
    for l in missing(&theirs_found, old, true) {
        eprintln!("carry: {}: {l}. What no transcript on disk gives any more cannot be carried over", old.display());
    }
    manifest::say("carry", &found, false);
    let lacked = manifest::lack(out, &found);
    if !dry_run {
        manifest::take(out, "carry", &found, Some(old), &|| Ok(()))?;
    }
    let (kinds, days) = (kinds(out)?, range::Range::read(out));
    // of what kind or day the rows were that OLD had lost, nobody knows: they are missed where all of them would be
    let same_kinds = kinds.is_empty() || self::kinds(old).is_ok_and(|k| !k.is_empty() && k.iter().all(|k| kinds.contains(k)));
    let same_days = days.as_ref().is_none_or(|d| range::Range::read(old).is_some_and(|o| (&o.from, &o.to) == (&d.from, &d.to)));
    let mut theirs_lost = manifest::lack(old, &theirs_found);
    theirs_lost.retain(|m, _| same_kinds && (same_days || m != "undated" && days.as_ref().is_some_and(|d| d.holds_month(m))));
    let of = |lost: &manifest::All, dir| if lost.is_empty() { Knew::default() } else { Knew::of(dir) };
    let (knew, mine) = (of(&theirs_lost, old), of(&lacked, out));
    // the home of an agent can lie in that of another one: a run goes by the outer one, and its --root says which that is
    let of_kinds = |p: &str| kinds.is_empty() || {
        let mut homes = p.rsplit('/').skip(1).filter_map(scan::agent_kind).peekable();
        let is = |k: &str| kinds.iter().any(|x| x == k);
        if homes.peek().is_none() { is(engine::engine_of(p)) } else { homes.any(is) }
    };
    let (mut r, mut unread_in) = (Carried::default(), Folders::default());
    let (mut lost, mut known): (Vec<Lost>, HashSet<String>) = Default::default();
    let mut files: HashMap<String, usize> = HashMap::new();
    let mut file = |p: &str| files.get(p).copied().unwrap_or_else(|| {
        files.insert(p.to_string(), files.len());
        files.len() - 1
    });
    let mut lent: Vec<Lent> = vec![];
    let mut whose = meta::Sessions::default();
    let all: Vec<&String> = theirs.union(&ours).collect();
    // of a month that OLD has lost rows of: those here that OLD has not, though it had read their file, from before the loss was found
    let mut besides: Vec<HashSet<Key>> = vec![HashSet::new(); all.len()];
    for (m, name) in all.iter().enumerate() {
        let month = format!("{name}.parquet");
        let mut has = Has::default();
        let found = theirs_lost.get(*name).and_then(|l| chrono::DateTime::from_timestamp(l.at, 0)).map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        if ours.contains(*name) {
            let both = theirs.contains(*name);
            let more = if both || found.is_some() { &["sources", "machines"][..] } else { &[] };
            for b in columns(&out.join(&month), &[&["s", "h", "idx", "sid", "ts"], more, &RESPONSE].concat()) {
                known.extend(col::<StringArray>(&b, "sid").iter().flatten().map(str::to_string));
                if more.is_empty() {
                    continue;
                }
                let copies = parse::merge::Copies::new(&b);
                if let Some(found) = &found {
                    let theirs = |i: &usize| text(&b, "ts", *i) <= found.as_str() && copies.at(*i).any(|c| knew.has(c, here(c.0).map(|x| x.1)));
                    besides[m].extend((0..b.num_rows()).filter(theirs).map(|i| key(&b, i)));
                }
                if !both {
                    continue;
                }
                for i in 0..b.num_rows() {
                    let (k, sid, (of, tokens)) = (key(&b, i), text(&b, "sid", i), response(&b, i));
                    has.rows.insert(k, of);
                    has.times.push(hash((sid, text(&b, "ts", i))));
                    has.sessions.extend(copies.at(i).filter_map(|c| whose.of(c.0, sid)).map(|s| hash((k, s))));
                    if let Some(t) = tokens {
                        has.tokens.insert(of.0, t);
                    }
                }
            }
        }
        if !theirs.contains(*name) {
            continue;
        }
        let (first, mut at) = (lost.len(), 0);
        for b in columns(&old.join(&month), &[&["s", "h", "idx", "sid", "ts", "ts_th", "sources", "machines"], &RESPONSE[..]].concat()) {
            let copies = parse::merge::Copies::new(&b);
            for i in 0..b.num_rows() {
                let (k, row) = (key(&b, i), at + i);
                let had = text(&b, "sid", i);
                if has.rows.contains_key(&k) {
                    besides[m].remove(&k);
                    lent.extend(has.lacks(k, (m, row, k.1), (&b, i), &mut whose, &mut file));
                    continue;
                }
                let from: Vec<&str> = copies.at(i).map(|c| c.0).collect();
                if days.as_ref().is_some_and(|d| !d.keeps(text(&b, "ts_th", i))) || !kinds.is_empty() && !from.iter().any(|p| of_kinds(p)) {
                    r.unread += 1;
                    from.first().into_iter().for_each(|p| unread_in.add(p));
                    continue;
                }
                let back = copies.at(i).any(|c| mine.has(c, None));
                let sid = sid_today(had, from.iter().min().unwrap_or(&""));
                let when = hash((sid, text(&b, "ts", i)));
                let id = response(&b, i).0.0;
                lost.push(Lost { month: m, row, h: k.1, sid: sid.into(), when, files: from.into_iter().map(&mut file).collect(), id, back });
            }
            at += b.num_rows();
        }
        // not missing: OUT has the message from another line, another copy of the session
        let asked: HashSet<u64> = lost[first..].iter().map(|l| l.when).collect();
        let near = (0..has.times.len()).filter(|&i| asked.contains(&has.times[i]));
        let mut said: HashMap<[u8; 16], Option<Key>> = HashMap::new();
        if !asked.is_empty() && !has.times.is_empty() {
            pick(&out.join(&month), near).for_each(|b| said.extend(parse::merge::says(&b).into_iter().enumerate().map(|(i, says)| (says, Some(key(&b, i))))));
        }
        let mine = lost.split_off(first);
        let rows: Vec<usize> = mine.iter().map(|l| l.row).collect();
        let mut mine = mine.into_iter();
        for b in pick(&old.join(&month), rows.into_iter()) {
            for (i, (says, l)) in parse::merge::says(&today(&b, "", |_, _| true)).into_iter().zip(&mut mine).enumerate() {
                match said.entry(says) {
                    Entry::Occupied(o) => {
                        if let Some(k) = o.get() {
                            besides[m].remove(k);
                        }
                        lent.extend(o.get().and_then(|k| has.lacks(k, (m, l.row, l.h), (&b, i), &mut whose, &mut file)));
                    }
                    Entry::Vacant(v) => {
                        v.insert(None);
                        lost.push(l);
                    }
                }
            }
        }
    }
    lent.sort_by_key(|l| (l.month, l.row)); // as they are picked
    // what to look for in each file the missing rows came from
    let mut want: Vec<HashSet<i64>> = vec![HashSet::new(); files.len()];
    lost.iter().for_each(|l| l.files.iter().for_each(|&f| { want[f].insert(l.h); }));
    lent.iter().for_each(|l| l.files.iter().for_each(|&f| { want[f].insert(l.h); }));
    let mut paths = vec![String::new(); want.len()];
    files.into_iter().for_each(|(p, f)| paths[f] = p);
    // an archived rollout (.zst) is read whole or not at all, and its offset is its compressed size
    let end = |p: &str| here(p).map_or(0, |x| if p.ends_with(".zst") { u64::MAX } else { x.1.ctx.offset });
    let looks = ledger::each_path(&paths, threads, |f, p| if want[f].is_empty() { Look::Gone } else { look(p, &want[f], end(p)) });
    // what the files that are gone said of their sessions; and of one that OUT has read, what its lines do not say any more
    let had = state::load_gone(out);
    let mut left = state::load_gone(old);
    let of_old = state::load(old);
    of_old.iter().for_each(|(p, s)| state::put(&mut left, p, s.clone(), state::then));
    state::as_its_original(&mut left, &of_old);
    // a file has lost lines when OLD read a version of it that no file of its session begins with now, whatever that is called
    let had_more: HashSet<&str> = lent.iter().flat_map(|l| &l.of).map(|&f| paths[f].as_str()).collect();
    let versions = if had_more.is_empty() { ledger::Ledger::default() } else { ledger::load_of(old, |v| had_more.contains(v.path.as_str())) };
    let still = knew::still(&versions, &st, threads);
    let less: HashSet<&str> = versions.by_first.values().flatten().filter(|v| !still.contains(&(v.lines, v.chain))).map(|v| v.path.as_str()).collect();
    let mut gone: Vec<Vec<usize>> = vec![vec![]; all.len()];
    let mut back = vec![0; all.len()];
    // a response of which a row is gone: its files had more of it, also when no ledger says so
    let (mut sessions, mut cut) = (HashSet::new(), HashSet::new());
    for l in &lost {
        let one = |is: &dyn Fn(&Look) -> bool| l.files.iter().find(|&&f| is(&looks[f]));
        if one(&|x| matches!(x, Look::Holds(read, _) if read.contains(&l.h))).is_some() {
            r.read += 1;
        } else if let Some(&f) = one(&|x| matches!(x, Look::Holds(_, unread) if unread.contains(&l.h))) {
            r.unread += 1;
            unread_in.add(&paths[f]);
        } else {
            r.gone += 1;
            gone[l.month].push(l.row);
            back[l.month] += u64::from(l.back);
            cut.extend(l.files.iter().map(|&f| (f, l.id)));
            if !known.contains(&l.sid) {
                sessions.insert(&l.sid);
            }
        }
    }
    r.sessions = sessions.len() as u64;
    let since = theirs_lost.keys().map(|m| range::begins(m)).min();
    let no_more = since.and_then(|t| knew::no_more(old, &st, t, threads));
    let older = manifest::Older::of(old);
    let at = |name: &str| all.iter().position(|n| *n == name);
    let lacks = manifest::after_carry(out, lacked, theirs_lost, &older, &|name| {
        let (here, came) = at(name).map_or((0, 0), |m| (besides[m].len() as u64, back[m]));
        manifest::Seen { here, came, whole: no_more.is_none_or(|t| t < range::begins(name)) }
    });
    r.lacks = manifest::as_list(lacks.clone());
    r.unread_in = unread_in.most();
    let is_gone = |f: usize, h: i64| match &looks[f] {
        Look::Gone => true,
        Look::Holds(read, unread) => !read.contains(&h) && !unread.contains(&h),
    };
    lent.iter_mut().for_each(|l| {
        l.files.retain(|&f| is_gone(f, l.h));
        l.of.retain(|&f| less.contains(paths[f].as_str()) || l.id != 0 && cut.contains(&(f, l.id)));
    });
    lent.retain(|l| !l.files.is_empty() || !l.of.is_empty());
    // the first of its files says whose a row of Codex is: without it these would be messages of the fork alone, beside those that are here
    for l in &mut lent {
        let says = |f: usize| Some(paths[f].as_str()).filter(|p| engine::engine_of(p) == "codex").map(engine::session_in_name);
        if l.files.iter().chain(&l.of).copied().min_by_key(|&f| &paths[f]).map(says) != Some(says(l.first)) {
            l.files.push(l.first);
        }
    }
    r.lent = lent.len() as u64;
    // the longest version of each file that said more: with it the next index that takes this one over sees that it has lost lines
    let of: HashSet<&str> = lent.iter().flat_map(|l| &l.of).map(|&f| paths[f].as_str()).collect();
    let mut knew: BTreeMap<&str, &ledger::Version> = BTreeMap::new();
    for v in versions.by_first.values().flatten().filter(|v| of.contains(v.path.as_str()) && !still.contains(&(v.lines, v.chain))) {
        knew.entry(&v.path).and_modify(|has| if v.lines > has.lines { *has = v }).or_insert(v);
    }
    let mut kept = state::Gone::new();
    for (p, of) in left {
        if !of_kinds(&p) {
            continue;
        }
        let (p, now) = here(&p).map_or((p.as_str(), None), |(q, s)| (q.as_str(), Some(s)));
        for mut s in of {
            s.ctx.meta.drop_format_number();
            if s.asks_whose(p) && s.is_start_of(p) && let Some(said) = parse::told(p, s.ctx.lines) {
                s.ctx = s.ctx.saying(said);
            }
            // the file as OUT knows it, while it was of this session
            let is = |h: &&FileState| h.is_one_with(&s, p);
            let knows = had.get(p).into_iter().flatten().rfind(is).into_iter().chain(now.filter(is)).cloned().reduce(state::then);
            let news = match (now, knows) {
                (Some(now), Some(h)) if is(&now) => {
                    // where it began: OUT has read the whole file, and an older version could have it wrong (its states have no
                    // hash of the end). When the file has lost its beginning, or OLD is of today, OLD knows
                    let cut = ![0, h.ctx.first].contains(&s.ctx.first) && h.ctx.first != 0;
                    let mut known = h.ctx.meta.clone();
                    if s.ctx.oldest_ms.zip(h.ctx.oldest_ms).map_or(cut, |(s, h)| s < h) {
                        (known.cwd, known.via) = Default::default(); // what OUT knows is of a later beginning
                    }
                    s.ctx.meta = std::mem::take(&mut s.ctx.meta).beyond(&known, s.tail_hash.is_some() || cut);
                    // its last line was later: gone, unless it is one of those that OUT has yet to read
                    s.ctx.meta != Default::default() || s.ctx.last_ms > h.ctx.last_ms && !(s.is_start_of(p) && state::has_more(p, now.ctx.offset))
                }
                (now, h) => (now.is_some() || fs::File::open(p).is_err())
                    && h.is_none_or(|h| state::both(s.clone(), h.clone()).ctx.meta != h.ctx.meta || s.ctx.last_ms > h.ctx.last_ms),
            };
            if news {
                state::put(&mut kept, p, s, state::both);
            }
        }
    }
    let mut left = kept;
    state::drop_copies(&mut left, &had, &st);
    r.files = left.values().map(Vec::len).sum::<usize>() as u64;
    // an index that has no row yet takes the name of the one whose rows it gets
    let was = crate::agents_of(old);
    let agent = crate::agents_of(out).into_iter().chain(was.iter().cloned()).next().unwrap_or_else(crate::default_agent);
    r.renamed = Some(was).filter(|was| was.iter().any(|w| *w != agent)).map(|was| (was, agent.clone()));
    if dry_run {
        return Ok(r);
    }
    let (parts, mut merged) = (out.join("_parts"), vec![]);
    let _ = fs::remove_dir_all(&parts);
    let scratch = parse::Scratch(parts.clone());
    for (m, (name, rows)) in all.iter().zip(&gone).enumerate() {
        let lent: Vec<&Lent> = lent.iter().filter(|l| l.month == m).collect();
        if rows.is_empty() && lent.is_empty() {
            continue;
        }
        let (month, part) = (old.join(format!("{name}.parquet")), parts.join(name));
        crate::make_dir(out, &format!("_parts/{name}")).unwrap_or_else(|e| panic!("cannot make {}: {e}", part.display()));
        if !rows.is_empty() {
            write_part(&month, rows, &part.join("carry.arrow"), |b, _| today(b, &agent, |_, _| true));
        }
        if !lent.is_empty() {
            write_part(&month, &lent.iter().map(|l| l.row).collect::<Vec<_>>(), &part.join(LENT), |b, at| {
                let b = today(b, &agent, |i, p| lent[at + i].files.iter().chain(&lent[at + i].of).any(|&f| paths[f] == p));
                only_response(b, |i| !lent[at + i].of.is_empty())
            });
        }
        merged.push(parse::merge_month(&parts, name, out, &agent));
    }
    manifest::begin_carry(out, old);
    if ledger::exists(out) {
        ledger::append(out, &knew.into_values().map(|v| (v.clone(), ledger::KNEW)).collect::<Vec<_>>())?;
    }
    parse::publish(out, &merged);
    drop(scratch);
    // what somebody else did to a month meanwhile is counted on top of it
    let changed = manifest::keep(out, lacks, older, &|name| at(name).map_or(0, |m| gone[m].len() as u64)).and_then(|_| manifest::placed(out, "carry", false, &|| Ok(())))
        .map_err(|e| format!("{e}. Give this carry again: what is here already stays"))?;
    if !changed.is_empty() {
        r.lacks = manifest::lost(out);
    }
    state::keep_gone(out, left, &st, state::both);
    manifest::end_carry(out, old);
    meta::build(out, &agent, &st, threads);
    map::build(out, &agent);
    Ok(r)
}

#[cfg(test)]
#[path = "carry_tests.rs"]
pub(crate) mod tests;
