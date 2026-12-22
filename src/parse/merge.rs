//! The merge: one month's existing file + this run's raw parts -> one truth file, copies folded.

use super::*;

/// Rows per Arrow batch when a month is written (see merge_month); RELIC_SCAN_BATCH_ROWS changes it (tests, memory).
fn batch_rows() -> usize {
    std::env::var("RELIC_SCAN_BATCH_ROWS").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(50_000)
}

/// Text bytes per Arrow batch (all string columns of a row added up). One Arrow string array holds at most 2 GiB
/// (i32 offsets); 50,000 rows of big tool output passed that on m5 on 2026-11-23 ("byte array offset overflow"),
/// so a batch is cut at whichever comes first: batch_rows() rows or batch_bytes() bytes.
/// RELIC_SCAN_BATCH_BYTES changes it (tests).
pub(super) fn batch_bytes() -> usize {
    std::env::var("RELIC_SCAN_BATCH_BYTES").ok().and_then(|v| v.parse().ok()).filter(|&n| n > 0).unwrap_or(512 << 20)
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


/// One candidate copy of a truth row, from the existing month file or from a new raw part.
pub(super) struct Cand {
    pub(super) s: String, h: i64, idx: i64, engine: Option<String>, role: Option<String>, typ: Option<String>, sid: Option<String>,
    pub(super) ts: Option<String>, ts_th: Option<String>, text: Option<String>, kind: Option<String>, call_id: Option<String>,
    pub(super) name: Option<String>, body: Option<String>, err: Option<bool>, red: Option<String>,
    model: Option<String>, msg_id: Option<String>, tok: [Option<i64>; 4], // out, in, cache read, cache write
    pub(super) first: (String, i64), // the copy's (file, line): the lowest wins, so incremental == cold
}

pub(super) fn col_str<'a>(b: &'a RecordBatch, name: &str) -> &'a StringArray {
    b.column_by_name(name).unwrap().as_any().downcast_ref::<StringArray>().unwrap()
}

pub(super) fn s_opt(a: &StringArray, i: usize) -> Option<String> {
    if a.is_null(i) { None } else { Some(a.value(i).to_string()) }
}

pub(super) fn cands_from(b: &RecordBatch, srcs: &mut HashMap<i64, BTreeMap<String, i64>>, agent: &str, out: &mut Vec<Cand>) {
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
    let raw = b.column_by_name("file").is_some();
    let prefix = format!("{agent}:");
    for i in 0..b.num_rows() {
        let hv = h.value(i);
        let first = if raw {
            let (f, l) = (c("file").value(i).to_string(), b.column_by_name("line").unwrap().as_any().downcast_ref::<Int64Array>().unwrap().value(i));
            let e = srcs.entry(hv).or_default().entry(f.clone()).or_insert(l);
            if l < *e {
                *e = l;
            }
            (f, l)
        } else {
            // an existing month row: its sources list holds every copy; its own copy is the lowest (file, line)
            let list = b.column_by_name("sources").unwrap().as_any().downcast_ref::<arrow::array::ListArray>().unwrap().value(i);
            let list = list.as_any().downcast_ref::<StringArray>().unwrap();
            let mut best: Option<(String, i64)> = None;
            for j in 0..list.len() {
                let v = list.value(j);
                let Some(rest) = v.strip_prefix(&prefix) else { continue };
                let Some((f, l)) = rest.rsplit_once(':') else { continue };
                let l: i64 = l.parse().unwrap_or(i64::MAX);
                let e = srcs.entry(hv).or_default().entry(f.to_string()).or_insert(l);
                if l < *e {
                    *e = l;
                }
                if best.as_ref().is_none_or(|b| (f, l) < (b.0.as_str(), b.1)) {
                    best = Some((f.to_string(), l));
                }
            }
            best.unwrap_or((String::new(), i64::MAX))
        };
        out.push(Cand {
            s: s.value(i).to_string(), h: hv, idx: idx.value(i), engine: s_opt(eng, i), role: s_opt(role, i), typ: s_opt(typ, i),
            sid: s_opt(sid, i), ts: s_opt(ts, i), ts_th: s_opt(tsth, i), text: s_opt(text, i), kind: s_opt(kind, i),
            call_id: s_opt(cid, i), name: s_opt(name, i), body: s_opt(body, i), err: if err.is_null(i) { None } else { Some(err.value(i)) },
            red: s_opt(red, i), model: model.and_then(|a| s_opt(a, i)), msg_id: msg_id.and_then(|a| s_opt(a, i)),
            tok: std::array::from_fn(|k| toks[k].and_then(|a| (!a.is_null(i)).then(|| a.value(i)))), first,
        });
    }
}

