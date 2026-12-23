//! A row of the older index, and what it becomes here.

use super::*;

/// The columns that say what response a row is of, which came later than the others.
pub(super) const RESPONSE: [&str; 6] = ["model", "msg_id", "out_tokens", "in_tokens", "cache_read", "cache_write"];

/// The response of row i, 0 when it is of none, and whether it says the model; and the tokens that stand on it.
pub(super) fn response(b: &RecordBatch, i: usize) -> ((u64, bool), Option<[i64; 4]>) {
    let n = |name: &str| b.column_by_name(name)?.as_any().downcast_ref::<Int64Array>().filter(|c| !c.is_null(i)).map(|c| c.value(i));
    let s = |name: &str| b.column_by_name(name)?.as_any().downcast_ref::<StringArray>().filter(|c| !c.is_null(i)).map(|c| c.value(i));
    let [model, id, out, more @ ..] = RESPONSE;
    ((s(id).map_or(0, hash), s(model).is_some()), n(out).map(|out| [Some(out), n(more[0]), n(more[1]), n(more[2])].map(|t| t.unwrap_or(0))))
}

/// The session that today's rules give a row: a Codex line names none, and its file does in its name; the same for any other
/// line that names none.
pub(super) fn sid_today<'a>(had: &'a str, file: &'a str) -> &'a str {
    let named = if had.is_empty() || engine::engine_of(file) == "codex" { engine::session_in_name(file) } else { "" };
    if named.is_empty() { had } else { named }
}

/// Rows of OLD as a run of today would give them, under OUT's own name; from those of their files that are to `stay`.
pub(super) fn today(b: &RecordBatch, agent: &str, stay: impl Fn(usize, &str) -> bool) -> RecordBatch {
    let (mut from, mut names) = (ListBuilder::new(StringBuilder::new()), ListBuilder::new(StringBuilder::new()));
    let (mut engines, mut sids, mut bodies, mut reds) = (vec![], vec![], vec![], vec![]);
    let copies = parse::merge::Copies::new(b);
    for i in 0..b.num_rows() {
        let file = copies.at(i).map(|c| c.0).filter(|p| stay(i, p)).min();
        engines.push(file.map_or(text(b, "engine", i), |p| engine::engine_of(p)));
        let had = text(b, "sid", i);
        sids.push(sid_today(had, file.unwrap_or("")));
        // without a session, one row stood for the same words in the files of several; each has its own today
        let its = |p: &str| stay(i, p) && (!had.is_empty() || engine::session_in_name(p) == sids[i]);
        copies.at(i).filter(|c| its(c.0)).for_each(|(p, l)| from.values().append_value(format!("{agent}:{p}:{l}")));
        from.append(true);
        names.values().append_value(agent);
        names.append(true);
        let (body, mut red) = (col::<StringArray>(b, "body"), Cow::Borrowed(text(b, "red", i)));
        let mut body = (!body.is_null(i)).then(|| Cow::Borrowed(body.value(i)));
        if engines[i] == "codex" && text(b, "kind", i) == "result" && let Some(t) = body.as_deref().and_then(engine::text_of_blocks) {
            // JSON hides a secret from some of the rules, so its text goes through them again
            let (t, kinds) = engine::redact(&t);
            let all: BTreeSet<&str> = red.split(',').chain(kinds.split(',')).filter(|k| !k.is_empty()).collect();
            (body, red) = (Some(Cow::Owned(t)), Cow::Owned(all.into_iter().collect::<Vec<_>>().join(",")));
        }
        bodies.push(body);
        reds.push((!red.is_empty()).then_some(red));
    }
    // the lists are written anew, as arrow-rs names the inside of one; pyarrow and DuckDB name it otherwise (#143)
    let (from, names) = (from.finish(), names.finish());
    let schema = Arc::new(Schema::new(b.schema().fields().iter().map(|f| {
        if matches!(f.name().as_str(), "sources" | "machines") { Arc::new(f.as_ref().clone().with_data_type(from.data_type().clone())) } else { f.clone() }
    }).collect::<Vec<_>>()));
    let (from, names): (ArrayRef, ArrayRef) = (Arc::new(from), Arc::new(names));
    let cols = schema.fields().iter().zip(b.columns()).map(|(f, c)| match f.name().as_str() {
        "engine" => Arc::new(StringArray::from_iter_values(&engines)),
        "sid" => Arc::new(StringArray::from_iter_values(&sids)),
        "body" => Arc::new(StringArray::from_iter(&bodies)),
        "red" => Arc::new(StringArray::from_iter(&reds)),
        "sources" => from.clone(),
        "machines" => names.clone(),
        _ => c.clone(),
    }).collect();
    RecordBatch::try_new(schema, cols).unwrap()
}

/// These rows of a month of OLD, each batch as `shape` makes it of them (which begins with the given one), as a part of this run.
pub(super) fn write_part(old: &Path, rows: &[usize], to: &Path, shape: impl Fn(&RecordBatch, usize) -> RecordBatch) {
    let (mut w, mut at): (Option<FileWriter<fs::File>>, usize) = (None, 0);
    for b in pick(old, rows.iter().copied()) {
        let b = shape(&b, at);
        at += b.num_rows();
        w.get_or_insert_with(|| FileWriter::try_new(fs::File::create(to).unwrap(), &b.schema()).unwrap()).write(&b).unwrap();
    }
    w.unwrap().finish().unwrap();
}

/// These rows without what they say of their response, where `keep` does not say so.
pub(super) fn only_response(b: RecordBatch, keep: impl Fn(usize) -> bool) -> RecordBatch {
    let not: BooleanArray = (0..b.num_rows()).map(|i| Some(!keep(i))).collect();
    let cols = b.schema().fields().iter().zip(b.columns()).map(|(f, c)| {
        if RESPONSE.contains(&f.name().as_str()) { arrow::compute::nullif(c, &not).unwrap() } else { c.clone() }
    }).collect();
    RecordBatch::try_new(b.schema(), cols).unwrap()
}
