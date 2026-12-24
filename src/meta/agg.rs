//! One pass per month over the rows' sources, and its cache in OUT/meta/cache/YYYY-MM.tsv.

use super::*;


/// Rows by type, in this order: user text, assistant text, thinking, tool calls, tool results, tool errors
/// (errors are results with err = true, so they are also counted in results).
pub const TYPES: [&str; 6] = ["user_text", "assistant_text", "thinking", "tool_calls", "tool_results", "tool_errors"];

pub(super) fn types_of(s: &str, role: Option<&str>, kind: Option<&str>, err: bool) -> [i64; 6] {
    let mut t = [0; 6];
    match (s, role, kind) {
        ("text", Some("user"), _) => t[0] = 1,
        ("text", Some("assistant"), _) => t[1] = 1,
        ("thinking", _, _) => t[2] = 1,
        ("tools", _, Some("call")) => t[3] = 1,
        ("tools", _, Some("result")) => {
            t[4] = 1;
            t[5] = err as i64;
        }
        _ => {}
    }
    t
}

#[derive(Default, Clone)]
pub(super) struct Agg {
    pub(super) n_rows: i64,
    pub(super) text_rows: i64,
    pub(super) text_msgs: i64,
    pub(super) by: [i64; 6],
    pub(super) first_ts: Option<String>,
    pub(super) last_ts: Option<String>,
    /// of a file: the session id its rows carry
    pub(super) sid: String,
}

impl Agg {
    /// All rows of a file carry one id, but a fork may begin with rows of the session it came from: the id in its name wins.
    pub(super) fn says(&mut self, sid: &str, path: &str) {
        let named = |s: &str| base_of(path).contains(s);
        if self.sid != sid && !sid.is_empty() && (self.sid.is_empty() || named(sid) && !named(&self.sid)) {
            self.sid = sid.to_string();
        }
    }
    pub(super) fn ts(&mut self, ts: Option<&str>) {
        let Some(t) = ts.filter(|t| !t.is_empty()) else { return }; // a row of the undated month has an empty one
        if self.first_ts.as_deref().is_none_or(|f| t < f) {
            self.first_ts = Some(t.to_string());
        }
        if self.last_ts.as_deref().is_none_or(|l| t > l) {
            self.last_ts = Some(t.to_string());
        }
    }
    pub(super) fn add(&mut self, o: &Agg) {
        self.n_rows += o.n_rows;
        self.text_rows += o.text_rows;
        self.text_msgs += o.text_msgs;
        for (a, b) in self.by.iter_mut().zip(o.by) {
            *a += b;
        }
        self.ts(o.first_ts.as_deref());
        self.ts(o.last_ts.as_deref());
    }
}

/// What a session's model answers cost: tokens summed over its API responses (each once: the month file keeps a
/// response's tokens on one row) and the answers per model.
#[derive(Default, Clone, Debug, PartialEq)]
pub(super) struct Usage {
    pub(super) out: i64,
    pub(super) inp: i64,
    pub(super) cache_read: i64,
    pub(super) cache_write: i64,
    pub(super) models: BTreeMap<String, i64>,
}

impl Usage {
    pub(super) fn add(&mut self, o: &Usage) {
        self.out += o.out;
        self.inp += o.inp;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        for (m, n) in &o.models {
            *self.models.entry(m.clone()).or_default() += n;
        }
    }
    /// The models, the most answers first, and their answer counts.
    pub(super) fn ranked(&self) -> (Vec<String>, Vec<i64>) {
        let mut v: Vec<(&String, &i64)> = self.models.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        (v.iter().map(|x| x.0.clone()).collect(), v.iter().map(|x| *x.1).collect())
    }
}

/// The tokens one month file keeps for a response, and the model of its answer.
#[derive(Default, Clone, Debug, PartialEq)]
pub(super) struct Edge {
    pub(super) tok: [i64; 4], // out, in, cache read, cache write
    pub(super) model: Option<String>,
}

/// What the rows with one session id say of it: when they are, and a file they stand in.
#[derive(Default, Clone, Debug, PartialEq)]
pub(super) struct Named {
    pub(super) first_ts: Option<String>,
    pub(super) last_ts: Option<String>,
    pub(super) path: String,
}

