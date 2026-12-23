//! The merge: one month's existing file + this run's raw parts -> one truth file, copies folded.

use std::collections::hash_map::Entry;
use std::rc::Rc;

use super::*;

/// Rows per Arrow batch when a month is written (see merge_month); RELIC_SCAN_BATCH_ROWS changes it (tests, memory).
fn batch_rows() -> usize {
    std::env::var("RELIC_SCAN_BATCH_ROWS").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(50_000)
}

/// Text bytes per Arrow batch (all string columns of a row added up): a batch is cut at whichever comes first, batch_rows()
/// rows or batch_bytes() bytes. It is a second copy of its rows, so it is small (#150). One Arrow string array holds at most
/// 2 GiB (i32 offsets); 50,000 rows of big tool output passed that on m5 on 2026-11-23 ("byte array offset overflow").
/// RELIC_SCAN_BATCH_BYTES changes it (tests).
pub(super) fn batch_bytes() -> usize {
    std::env::var("RELIC_SCAN_BATCH_BYTES").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(8 << 20)
}

/// Text bytes per row group of a month file, before compression. A reader may ask for a whole column chunk in one read,
/// and macOS refuses a read of 2 GiB or more (EINVAL): a month written as one group had a 3.17 GiB `body` chunk that
/// DuckDB could not read (#89). The cap is on all columns together: a chunk is at most its group's text plus a few
/// bytes per value, so 256 MiB stays far below that whatever the text is, also for a reader that joins neighbouring
/// chunks, and it keeps small what a reader holds that takes a group per thread.
/// RELIC_SCAN_GROUP_BYTES changes it (tests).
fn group_bytes() -> usize {
    std::env::var("RELIC_SCAN_GROUP_BYTES").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(256 << 20)
}

/// RELIC_SCAN_DAY_GROUPS=1: a row group never holds rows of two Bangkok days, so a later run can copy the days it does not
/// touch (#99). Off until that is timed on a big store.
fn day_groups() -> bool {
    std::env::var("RELIC_SCAN_DAY_GROUPS").is_ok_and(|v| v == "1")
}

/// RELIC_SCAN_PARTIAL_MERGE=1: a run decodes only the days of the month its new rows can change and copies the row
/// groups of the other days as they are (merge_month_partial, #99). It writes day groups too. Off until timed on a big store.
fn partial_merge() -> bool {
    std::env::var("RELIC_SCAN_PARTIAL_MERGE").is_ok_and(|v| v == "1")
}

/// Rows of a month file decoded at a time: a row can hold several MB, and one Arrow string array at most 2 GiB.
const READ_ROWS: usize = 256;

/// About what the merge of a month holds at once: the text of its rows (`text` bytes in the `rows` new ones, and what the
/// month file has), 700 bytes beside it for each row, the row group being written, packed, and the files the rows of the
/// month file stand in: a line in many dated copies of a home names each of them.
pub(super) fn need(month: &str, out: &Path, mut rows: u64, mut text: u64) -> u64 {
    let mut sources = 0;
    let file = fs::File::open(out.join(format!("{month}.parquet"))).ok();
    if let Some(old) = file.and_then(|f| parquet::file::metadata::ParquetMetaDataReader::new().parse_and_finish(&f).ok()) {
        for g in old.row_groups() {
            rows += g.num_rows() as u64;
            for c in g.columns() {
                let bytes = c.unencoded_byte_array_data_bytes().unwrap_or(c.uncompressed_size()) as u64;
                match c.column_path().parts()[0].as_str() {
                    "text" | "body" => text += bytes,
                    "sources" => sources += bytes,
                    _ => {}
                }
            }
        }
    }
    text + sources + rows * 700 + text.min(group_bytes() as u64) / 4 + (32 << 20)
}

/// Split 0..n into ranges of at most `max_rows` rows and at most `max_bytes` bytes (by `size(i)`); a single row larger
/// than `max_bytes` gets a range of its own.
pub(super) fn byte_chunks(n: usize, size: impl Fn(usize) -> usize, max_rows: usize, max_bytes: usize) -> Vec<std::ops::Range<usize>> {
    let mut out = vec![];
    let (mut start, mut bytes) = (0, 0usize);
    for i in 0..n {
        let b = size(i);
        if i > start && (i - start >= max_rows || bytes + b > max_bytes) {
            out.push(start..i);
            start = i;
            bytes = 0;
        }
        bytes += b;
    }
    if start < n {
        out.push(start..n);
    }
    out
}


/// One candidate copy of a truth row, from the existing month file or from a new raw part. A merge holds one for every row
/// of the month, so what many rows say (`Word`: an agent, a session id, a path) is kept once.
struct Cand {
    s: Word, h: i64, idx: i64, engine: Option<Word>, role: Option<Word>, typ: Option<Word>, sid: Option<Word>,
    ts: Option<String>, ts_th: Option<String>, text: Option<String>, kind: Option<Word>, call_id: Option<String>,
    name: Option<Word>, body: Option<String>, err: Option<bool>, red: Option<Word>,
    model: Option<Word>, msg_id: Option<String>,
    first: (Word, i64), // the copy's (file, line): the lowest wins, so incremental == cold
    from: Vec<(Word, i64)>, // the list a row of a month file came with
    lent: bool,             // another line of a message that is here: it stays behind that
}