/// `win` stays and `lose` folds into it: it takes the response id (its tokens follow the id) and the model only the other
/// copy knows. An earlier run wrote a Codex row before its token line came: the row read again brings them. Of two ids
/// the smaller one stays, so the order the copies were read in does not matter.
fn lend(cands: &mut [Cand], win: usize, lose: usize) {
    if let Some(id) = &cands[lose].msg_id && cands[win].msg_id.as_ref().is_none_or(|w| id < w) {
        cands[win].msg_id = Some(id.clone());
    }
    if cands[win].model.is_none() && cands[lose].model.is_some() {
        cands[win].model = cands[lose].model.clone();
    }
}

/// What a row says, as one key: text and thinking by (sid, s, role, ts, text); a tool row by (sid, s, ts, idx, kind,
/// call_id, name, body, err). Two rows with the same key are the same message, whichever line held them.
pub(super) fn content_key(c: &Cand) -> [u8; 16] {
    let mut st = blake2b_simd::Params::new().hash_length(16).to_state();
    let mut put = |v: Option<&str>| {
        match v {
            Some(s) => st.update(&(s.len() as u64).to_le_bytes()).update(s.as_bytes()),
            None => st.update(&u64::MAX.to_le_bytes()),
        };
    };
    put(Some(c.s.as_str()));
    put(c.sid.as_deref());
    put(c.ts.as_deref());
    if c.s == "tools" {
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

/// Fold one month: the existing out/<month>.parquet (if any) + this run's raw parts -> out/<month>.parquet.
/// Returns (rows, new copies read).
pub fn merge_month(parts_dir: &Path, month: &str, out: &Path, agent: &str) -> (usize, usize) {
    merge_month_in_groups(parts_dir, month, out, agent, group_bytes(), day_groups())
}

/// merge_month with row groups of at most `group` text bytes, cut at each new day too if `by_day` (parameters, so tests
/// need no environment variable).
pub(super) fn merge_month_in_groups(parts_dir: &Path, month: &str, out: &Path, agent: &str, group: usize, by_day: bool) -> (usize, usize) {
    let mut cands: Vec<Cand> = vec![];
    let mut srcs: HashMap<i64, BTreeMap<String, i64>> = HashMap::new();
    let existing = out.join(format!("{month}.parquet"));
    if existing.exists() {
        let r = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(fs::File::open(&existing).unwrap())
            .unwrap().build().unwrap();
        for b in r {
            cands_from(&b.unwrap(), &mut srcs, agent, &mut cands);
        }
    }
    let had = cands.len();
    if let Ok(rd) = fs::read_dir(parts_dir.join(month)) {
        for e in rd.flatten() {
            for b in FileReader::try_new(fs::File::open(e.path()).unwrap(), None).unwrap() {
                cands_from(&b.unwrap(), &mut srcs, agent, &mut cands);
            }
        }
    }
    let copies = cands.len() - had;
    // each response's tokens, the largest any copy recorded: taken before the copies are folded
    let mut tokens: HashMap<String, [Option<i64>; 4]> = HashMap::new();
    for c in &cands {
        if let (Some(id), true) = (&c.msg_id, c.tok[0].is_some()) {
            match tokens.get_mut(id) {
                Some(t) => (0..4).for_each(|k| t[k] = t[k].max(c.tok[k])),
                None => {
                    tokens.insert(id.clone(), c.tok);
                }
            }
        }
    }
    // first copy wins: lowest (file, line) per (s, h, idx)
    let mut keep: HashMap<(String, i64, i64), usize> = HashMap::with_capacity(cands.len());
    for i in 0..cands.len() {
        match keep.entry((cands[i].s.clone(), cands[i].h, cands[i].idx)) {
            std::collections::hash_map::Entry::Occupied(mut o) => {
                let (win, lose) = if cands[*o.get()].first <= cands[i].first { (*o.get(), i) } else { (i, *o.get()) };
                lend(&mut cands, win, lose);
                o.insert(win);
            }
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(i);
            }
        }
    }
    // then one row per message: two lines can hold the same message and differ elsewhere (a mirror or an archive
    // copy that recorded another cwd), so their hashes differ; fold them by what the row says, lowest copy first,
    // and keep every copy's source on the row that stays
    let mut same: HashMap<[u8; 16], usize> = HashMap::with_capacity(keep.len());
    let mut also: HashMap<usize, Vec<i64>> = HashMap::new();
    let mut kept: Vec<usize> = keep.into_values().collect();
    kept.sort_by(|&a, &b| cands[a].first.cmp(&cands[b].first).then(cands[a].h.cmp(&cands[b].h)).then(cands[a].idx.cmp(&cands[b].idx)));
    for i in kept {
        match same.entry(content_key(&cands[i])) {
            std::collections::hash_map::Entry::Occupied(o) => {
                also.entry(*o.get()).or_default().push(cands[i].h);
                lend(&mut cands, *o.get(), i);
            }
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(i);
            }
        }
    }
    let mut order: Vec<usize> = same.into_values().collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&cands[a], &cands[b]);
        (x.ts.as_deref(), x.s.as_str(), x.h, x.idx).cmp(&(y.ts.as_deref(), y.s.as_str(), y.h, y.idx))
    });
    // one API response is several rows (one per content block, and every copy of its lines): its tokens stay on the first
    // of them only, so sum(out_tokens) counts each response once
    let first_of: HashMap<usize, [Option<i64>; 4]> = order.iter()
        .filter_map(|&i| tokens.remove(cands[i].msg_id.as_deref()?).map(|t| (i, t))).collect();
    let u = |n: &str| Field::new(n, DataType::Utf8, true);
    let list = |n: &str| Field::new(n, DataType::List(Arc::new(Field::new("item", DataType::Utf8, true))), true);
    let schema = Arc::new(Schema::new(vec![
        u("s"), Field::new("h", DataType::Int64, false), Field::new("idx", DataType::Int64, false), u("engine"), u("role"),
        u("type"), u("sid"), u("ts"), u("ts_th"), u("text"), u("kind"), u("call_id"), u("name"), u("body"),
        Field::new("err", DataType::Boolean, true), u("red"), list("machines"), list("sources"),
        u("model"), u("msg_id"), Field::new("out_tokens", DataType::Int64, true),
        Field::new("in_tokens", DataType::Int64, true), Field::new("cache_read", DataType::Int64, true), Field::new("cache_write", DataType::Int64, true),
    ]));
    fs::create_dir_all(out).unwrap();
    let tmp = out.join(format!("{month}.parquet.part"));
    let props = WriterProperties::builder().set_compression(Compression::ZSTD(ZstdLevel::try_new(1).unwrap())).build();
    let mut w = ArrowWriter::try_new(fs::File::create(&tmp).unwrap(), schema.clone(), Some(props)).unwrap();
    // The month goes out in batches of at most batch_rows() rows AND batch_bytes() bytes: one Arrow string array holds
    // at most 2 GiB of text, and a month of tool output (Codex archives made one) is larger than that; so are 50,000
    // rows of big tool output (m5, 2026-11-23).
    let len = |o: &Option<String>| o.as_ref().map_or(0, |x| x.len());
    let src_bytes = |h: &i64| srcs[h].keys().map(|f| agent.len() + f.len() + 22).sum::<usize>(); // "agent:file:line", line <= 20 digits
    let row_bytes = |i: usize| {
        let c = &cands[i];
        c.s.len() + len(&c.engine) + len(&c.role) + len(&c.typ) + len(&c.sid) + len(&c.ts) + len(&c.ts_th) + len(&c.text)
            + len(&c.kind) + len(&c.call_id) + len(&c.name) + len(&c.body) + len(&c.red) + len(&c.model) + len(&c.msg_id)
            + src_bytes(&c.h) + also.get(&i).into_iter().flatten().map(src_bytes).sum::<usize>()
    };
    // The row groups are cut first, by the text's own size, then each into batches. The writer's own byte limit
    // (set_max_row_group_bytes) guarantees nothing: it writes the first batch of a group whole and splits later ones by
    // the average row so far. A row larger than `group` is a group of its own; the writer also cuts at 1 Mi rows.
    let sizes: Vec<usize> = order.iter().map(|&i| row_bytes(i)).collect();
    // The rows are in the order of `ts`, so a day's rows stand together.
    let day = |i: &usize| cands[*i].ts_th.as_deref().and_then(|t| t.get(..10));
    let mut groups = vec![];
    let mut start = 0;
    for rows in order.chunk_by(|a, b| !by_day || day(a) == day(b)) {
        groups.extend(byte_chunks(rows.len(), |k| sizes[start + k], usize::MAX, group).into_iter().map(|g| start + g.start..start + g.end));
        start += rows.len();
    }
    let batches = groups.iter().flat_map(|g| byte_chunks(g.len(), |k| sizes[g.start + k], batch_rows(), batch_bytes())
        .into_iter().map(|r| (g.start + r.start..g.start + r.end, g.end)));
    for (r, group_end) in batches {
        let last = r.end == group_end;
        let rows = &order[r];
        let strs = |f: &dyn Fn(&Cand) -> Option<&str>| -> ArrayRef { Arc::new(rows.iter().map(|&i| f(&cands[i])).collect::<StringArray>()) };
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
            let mut all: BTreeMap<&str, i64> = srcs[&c.h].iter().map(|(f, l)| (f.as_str(), *l)).collect();
            for h in also.get(&i).into_iter().flatten() {
                for (f, l) in &srcs[h] {
                    let e = all.entry(f.as_str()).or_insert(*l);
                    *e = (*e).min(*l);
                }
            }
            for (f, l) in all {
                sources.values().append_value(format!("{agent}:{f}:{l}"));
            }
            sources.append(true);
        }
        let cols: Vec<ArrayRef> = vec![
            strs(&|c| Some(c.s.as_str())), Arc::new(hb.finish()), Arc::new(ib.finish()), strs(&|c| c.engine.as_deref()),
            strs(&|c| c.role.as_deref()), strs(&|c| c.typ.as_deref()), strs(&|c| c.sid.as_deref()), strs(&|c| c.ts.as_deref()),
            strs(&|c| c.ts_th.as_deref()), strs(&|c| c.text.as_deref()), strs(&|c| c.kind.as_deref()), strs(&|c| c.call_id.as_deref()),
            strs(&|c| c.name.as_deref()), strs(&|c| c.body.as_deref()), Arc::new(eb.finish()), strs(&|c| c.red.as_deref()),
            Arc::new(machines.finish()), Arc::new(sources.finish()), strs(&|c| c.model.as_deref()), strs(&|c| c.msg_id.as_deref()),
            Arc::new(rows.iter().map(|i| first_of.get(i).and_then(|t| t[0])).collect::<Int64Array>()),
            Arc::new(rows.iter().map(|i| first_of.get(i).and_then(|t| t[1])).collect::<Int64Array>()),
            Arc::new(rows.iter().map(|i| first_of.get(i).and_then(|t| t[2])).collect::<Int64Array>()),
            Arc::new(rows.iter().map(|i| first_of.get(i).and_then(|t| t[3])).collect::<Int64Array>()),
        ];
        w.write(&RecordBatch::try_new(schema.clone(), cols).unwrap()).unwrap();
        if last {
            w.flush().unwrap(); // closes the row group
        }
    }
    w.into_inner().unwrap().sync_all().unwrap(); // the month is on disk before _state.tsv can point past it
    fs::rename(&tmp, &existing).unwrap(); // atomic: readers see the old month or the new one, never half
    (order.len(), copies)
}