impl Named {
    /// The file that says most is one whose path names the session: its own, or a subagent's in its folder.
    pub(super) fn add(&mut self, id: &str, path: &str, first: Option<&str>, last: Option<&str>) {
        if self.path != path && (self.path.is_empty() || (!path.contains(id), path) < (!self.path.contains(id), &self.path)) {
            self.path = path.to_string();
        }
        if let Some(t) = first.filter(|t| !t.is_empty()) && self.first_ts.as_deref().is_none_or(|f| t < f) {
            self.first_ts = Some(t.to_string());
        }
        if let Some(t) = last && self.last_ts.as_deref().unwrap_or("") < t {
            self.last_ts = Some(t.to_string());
        }
    }
}

/// One month's aggregates: per file path, and per session.
#[derive(Default)]
pub(super) struct MonthAgg {
    /// by the session id in the rows: a subagent's rows carry the id of the session it works for (#156)
    pub(super) sids: HashMap<String, Named>,
    /// session -> response id -> its tokens, for the responses of the month's first and last Bangkok day only. Each
    /// month file keeps a response's tokens on one of its rows, so a response with rows on both sides of a month's end
    /// is in two of them: Usages::add counts it once (#119). A response that ran longer than a day is not caught.
    pub(super) edges: HashMap<Key, HashMap<String, Edge>>,
    pub(super) files: HashMap<String, Agg>,
    pub(super) sessions: HashMap<Key, Agg>,
    pub(super) usage: HashMap<Key, Usage>,
}

/// What the rows of one session add up to while a month is read.
#[derive(Default)]
struct Sum {
    agg: Agg,
    usage: Usage,
    edges: HashMap<String, Edge>,
    /// its text messages, by msg_key
    msgs: HashSet<u64>,
}

/// The place in `sums` of the session that `k` stands for in `at`.
fn sum_of(at: &mut HashMap<String, usize>, sums: &mut Vec<Sum>, k: &str) -> usize {
    at.get(k).copied().unwrap_or_else(|| {
        at.insert(k.to_string(), sums.len());
        sums.push(Sum::default());
        sums.len() - 1
    })
}

/// msgkey for a text row is md5(to_json([s, role, ts, text])); count(DISTINCT msgkey) only needs a stable key of
/// (role, ts, text) with NULL kept apart from any string, so a length-prefixed blake2b-8 does the same job.
pub(super) fn msg_key(role: Option<&str>, ts: Option<&str>, text: Option<&str>) -> u64 {
    let mut st = blake2b_simd::Params::new().hash_length(8).to_state();
    for v in [role, ts, text] {
        match v {
            None => {
                st.update(&[0]);
            }
            Some(s) => {
                st.update(&[1]);
                st.update(&(s.len() as u64).to_le_bytes());
                st.update(s.as_bytes());
            }
        }
    }
    u64::from_le_bytes(st.finalize().as_bytes().try_into().unwrap())
}

pub(super) fn str_col<'a>(b: &'a RecordBatch, n: &str) -> &'a StringArray {
    b.column_by_name(n).unwrap().as_any().downcast_ref::<StringArray>().unwrap()
}

pub(super) fn opt(a: &StringArray, i: usize) -> Option<&str> {
    if a.is_null(i) { None } else { Some(a.value(i)) }
}

/// Is this Bangkok time on the first or the last day of its month?
pub(super) fn at_the_edge(ts_th: &str) -> bool {
    let n = |a: usize, b: usize| ts_th.get(a..b).and_then(|x| x.parse::<u32>().ok());
    let (Some(y), Some(m), Some(d)) = (n(0, 4), n(5, 7), n(8, 10)) else { return false };
    d == 1 || chrono::NaiveDate::from_ymd_opt(y as i32, m, d).is_some_and(|x| x.succ_opt().is_none_or(|t| t.format("%d").to_string() == "01"))
}

/// A session's usage over its months, a response that two months hold counted once: the larger of its tokens (as the
/// merge does inside a month) and one answer of its model.
#[derive(Default)]
pub(super) struct Usages<'a> {
    pub(super) sum: HashMap<&'a Key, Usage>,
    seen: HashMap<&'a Key, HashMap<String, Edge>>,
}

impl<'a> Usages<'a> {
    /// `of`: the session that a key of the month stands for.
    pub(super) fn add(&mut self, m: &'a MonthAgg, of: impl Fn(&'a Key) -> &'a Key) {
        for (k, u) in &m.usage {
            self.sum.entry(of(k)).or_default().add(u);
        }
        for (k, es) in &m.edges {
            let k = of(k);
            let seen = self.seen.entry(k).or_default();
            for (id, e) in es {
                let Some(s) = seen.get_mut(id) else {
                    seen.insert(id.clone(), e.clone());
                    continue;
                };
                let u = self.sum.entry(k).or_default();
                let twice: [i64; 4] = std::array::from_fn(|i| s.tok[i].min(e.tok[i]));
                u.out -= twice[0];
                u.inp -= twice[1];
                u.cache_read -= twice[2];
                u.cache_write -= twice[3];
                if let (Some(_), Some(model)) = (&s.model, &e.model)
                    && let Some(n) = u.models.get_mut(model) {
                    *n -= 1;
                    if *n == 0 {
                        u.models.remove(model);
                    }
                }
                s.tok = std::array::from_fn(|i| s.tok[i].max(e.tok[i]));
                s.model = s.model.take().or_else(|| e.model.clone());
            }
        }
    }
}