/// Tokens of an API response: out, in, cache read, cache write.
type Tokens = [Option<i64>; 4];

type Word = Rc<str>;

#[derive(Default)]
struct Words(std::collections::HashSet<Word>);

impl Words {
    fn of(&mut self, s: &str) -> Word {
        if let Some(w) = self.0.get(s) {
            return w.clone();
        }
        let w: Word = s.into();
        self.0.insert(w.clone());
        w
    }
    fn opt(&mut self, a: &StringArray, i: usize) -> Option<Word> {
        (!a.is_null(i)).then(|| self.of(a.value(i)))
    }
}

/// The files that this run read, by the hash of each line they hold: such a file is a source of every row of the line. The list
/// a row of a month file came with is of that row alone (Cand::from): a copy that says the same as one row of a line, like an
/// empty thinking block at the same time, can differ in the others.
#[derive(Default)]
struct Sources {
    of: HashMap<i64, Vec<(Word, i64)>>,
    words: Words,
}

impl Sources {
    fn add(&mut self, h: i64, file: &str, line: i64) -> Word {
        let file = self.words.of(file);
        let v = self.of.entry(h).or_insert_with(|| Vec::with_capacity(1));
        match v.last_mut() {
            Some(x) if Rc::ptr_eq(&x.0, &file) => x.1 = x.1.min(line), // the rows of one line come one after the other
            _ => v.push((file.clone(), line)),
        }
        file
    }
    /// The files of a candidate, as they were read.
    fn at<'a>(&'a self, c: &'a Cand) -> impl Iterator<Item = &'a (Word, i64)> {
        c.from.iter().chain(self.of.get(&c.h).into_iter().flatten())
    }
}

pub(super) fn col_str<'a>(b: &'a RecordBatch, name: &str) -> &'a StringArray {
    b.column_by_name(name).unwrap().as_any().downcast_ref::<StringArray>().unwrap()
}

pub(super) fn s_opt(a: &StringArray, i: usize) -> Option<String> {
    if a.is_null(i) { None } else { Some(a.value(i).to_string()) }
}

/// A month file that cannot be read stops the run, which says its name and the way on: until then every run stops.
pub(crate) fn unreadable(p: &Path, why: &dyn std::fmt::Display) -> ! {
    panic!("{}", crate::manifest::way_on(p, why))
}

pub(crate) type Month = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder<fs::File>;

/// Open a month file. Its columns come as this program writes them, also when another tool wrote the file: strings that are large
/// ones, views or a dictionary to that tool are the same in the file. Err: it is no Parquet file, or a column is missing or of
/// another kind. The columns from `model` on came later, and the names in `machines` are in the sources as well: NULL without them.
pub(crate) fn open_month(p: &Path) -> Result<Month, String> {
    let as_stored = parquet::arrow::arrow_reader::ArrowReaderOptions::new().with_skip_arrow_metadata(true);
    let b = fs::File::open(p).map_err(|e| e.to_string()).and_then(|f| Month::try_new_with_options(f, as_stored).map_err(|e| e.to_string()))?;
    for want in month_schema().fields() {
        let n = want.name();
        match (b.schema().field_with_name(n).map(|has| has.data_type().clone()), want.data_type()) {
            (Ok(DataType::List(has)), DataType::List(want)) if has.data_type() == want.data_type() => {}
            (Ok(has), want) if has == *want => {}
            (Ok(has), _) => return Err(format!("the column {n} is of the type {has}")),
            (Err(_), _) if ["machines", "model", "msg_id", "out_tokens", "in_tokens", "cache_read", "cache_write"].contains(&n.as_str()) => {}
            (Err(_), _) => return Err(format!("it has no column {n}")),
        }
    }
    Ok(b)
}

pub(crate) fn month_reader(p: &Path) -> Month {
    open_month(p).unwrap_or_else(|e| unreadable(p, &e))
}

/// The copies of the rows of a month file: its `sources`, "agent:path:line" each.
pub(crate) struct Copies<'a> {
    of: &'a ListArray,
    files: &'a StringArray,
    names: Option<(&'a ListArray, &'a StringArray)>,
}

impl<'a> Copies<'a> {
    pub(crate) fn new(b: &'a RecordBatch) -> Self {
        let list = |n: &str| {
            let l = b.column_by_name(n)?.as_any().downcast_ref::<ListArray>()?;
            Some((l, l.values().as_any().downcast_ref::<StringArray>()?))
        };
        let (of, files) = list("sources").expect("the sources of a month, a list of strings");
        Copies { of, files, names: list("machines") }
    }
    /// (path, line) of each copy of row i. The agent is one of the row's own `machines`: a month can have rows from a time when
    /// a run took the machine's name of the day (#148), and an index made with a relative --root has paths without a slash.
    pub(crate) fn at(&self, i: usize) -> impl Iterator<Item = (&'a str, &'a str)> {
        let part = move |l: &'a ListArray, v: &'a StringArray| {
            let r = if l.is_null(i) { 0..0 } else { l.value_offsets()[i] as usize..l.value_offsets()[i + 1] as usize };
            r.filter(|&j| !v.is_null(j)).map(|j| v.value(j))
        };
        let names = self.names;
        part(self.of, self.files).filter_map(move |s| {
            let named = names.and_then(|(l, v)| part(l, v).find_map(|n| s.strip_prefix(n)?.strip_prefix(':')));
            named.or_else(|| s.find(":/").map(|i| &s[i + 1..]))?.rsplit_once(':')
        })
    }
}

fn cands_from(b: &RecordBatch, srcs: &mut Sources, out: &mut dyn FnMut(Cand, Tokens)) {
    let (h, idx) = (b.column_by_name("h").unwrap().as_any().downcast_ref::<Int64Array>().unwrap(),
                    b.column_by_name("idx").unwrap().as_any().downcast_ref::<Int64Array>().unwrap());
    let err = b.column_by_name("err").unwrap().as_any().downcast_ref::<BooleanArray>().unwrap();
    let c = |n: &str| col_str(b, n);
    let (s, eng, role, typ, sid, ts, tsth, text, kind, cid, name, body, red) =
        (c("s"), c("engine"), c("role"), c("type"), c("sid"), c("ts"), c("ts_th"), c("text"), c("kind"), c("call_id"), c("name"),
         c("body"), c("red"));
    // model, msg_id and out_tokens came later: a month written before them reads as NULL there
    let opt = |n: &str| b.column_by_name(n).map(|a| a.as_any().downcast_ref::<StringArray>().unwrap());
    let (model, msg_id) = (opt("model"), opt("msg_id"));
    let tok_col = |n: &str| b.column_by_name(n).map(|a| a.as_any().downcast_ref::<Int64Array>().unwrap());
    let toks = [tok_col("out_tokens"), tok_col("in_tokens"), tok_col("cache_read"), tok_col("cache_write")];
    // a row of a month has its copies in a list; a raw one is of one line. Another tool can add a column `file` to a month
    let raw = b.column_by_name("sources").is_none().then(|| (col_str(b, "file"), tok_col("line").unwrap()));
    let copies = raw.is_none().then(|| Copies::new(b));
    for i in 0..b.num_rows() {
        let hv = h.value(i);
        let mut from = vec![];
        let first = if let Some((file, line)) = raw {
            (srcs.add(hv, file.value(i), line.value(i)), line.value(i))
        } else {
            // an existing month row: its sources list holds every copy; its own copy is the lowest (file, line)
            from.extend(copies.iter().flat_map(|c| c.at(i)).map(|(f, l)| (srcs.words.of(f), l.parse().unwrap_or(i64::MAX))));
            from.iter().min().cloned().unwrap_or_else(|| (srcs.words.of(""), i64::MAX))
        };
        let w = &mut srcs.words;
        let of = engine::session_or_named(if sid.is_null(i) { "" } else { sid.value(i) }, &first.0);
        let tok = std::array::from_fn(|k| toks[k].and_then(|a| (!a.is_null(i)).then(|| a.value(i))));
        out(Cand {
            s: w.of(s.value(i)), h: hv, idx: idx.value(i), engine: w.opt(eng, i), role: w.opt(role, i), typ: w.opt(typ, i),
            sid: if of.is_empty() { w.opt(sid, i) } else { Some(w.of(of)) }, ts: s_opt(ts, i), ts_th: s_opt(tsth, i), text: s_opt(text, i), kind: w.opt(kind, i),
            call_id: s_opt(cid, i), name: w.opt(name, i), body: s_opt(body, i), err: if err.is_null(i) { None } else { Some(err.value(i)) },
            red: w.opt(red, i), model: model.and_then(|a| w.opt(a, i)), msg_id: msg_id.and_then(|a| s_opt(a, i)), first, from, lent: false,
        }, tok);
    }
}

/// `win` stays and `lose` folds into it: it takes the response id (its tokens follow the id) and the model only the other
/// copy knows. An earlier run wrote a Codex row before its token line came: the row read again brings them. Of two ids
/// the smaller one stays, so the order the copies were read in does not matter.
fn lend(win: &mut Cand, lose: &Cand) {
    if let Some(id) = &lose.msg_id && win.msg_id.as_ref().is_none_or(|w| id < w) {
        win.msg_id = Some(id.clone());
    }
    if win.model.is_none() {
        win.model = lose.model.clone();
    }
}

/// What a row says, as one key: text and thinking by (sid, s, role, ts, text); a tool row by (sid, s, ts, idx, kind,
/// call_id, name, body, err). Two rows with the same key are the same message, whichever line held them.
fn content_key(c: &Cand) -> [u8; 16] {
    let mut st = blake2b_simd::Params::new().hash_length(16).to_state();
    let mut put = |v: Option<&str>| {
        match v {
            Some(s) => st.update(&(s.len() as u64).to_le_bytes()).update(s.as_bytes()),
            None => st.update(&u64::MAX.to_le_bytes()),
        };
    };
    put(Some(&c.s));
    put(c.sid.as_deref());
    put(c.ts.as_deref());
    if &*c.s == "tools" {
        put(Some(&c.idx.to_string()));
        put(c.kind.as_deref());
        put(c.call_id.as_deref());
        put(c.name.as_deref());
        put(c.body.as_deref());
        put(c.err.map(|e| if e { "1" } else { "0" }));
    } else {
        put(c.role.as_deref());
        put(c.text.as_deref());
    }
    let mut k = [0u8; 16];
    k.copy_from_slice(st.finalize().as_bytes());
    k
}