pub(super) fn month_agg(path: &Path) -> MonthAgg {
    let b = crate::parse::merge::month_reader(path);
    // model and the token columns came later: a month written before them has none
    let want = ["s", "sid", "role", "kind", "err", "ts", "ts_th", "text", "sources", "machines", "model", "msg_id", "out_tokens", "in_tokens", "cache_read",
                "cache_write"];
    let idx: Vec<usize> = want.iter().filter_map(|n| b.schema().index_of(n).ok()).collect();
    let mask = ProjectionMask::roots(b.parquet_schema(), idx);
    // few at a time: every thread holds the texts and the sources of so many rows, beside those of the others
    let rd = b.with_projection(mask).with_batch_size(2048).build().unwrap();
    let mut out = MonthAgg::default();
    /// Which sum the rows of a file go into: one, or that of the id each carries, and this one for a row with none.
    #[derive(Clone, Copy)]
    enum Into {
        One(usize),
        ById(usize),
        None,
    }
    let mut files: HashMap<String, (Agg, Into)> = HashMap::new();
    let (mut ids, mut names, mut sums): (HashMap<String, usize>, HashMap<String, usize>, Vec<Sum>) = Default::default();
    let mut touched: Vec<usize> = vec![];
    for batch in rd {
        let batch = batch.unwrap_or_else(|e| crate::parse::merge::unreadable(path, &e));
        let (s, role, ts, text) = (str_col(&batch, "s"), str_col(&batch, "role"), str_col(&batch, "ts"), str_col(&batch, "text"));
        let (sid, kind) = (str_col(&batch, "sid"), str_col(&batch, "kind"));
        let ts_th = str_col(&batch, "ts_th");
        let err = batch.column_by_name("err").unwrap().as_any().downcast_ref::<arrow::array::BooleanArray>().unwrap();
        let model = batch.column_by_name("model").map(|a| a.as_any().downcast_ref::<StringArray>().unwrap());
        let msg_id = batch.column_by_name("msg_id").map(|a| a.as_any().downcast_ref::<StringArray>().unwrap());
        let tok = |n: &str| batch.column_by_name(n).map(|a| a.as_any().downcast_ref::<Int64Array>().unwrap());
        let (t_out, t_in, t_cr, t_cw) = (tok("out_tokens"), tok("in_tokens"), tok("cache_read"), tok("cache_write"));
        let copies = crate::parse::merge::Copies::new(&batch);
        for i in 0..batch.num_rows() {
            let is_text = s.value(i) == "text";
            let t = opt(ts, i);
            let ty = types_of(s.value(i), opt(role, i), opt(kind, i), !err.is_null(i) && err.value(i));
            touched.clear();
            let id = match opt(sid, i).unwrap_or("") {
                "" => crate::engine::session_or_named("", copies.at(i).map(|c| c.0).min().unwrap_or("")),
                id => id,
            };
            for (p, _line) in copies.at(i) {
                if !files.contains_key(p) {
                    let into = match whose(p, tier_of(p)) {
                        Of::Name(id) => Into::One(sum_of(&mut ids, &mut sums, id)),
                        Of::Rows(name) => Into::ById(sum_of(&mut names, &mut sums, name)),
                        Of::Nobody => Into::None,
                    };
                    files.insert(p.to_string(), (Agg::default(), into));
                }
                let (fa, into) = files.get_mut(p).unwrap();
                fa.n_rows += 1;
                fa.text_rows += is_text as i64;
                for (a, b) in fa.by.iter_mut().zip(ty) {
                    *a += b;
                }
                fa.ts(t);
                fa.says(id, p);
                match out.sids.get_mut(id) {
                    Some(n) => n.add(id, p, t, t),
                    None if !id.is_empty() => out.sids.entry(id.to_string()).or_default().add(id, p, t, t),
                    None => {}
                }
                let k = match *into {
                    Into::One(k) => k,
                    Into::ById(k) => if id.is_empty() { k } else { sum_of(&mut ids, &mut sums, id) },
                    Into::None => continue,
                };
                if !touched.contains(&k) {
                    touched.push(k); // a row counts once per session, however many of its copies it holds
                }
            }
            // an answer: the row that carries its tokens, or an assistant text row with no response id (a
            // Codex response that was interrupted, or a transcript that records no tokens)
            let n = |c: Option<&Int64Array>| c.and_then(|a| (!a.is_null(i)).then(|| a.value(i))).unwrap_or(0);
            let has_tokens = t_out.is_some_and(|a| !a.is_null(i));
            let answer = has_tokens || (is_text && opt(role, i) == Some("assistant") && msg_id.is_none_or(|a| a.is_null(i)));
            let mdl = model.and_then(|a| opt(a, i)).filter(|m| !m.is_empty());
            let edge = msg_id.and_then(|a| opt(a, i)).filter(|_| has_tokens && opt(ts_th, i).is_some_and(at_the_edge));
            for &k in &touched {
                let Sum { agg: sa, usage: u, edges, msgs } = &mut sums[k];
                if has_tokens || answer {
                    u.out += n(t_out);
                    u.inp += n(t_in);
                    u.cache_read += n(t_cr);
                    u.cache_write += n(t_cw);
                    if let Some(id) = edge {
                        let e = Edge { tok: [n(t_out), n(t_in), n(t_cr), n(t_cw)], model: mdl.map(str::to_string) };
                        edges.insert(id.to_string(), e);
                    }
                    if let (true, Some(m)) = (answer, mdl) {
                        *u.models.entry(m.to_string()).or_default() += 1;
                    }
                }
                sa.n_rows += 1;
                sa.text_rows += is_text as i64;
                for (a, b) in sa.by.iter_mut().zip(ty) {
                    *a += b;
                }
                sa.ts(t);
                if is_text {
                    msgs.insert(msg_key(opt(role, i), t, opt(text, i)));
                }
            }
        }
    }
    out.files = files.into_iter().map(|(p, (a, _))| (p, a)).collect();
    for (k, i) in ids.into_iter().map(|(k, i)| (Key::Id(k), i)).chain(names.into_iter().map(|(k, i)| (Key::File(k), i))) {
        let Sum { mut agg, usage, edges, msgs } = std::mem::take(&mut sums[i]);
        if agg.n_rows == 0 {
            continue; // of a file whose rows all carry an id
        }
        agg.text_msgs = msgs.len() as i64;
        if usage != Usage::default() {
            out.usage.insert(k.clone(), usage);
        }
        if !edges.is_empty() {
            out.edges.insert(k.clone(), edges);
        }
        out.sessions.insert(k, agg);
    }
    out
}