/// content_key of each row of a batch of month rows.
pub(crate) fn says(b: &RecordBatch) -> Vec<[u8; 16]> {
    let mut keys = Vec::with_capacity(b.num_rows());
    cands_from(b, &mut Sources::default(), &mut |c, _| keys.push(content_key(&c)));
    keys
}

/// A month that is merged, in a file beside the one it is to replace. `publish` puts it there; without that it is removed.
pub(crate) struct Merged {
    pub month: String,
    pub rows: usize,
    /// rows of this run that went in
    pub copies: usize,
    part: Scratch,
    /// size and time of the file that was read, if there was one, from before it was compared with its entry
    was: Option<crate::manifest::Stamp>,
}

/// Put the merged months in their places. A run does this when all of them are written, so one that cannot be merged leaves
/// every month as it was. What comes is said first, for a run that ends before the seals are renewed (see manifest.rs).
pub(crate) fn publish(out: &Path, all: &[Merged]) {
    if all.is_empty() {
        return;
    }
    let place = |m: &Merged| out.join(format!("{}.parquet", m.month));
    // one that is gone was read whole before that, and is back with this
    if let Some(m) = all.iter().find(|m| crate::manifest::stamp(&place(m)).is_ok_and(|now| m.was != Some(now))) {
        panic!("{}. No month was put in its place", crate::manifest::meanwhile(&place(m)));
    }
    crate::manifest::announce(out, all.iter().map(|m| (m.month.as_str(), m.rows as u64, m.part.0.as_path(), m.was)));
    for (i, m) in all.iter().enumerate() {
        // atomic: readers see the old month or the new one, never half
        fs::rename(&m.part.0, place(m)).unwrap_or_else(|e| {
            panic!("cannot put {} in its place: {e}. {i} of {} months are in theirs, and no row is lost: the next run goes on from there", place(m).display(), all.len())
        });
    }
}

/// Fold one month: the existing out/<month>.parquet (if any) + this run's raw parts. Nothing is replaced yet.
pub(crate) fn merge_month(parts_dir: &Path, month: &str, out: &Path, agent: &str) -> Merged {
    let was = crate::manifest::before_merge(out, month).unwrap_or_else(|why| panic!("{why}. No month was put in its place"));
    if !partial_merge() {
        return merge_month_in_groups(parts_dir, month, out, agent, group_bytes(), day_groups(), was);
    }
    match merge_month_partial(parts_dir, month, out, agent, group_bytes(), was) {
        Some((m, p)) => {
            let again = if p.passes > 1 { format!(", decoded {} times", p.passes) } else { String::new() };
            eprintln!("  {month}: {} of {} row groups copied as they were{again}", p.copied, p.groups);
            m
        }
        None => merge_month_in_groups(parts_dir, month, out, agent, group_bytes(), true, was),
    }
}

/// The part with rows that the month has already: as an older index read them, for what only it still knows (carry.rs).
pub(crate) const LENT: &str = "lent.arrow";

/// This run's raw rows of a month; with each batch, whether it is of the part LENT. They are there, or something has taken them
/// away: the state would say that they were read.
fn read_parts(parts_dir: &Path, month: &str, mut each: impl FnMut(&RecordBatch, bool)) {
    let dir = parts_dir.join(month);
    for e in fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}: what this run read is gone", dir.display())) {
        let e = e.unwrap();
        for b in FileReader::try_new(fs::File::open(e.path()).unwrap(), None).unwrap() {
            each(&b.unwrap(), e.file_name() == LENT);
        }
    }
}

/// The rows read so far, one for each (s, h, idx): every copy of a line gives the same rows, and the first copy wins, the
/// lowest (file, line). They are folded as they are read, so a month is held once and not once per copy.
#[derive(Default)]
struct Rows {
    cands: Vec<Cand>,
    at: HashMap<(Word, i64, i64), usize>,
    srcs: Sources,
    /// each response's tokens, the largest any copy recorded
    tokens: HashMap<String, Tokens>,
    /// how many were read, all copies counted
    read: usize,
}

/// The rows that stay, in the file's order, with what the folded copies leave on them.
struct Folded {
    /// indexes into the candidates, sorted by (ts, s, h, idx)
    order: Vec<usize>,
    /// the candidates folded into a row by what it says: their sources go on the row
    also: HashMap<usize, Vec<usize>>,
    /// the tokens of a response, on the first of its rows
    first_of: HashMap<usize, Tokens>,
}