// ---------- the month cache: OUT/meta/cache/YYYY-MM.tsv ----------

pub(super) fn stamp_of(p: &Path) -> String {
    let m = fs::metadata(p).unwrap();
    format!("{}\t{}.{}", m.size(), m.mtime(), m.mtime_nsec())
}

// NULL is written as \N: an empty ts is a real value (the undated month holds rows with ts = "")
pub(super) fn agg_tsv(a: &Agg) -> String {
    let by: Vec<String> = a.by.iter().map(|x| x.to_string()).collect();
    format!("{}\t{}\t{}\t{}\t{}\t{}", a.n_rows, a.text_rows, a.text_msgs, by.join("\t"), a.first_ts.as_deref().unwrap_or("\\N"),
            a.last_ts.as_deref().unwrap_or("\\N"))
}

pub(super) fn agg_from(c: &[&str]) -> Agg {
    let n = |i: usize| c[i].parse::<i64>().unwrap_or(0);
    let t = |i: usize| Some(c[i].to_string()).filter(|s| s != "\\N");
    Agg { n_rows: n(0), text_rows: n(1), text_msgs: n(2), by: std::array::from_fn(|j| n(3 + j)), first_ts: t(9), last_ts: t(10), sid: String::new() }
}

/// The cache format and the rules it was counted with: bump it when a path rule changes what a session is (#4: omp
/// subagents are sessions; #6: E lines; #7: I lines, a file's session id, and one session of a rollout and its archive; #9: a
/// session is counted by its id, see `whose`, and the last line is a hash of the others), so every month is counted again once.
const CACHE_V: &str = "#9";

/// The hash of the lines of a cache, one after the other.
struct Lines(blake2b_simd::State);