impl Rows {
    /// `lent`: a row that is here already keeps what it says. It takes the files, and the session when the lowest is one of them.
    /// When another line said the same, the two are folded at the end.
    fn add(&mut self, b: &RecordBatch, lent: bool) {
        let Rows { cands, at, srcs, tokens, read } = self;
        cands_from(b, srcs, &mut |mut c, tok| {
            *read += 1;
            if let (Some(id), true) = (&c.msg_id, tok[0].is_some()) {
                match tokens.get_mut(id) {
                    Some(t) => (0..4).for_each(|k| t[k] = t[k].max(tok[k])),
                    None => {
                        tokens.insert(id.clone(), tok);
                    }
                }
            }
            match at.entry((c.s.clone(), c.h, c.idx)) {
                Entry::Occupied(o) => {
                    let stays = &mut cands[*o.get()];
                    if lent && !c.from.is_empty() && c.first < stays.first {
                        (stays.first, stays.sid) = (c.first.clone(), c.sid.clone());
                    } else if !lent && c.first < stays.first {
                        std::mem::swap(stays, &mut c);
                    }
                    stays.from.append(&mut c.from);
                    lend(stays, &c);
                }
                Entry::Vacant(v) => {
                    v.insert(cands.len());
                    c.lent = lent;
                    cands.push(c);
                }
            }
        });
    }

    /// After the last `add`: one row per message. Two lines can hold the same message and differ elsewhere (a mirror or an
    /// archive copy that recorded another cwd), so their hashes differ; they are folded by what the row says, lowest copy
    /// first, and every copy's source is kept on the row that stays.
    fn fold(&mut self) -> Folded {
        self.at = HashMap::new();
        let cands = &mut self.cands;
        let mut same: HashMap<[u8; 16], usize> = HashMap::with_capacity(cands.len());
        let mut also: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut kept: Vec<usize> = (0..cands.len()).collect();
        let place = |c: &Cand| (c.lent, c.first.clone(), c.h, c.idx);
        kept.sort_by(|&a, &b| place(&cands[a]).cmp(&place(&cands[b])));
        for i in kept {
            match same.entry(content_key(&cands[i])) {
                Entry::Occupied(o) => {
                    let [stays, copy] = cands.get_disjoint_mut([*o.get(), i]).unwrap();
                    also.entry(*o.get()).or_default().push(i);
                    lend(stays, copy);
                }
                Entry::Vacant(v) => {
                    v.insert(i);
                }
            }
        }
        let mut order: Vec<usize> = same.into_values().collect();
        order.sort_by(|&a, &b| {
            let (x, y) = (&cands[a], &cands[b]);
            (x.ts.as_deref(), &*x.s, x.h, x.idx).cmp(&(y.ts.as_deref(), &*y.s, y.h, y.idx))
        });
        // one API response is several rows (one per content block, and every copy of its lines): its tokens stay on the first
        // of them only, so sum(out_tokens) counts each response once
        let first_of = order.iter().filter_map(|&i| self.tokens.remove(cands[i].msg_id.as_deref()?).map(|t| (i, t))).collect();
        Folded { order, also, first_of }
    }
}

fn month_schema() -> Arc<Schema> {
    let u = |n: &str| Field::new(n, DataType::Utf8, true);
    let list = |n: &str| Field::new(n, DataType::List(Arc::new(Field::new("item", DataType::Utf8, true))), true);
    Arc::new(Schema::new(vec![
        u("s"), Field::new("h", DataType::Int64, false), Field::new("idx", DataType::Int64, false), u("engine"), u("role"),
        u("type"), u("sid"), u("ts"), u("ts_th"), u("text"), u("kind"), u("call_id"), u("name"), u("body"),
        Field::new("err", DataType::Boolean, true), u("red"), list("machines"), list("sources"),
        u("model"), u("msg_id"), Field::new("out_tokens", DataType::Int64, true),
        Field::new("in_tokens", DataType::Int64, true), Field::new("cache_read", DataType::Int64, true), Field::new("cache_write", DataType::Int64, true),
    ]))
}

fn month_writer(tmp: &Path) -> ArrowWriter<fs::File> {
    let props = WriterProperties::builder().set_compression(Compression::ZSTD(ZstdLevel::try_new(1).unwrap())).build();
    ArrowWriter::try_new(fs::File::create(tmp).unwrap(), month_schema(), Some(props)).unwrap()
}

/// The Bangkok day of a row: its rows stand together, because the rows are in the order of `ts`.
fn day_of(c: &Cand) -> Option<&str> {
    c.ts_th.as_deref().and_then(|t| t.get(..10))
}

/// The folded rows, ready to be written: (rows of a batch as a range of `order`, is it the last batch of its row group).
struct Plan<'a> {
    cands: &'a [Cand],
    srcs: &'a Sources,
    f: &'a Folded,
    agent: &'a str,
    sizes: Vec<usize>,
}

impl<'a> Plan<'a> {
    fn new(Rows { cands, srcs, .. }: &'a Rows, f: &'a Folded, agent: &'a str) -> Self {
        // the month goes out in batches of at most batch_rows() rows AND batch_bytes() bytes
        let len = |o: &Option<String>| o.as_ref().map_or(0, |x| x.len());
        let word = |o: &Option<Word>| o.as_ref().map_or(0, |x| x.len());
        let mut plan = Plan { cands, srcs, f, agent, sizes: vec![] };
        let row_bytes = |i: usize| {
            let c = &cands[i];
            c.s.len() + word(&c.engine) + word(&c.role) + word(&c.typ) + word(&c.sid) + len(&c.ts) + len(&c.ts_th) + len(&c.text)
                + word(&c.kind) + len(&c.call_id) + word(&c.name) + len(&c.body) + word(&c.red) + word(&c.model) + len(&c.msg_id)
                + plan.files(i).iter().map(|(f, _)| agent.len() + f.len() + 22).sum::<usize>() // "agent:file:line", line <= 20 digits
        };
        plan.sizes = f.order.iter().map(|&i| row_bytes(i)).collect();
        plan
    }