impl Lines {
    fn new() -> Lines {
        Lines(blake2b_simd::Params::new().hash_length(16).to_state())
    }
    fn add(&mut self, line: &str) {
        self.0.update(line.as_bytes()).update(b"\n");
    }
    fn end(&self) -> String {
        format!("END\t{}", self.0.finalize().to_hex())
    }
}

pub(super) fn save_cache(p: &Path, stamp: &str, agent: &str, m: &MonthAgg) {
    let tmp = crate::parse::Scratch(p.with_extension("tsv.part"));
    let mut w = std::io::BufWriter::new(fs::File::create(&tmp.0).unwrap());
    let mut all = Lines::new();
    let mut put = |l: std::fmt::Arguments| {
        let l = l.to_string();
        all.add(&l);
        writeln!(w, "{l}").unwrap();
    };
    // JSON: an id is text from a transcript
    let key = |k: &Key| match k {
        Key::Id(id) => format!("id\t{}", serde_json::json!(id)),
        Key::File(name) => format!("file\t{}", serde_json::json!(name)),
    };
    put(format_args!("{CACHE_V}\t{stamp}\t{agent}"));
    for (f, a) in &m.files {
        put(format_args!("F\t{f}\t{}\t{}", agg_tsv(a), serde_json::json!(a.sid)));
    }
    for (k, a) in &m.sessions {
        put(format_args!("S\t{}\t{}", key(k), agg_tsv(a)));
    }
    for (k, u) in &m.usage {
        put(format_args!("U\t{}\t{}\t{}\t{}\t{}\t{}", key(k), u.out, u.inp, u.cache_read, u.cache_write, serde_json::json!(u.models)));
    }
    for (k, es) in &m.edges {
        for (id, e) in es {
            put(format_args!("E\t{}\t{}", key(k), serde_json::json!([id, e.tok, e.model])));
        }
    }
    for (id, n) in &m.sids {
        put(format_args!("I\t{}\t{}", n.path, serde_json::json!([id, n.first_ts, n.last_ts])));
    }
    writeln!(w, "{}", all.end()).unwrap();
    w.flush().unwrap();
    drop(w);
    fs::rename(&tmp.0, p).unwrap();
}

/// Is this the cache of a file with this stamp?
pub(super) fn is_of(cache: &Path, stamp: &str) -> bool {
    let mut first = String::new();
    fs::File::open(cache).is_ok_and(|f| BufReader::new(f).read_line(&mut first).is_ok()) && first.starts_with(&format!("{CACHE_V}\t{stamp}\t"))
}

/// The cached aggregates; None when the cache was made from another version of the month file, or is not whole.
pub(super) fn load_cache(p: &Path, stamp: &str, agent: &str) -> Option<MonthAgg> {
    let mut lines = BufReader::new(fs::File::open(p).ok()?).lines();
    let first = lines.next()?.ok()?;
    if first != format!("{CACHE_V}\t{stamp}\t{agent}") {
        return None;
    }
    let mut m = MonthAgg::default();
    let mut all = Lines::new();
    all.add(&first);
    let key = |c: &[&str]| {
        let k = serde_json::from_str(c[2]).ok()?;
        Some(if c[1] == "id" { Key::Id(k) } else { Key::File(k) })
    };
    for l in lines {
        let l = l.ok()?;
        if l.starts_with("END\t") {
            return (l == all.end()).then_some(m);
        }
        all.add(&l);
        let c: Vec<&str> = l.split('\t').collect();
        match c[0] {
            "F" if c.len() == 14 => {
                m.files.insert(c[1].to_string(), Agg { sid: serde_json::from_str(c[13]).ok()?, ..agg_from(&c[2..]) });
            }
            "S" if c.len() == 14 => {
                m.sessions.insert(key(&c)?, agg_from(&c[3..]));
            }
            "U" if c.len() == 8 => {
                let n = |i: usize| c[i].parse::<i64>().unwrap_or(0);
                let models = serde_json::from_str(c[7]).ok()?;
                m.usage.insert(key(&c)?, Usage { out: n(3), inp: n(4), cache_read: n(5), cache_write: n(6), models });
            }
            "E" if c.len() == 4 => {
                let (id, tok, model) = serde_json::from_str(c[3]).ok()?;
                m.edges.entry(key(&c)?).or_default().insert(id, Edge { tok, model });
            }
            "I" if c.len() == 3 => {
                let (id, first_ts, last_ts) = serde_json::from_str(c[2]).ok()?;
                m.sids.insert(id, Named { first_ts, last_ts, path: c[1].to_string() });
            }
            _ => return None,
        }
    }
    None // no end
}