    /// The files that row `i` stands in, by name, each with the lowest of its lines: its own, and those of the rows folded into it.
    fn files(&self, i: usize) -> Vec<(&'a str, i64)> {
        let folded = self.f.also.get(&i).into_iter().flatten();
        let mut v: Vec<(&str, i64)> = std::iter::once(&i).chain(folded).flat_map(|&j| self.srcs.at(&self.cands[j])).map(|(f, l)| (&**f, *l)).collect();
        v.sort_unstable();
        v.dedup_by_key(|x| x.0);
        v
    }

    /// The row groups of the rows `rows` of `order`, each as its batches. The row groups are cut first, by the text's own
    /// size, then each into batches. The writer's own byte limit (set_max_row_group_bytes) guarantees nothing: it writes
    /// the first batch of a group whole and splits later ones by the average row so far. A row larger than `group` is a
    /// group of its own; the writer also cuts at 1 Mi rows.
    fn groups(&self, rows: std::ops::Range<usize>, group: usize, by_day: bool) -> Vec<Vec<std::ops::Range<usize>>> {
        let day = |i: &usize| day_of(&self.cands[*i]);
        let mut out = vec![];
        let mut start = rows.start;
        for day_rows in self.f.order[rows].chunk_by(|a, b| !by_day || day(a) == day(b)) {
            for g in byte_chunks(day_rows.len(), |k| self.sizes[start + k], usize::MAX, group) {
                let g = start + g.start..start + g.end;
                out.push(byte_chunks(g.len(), |k| self.sizes[g.start + k], batch_rows(), batch_bytes())
                    .into_iter().map(|r| g.start + r.start..g.start + r.end).collect());
            }
            start += day_rows.len();
        }
        out
    }

    fn batch(&self, r: std::ops::Range<usize>, schema: &Arc<Schema>) -> RecordBatch {
        let (cands, agent, first_of) = (self.cands, self.agent, &self.f.first_of);
        let rows = &self.f.order[r];
        let strs = |f: &dyn Fn(&Cand) -> Option<&str>| -> ArrayRef {
            // the size is known: a buffer that grows is copied, and for a while there are two
            let bytes = rows.iter().map(|&i| f(&cands[i]).map_or(0, str::len)).sum();
            let mut b = StringBuilder::with_capacity(rows.len(), bytes);
            rows.iter().for_each(|&i| b.append_option(f(&cands[i])));
            Arc::new(b.finish())
        };
        let mut hb = Int64Builder::new();
        let mut ib = Int64Builder::new();
        let mut eb = BooleanBuilder::new();
        let mut machines = ListBuilder::new(StringBuilder::new());
        let mut sources = ListBuilder::new(StringBuilder::new());
        for &i in rows {
            let c = &cands[i];
            hb.append_value(c.h);
            ib.append_value(c.idx);
            eb.append_option(c.err);
            machines.values().append_value(agent);
            machines.append(true);
            for (f, l) in self.files(i) {
                sources.values().append_value(format!("{agent}:{f}:{l}"));
            }
            sources.append(true);
        }
        let cols: Vec<ArrayRef> = vec![
            strs(&|c| Some(&c.s)), Arc::new(hb.finish()), Arc::new(ib.finish()), strs(&|c| c.engine.as_deref()),
            strs(&|c| c.role.as_deref()), strs(&|c| c.typ.as_deref()), strs(&|c| c.sid.as_deref()), strs(&|c| c.ts.as_deref()),
            strs(&|c| c.ts_th.as_deref()), strs(&|c| c.text.as_deref()), strs(&|c| c.kind.as_deref()), strs(&|c| c.call_id.as_deref()),
            strs(&|c| c.name.as_deref()), strs(&|c| c.body.as_deref()), Arc::new(eb.finish()), strs(&|c| c.red.as_deref()),
            Arc::new(machines.finish()), Arc::new(sources.finish()), strs(&|c| c.model.as_deref()), strs(&|c| c.msg_id.as_deref()),
            Arc::new(rows.iter().map(|i| first_of.get(i).and_then(|t| t[0])).collect::<Int64Array>()),
            Arc::new(rows.iter().map(|i| first_of.get(i).and_then(|t| t[1])).collect::<Int64Array>()),
            Arc::new(rows.iter().map(|i| first_of.get(i).and_then(|t| t[2])).collect::<Int64Array>()),
            Arc::new(rows.iter().map(|i| first_of.get(i).and_then(|t| t[3])).collect::<Int64Array>()),
        ];
        RecordBatch::try_new(schema.clone(), cols).unwrap()
    }
}

/// merge_month with row groups of at most `group` text bytes, cut at each new day too if `by_day` (parameters, so tests
/// need no environment variable). `was`: what `before_merge` says of the month's file.
pub(super) fn merge_month_in_groups(parts_dir: &Path, month: &str, out: &Path, agent: &str, group: usize, by_day: bool, was: Option<crate::manifest::Stamp>) -> Merged {
    let mut rows = Rows::default();
    let existing = out.join(format!("{month}.parquet"));
    if was.is_some() {
        for b in month_reader(&existing).with_batch_size(READ_ROWS).build().unwrap() {
            rows.add(&b.unwrap_or_else(|e| unreadable(&existing, &e)), false);
        }
    }
    let had = rows.read;
    read_parts(parts_dir, month, |b, lent| rows.add(b, lent));
    let copies = rows.read - had;
    let f = rows.fold();
    let schema = month_schema();
    let tmp = Scratch(out.join(format!("{month}.parquet.part")));
    let mut w = month_writer(&tmp.0);
    let plan = Plan::new(&rows, &f, agent);
    for batches in plan.groups(0..f.order.len(), group, by_day) {
        for r in batches {
            w.write(&plan.batch(r, &schema)).unwrap();
        }
        w.flush().unwrap(); // closes the row group
    }
    w.into_inner().unwrap().sync_all().unwrap(); // the month is on disk before _state.tsv can point past it
    Merged { month: month.into(), rows: f.order.len(), copies, part: tmp, was }
}

/// What a partial merge did.
pub(super) struct Partial {
    /// row groups of the old file that went into the new one undecoded, and all row groups of the old file
    pub copied: usize,
    pub groups: usize,
    /// how often the old file was decoded: more than once when a response id was lost (d)
    pub passes: usize,
}

/// The day of each row group of a month file, and whether the group holds one of the hashes or response ids asked for.
/// None: a group holds rows of two days, or the days are not in order, so the file was not written in day groups.
fn scan_groups(file: &fs::File, hs: &std::collections::HashSet<i64>, ids: &std::collections::HashSet<String>) -> Option<Vec<(Option<String>, bool)>> {
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    let b = ParquetRecordBatchReaderBuilder::try_new(file.try_clone().unwrap()).ok()?;
    let mut left: Vec<usize> = b.metadata().row_groups().iter().map(|g| g.num_rows() as usize).collect();
    let mask = parquet::arrow::ProjectionMask::columns(b.parquet_schema(), ["h", "msg_id", "ts_th"]);
    let mut out: Vec<(Option<String>, bool)> = Vec::with_capacity(left.len());
    let (mut g, mut fresh) = (0, true);
    for batch in b.with_projection(mask).build().ok()? {
        let batch = batch.ok()?;
        let h = batch.column_by_name("h")?.as_any().downcast_ref::<Int64Array>()?;
        let (id, day) = (col_str(&batch, "msg_id"), col_str(&batch, "ts_th"));
        for i in 0..batch.num_rows() {
            while left[g] == 0 {
                (g, fresh) = (g + 1, true);
            }
            left[g] -= 1;
            let d = (!day.is_null(i)).then(|| day.value(i).get(..10)).flatten();
            if fresh {
                if out.last().is_some_and(|(last, _)| last.as_deref() > d) {
                    return None;
                }
                out.push((d.map(str::to_string), false));
                fresh = false;
            }
            let of = out.last_mut()?;
            if of.0.as_deref() != d {
                return None;
            }
            of.1 |= hs.contains(&h.value(i)) || (!id.is_null(i) && ids.contains(id.value(i)));
        }
    }
    (out.len() == left.len()).then_some(out)
}

/// merge_month that decodes only the days this run's rows can change, and copies the row groups of all other days as
/// compressed bytes. The result holds the rows a whole merge gives, in the same order. A day is decoded when
///   (a) a new row is of that day: rows that say the same (content_key, which holds `ts`) are of one day;
///   (b) it holds the hash of a new row: the same line read again, whatever time it has now;
///   (c) it holds the response id of a new row: the response's tokens stand on the first of its rows;
///   (d) it holds a response id that a row of a decoded day lost in the fold (the row took another copy's id, went into
///       another row, or stands on another day, the one a new copy of its line says): the tokens of that response may have
///       to move from a row there, or to it.
/// None: the month cannot be merged this way (no file yet, an older schema, not written in day groups); the caller
/// merges it whole, and nothing was written.
pub(super) fn merge_month_partial(parts_dir: &Path, month: &str, out: &Path, agent: &str, group: usize, was: Option<crate::manifest::Stamp>) -> Option<(Merged, Partial)> {
    use std::collections::{BTreeSet, HashSet};
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    use parquet::arrow::arrow_writer::compute_leaves;
    let existing = out.join(format!("{month}.parquet"));
    let file = fs::File::open(&existing).ok()?;
    let schema = month_schema();
    let old = parquet::file::metadata::ParquetMetaDataReader::new()
        .with_page_index_policy(parquet::file::metadata::PageIndexPolicy::Optional).parse_and_finish(&file).ok()?;
    if ParquetRecordBatchReaderBuilder::try_new(file.try_clone().unwrap()).ok()?.schema().fields() != schema.fields() {
        return None;
    }
    // what the new rows can touch
    let (mut copies, mut hs, mut asked, mut days) = (0, HashSet::new(), HashSet::new(), BTreeSet::new());
    read_parts(parts_dir, month, |b, _| cands_from(b, &mut Sources::default(), &mut |c, _| {
        copies += 1;
        hs.insert(c.h);
        days.insert(day_of(&c).map(str::to_string));
        asked.extend(c.msg_id);
    }));
    let of_group = scan_groups(&file, &hs, &asked)?;
    days.extend(of_group.iter().filter(|g| g.1).map(|g| g.0.clone()));
    let mut passes = 0;
    let (rows, f) = loop {
        passes += 1;
        let decode: Vec<usize> = (0..of_group.len()).filter(|&g| days.contains(&of_group[g].0)).collect();
        let mut rows = Rows::default();
        if !decode.is_empty() {
            let r = ParquetRecordBatchReaderBuilder::try_new(file.try_clone().unwrap()).ok()?.with_batch_size(READ_ROWS).with_row_groups(decode).build().ok()?;
            for b in r {
                rows.add(&b.ok()?, false);
            }
        }
        let had: Vec<(Option<String>, Option<Word>)> = rows.cands.iter().map(|c| (c.msg_id.clone(), day_of(c).map(|d| rows.srcs.words.of(d)))).collect();
        read_parts(parts_dir, month, |b, lent| rows.add(b, lent));
        let f = rows.fold();
        // (d): the ids the old rows no longer carry
        let mut stays = vec![false; had.len()];
        f.order.iter().filter(|&&i| i < had.len()).for_each(|&i| stays[i] = true);
        let lost: HashSet<String> = had.into_iter().enumerate()
            .filter(|(i, (id, day))| !stays[*i] || rows.cands[*i].msg_id != *id || day_of(&rows.cands[*i]) != day.as_deref())
            .filter_map(|x| x.1.0).filter(|id| !asked.contains(id)).collect();
        if lost.is_empty() {
            break (rows, f);
        }
        let more = scan_groups(&file, &HashSet::new(), &lost)?;
        asked.extend(lost);
        let n = days.len();
        days.extend(more.into_iter().filter(|g| g.1).map(|g| g.0));
        if days.len() == n {
            break (rows, f);
        }
    };
    let cands = &rows.cands;
    // the decoded days, each as a range of the folded rows; their order must be the order of the days
    let mut fresh_days: Vec<(Option<&str>, std::ops::Range<usize>)> = vec![];
    for rows in f.order.chunk_by(|&a, &b| day_of(&cands[a]) == day_of(&cands[b])) {
        let (d, start) = (day_of(&cands[rows[0]]), fresh_days.last().map_or(0, |x| x.1.end));
        if fresh_days.last().is_some_and(|x| x.0 >= d) || !days.contains(&d.map(str::to_string)) {
            return None;
        }
        fresh_days.push((d, start..start + rows.len()));
    }
    let tmp = Scratch(out.join(format!("{month}.parquet.part")));
    let (mut w, factory) = month_writer(&tmp.0).into_serialized_writer().unwrap();
    if w.schema_descr().root_schema() != old.file_metadata().schema() {
        return None;
    }
    let plan = Plan::new(&rows, &f, agent);
    let (mut copied, mut n_rows) = (0, f.order.len());
    let mut fresh_days = fresh_days.into_iter().peekable();
    let mut g = 0;
    while g < of_group.len() || fresh_days.peek().is_some() {
        // the next day: of the old file (if it is not decoded) or of the folded rows, whichever is earlier
        while g < of_group.len() && days.contains(&of_group[g].0) {
            g += 1;
        }
        let old_day = of_group.get(g).map(|x| x.0.as_deref());
        if let Some((_, r)) = fresh_days.next_if(|x| old_day.is_none_or(|o| x.0 < o)) {
            for batches in plan.groups(r, group, true) {
                let mut cols = factory.create_column_writers(w.flushed_row_groups().len()).unwrap();
                for b in batches {
                    let batch = plan.batch(b, &schema);
                    let mut col = cols.iter_mut();
                    for (field, array) in schema.fields().iter().zip(batch.columns()) {
                        for leaf in compute_leaves(field, array).unwrap() {
                            col.next().unwrap().write(&leaf).unwrap();
                        }
                    }
                }
                let mut rg = w.next_row_group().unwrap();
                for c in cols {
                    c.close().unwrap().append_to_row_group(&mut rg).unwrap();
                }
                rg.close().unwrap();
            }
        } else if g < of_group.len() {
            // as parquet-concat does: the column chunks as they are, with their page indexes
            let (meta, index) = (old.row_group(g), old.page_index());
            let mut rg = w.next_row_group().unwrap();
            for (k, column) in meta.columns().iter().enumerate() {
                rg.append_column(&file, parquet::column::writer::ColumnCloseResult {
                    bytes_written: column.compressed_size() as _, rows_written: meta.num_rows() as _, metadata: column.clone(),
                    bloom_filter: None, column_index: index.and_then(|p| p.column_index(g, k)).cloned(),
                    offset_index: index.and_then(|p| p.offset_index(g, k)).cloned(),
                }).unwrap();
            }
            rg.close().unwrap();
            (copied, n_rows, g) = (copied + 1, n_rows + meta.num_rows() as usize, g + 1);
        }
    }
    w.into_inner().unwrap().sync_all().unwrap(); // the month is on disk before _state.tsv can point past it
    Some((Merged { month: month.into(), rows: n_rows, copies, part: tmp, was }, Partial { copied, groups: of_group.len(), passes }))
}
