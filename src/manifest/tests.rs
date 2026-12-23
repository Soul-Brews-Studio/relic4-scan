use super::*;
use crate::parse::tests::{lines, month_rows, tmp};

#[test]
fn manifest_follows_the_months_and_flags_late_rows() {
    let d = tmp("manifest");
    let (src, out) = (d.join("s.jsonl"), d.join("out"));
    let sp = src.to_str().unwrap().to_string();
    let job = |ctx| crate::parse::Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx };
    fs::write(&src, lines(2, 10)).unwrap();
    let c1 = crate::parse::run(vec![job(Default::default())], &out, "t@x", 2, false, false, None)[&sp].clone();
    // first: an open month has no seal, so the build after it seals anew, at the time it runs
    assert!(!build_at(&out, "2026-07").iter().find(|e| e.month == "2026-07").unwrap().sealed, "the current month is open");
    let a = build_at(&out, "2026-08");
    let m = a.iter().find(|e| e.month == "2026-07").unwrap();
    assert_eq!(m.rows as usize, month_rows(&out.join("2026-07.parquet")).len());
    assert!(m.sealed && m.late_rows == 0 && !m.max_ts.is_empty() && m.first_ts <= m.max_ts);
    // same file again: the entry is copied, not read
    let again = build_at(&out, "2026-08");
    assert_eq!(again, a);
    // the file grows at its end: new rows, none late
    fs::write(&src, lines(2, 10) + &lines(3, 10)).unwrap();
    crate::parse::run(vec![job(c1.clone())], &out, "t@x", 2, false, false, None);
    let b = build_at(&out, "2026-08");
    let n = b.iter().find(|e| e.month == "2026-07").unwrap();
    assert!(n.rows > m.rows && n.max_ts > m.max_ts && n.keys != m.keys && n.late_rows == 0, "{n:?}");
    // another file holding an older day arrives: its rows sit before the newest time, so they are late
    let old = d.join("o.jsonl");
    fs::write(&old, lines(1, 6)).unwrap();
    let op = old.to_str().unwrap().to_string();
    let j2 = crate::parse::Job { path: op.clone(), size: fs::metadata(&old).unwrap().len(), verdict: String::new(), ctx: Default::default() };
    crate::parse::run(vec![j2], &out, "t@x", 2, false, false, None);
    let c = build_at(&out, "2026-08");
    let l = c.iter().find(|e| e.month == "2026-07").unwrap();
    assert!(l.rows > n.rows && l.late_rows > 0 && l.late_total == l.late_rows, "{l:?}");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn a_closed_month_is_sealed_once_and_a_late_row_reseals_it() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp("seal");
    let (src, out) = (d.join("s.jsonl"), d.join("out"));
    let sp = src.to_str().unwrap().to_string();
    let job = |ctx| crate::parse::Job { path: sp.clone(), size: fs::metadata(&src).unwrap().len(), verdict: String::new(), ctx };
    fs::write(&src, lines(2, 10)).unwrap();
    let c1 = crate::parse::run(vec![job(Default::default())], &out, "t@x", 2, false, false, None)[&sp].clone();
    // while 2026-07 is the current month it has no seal
    let open = build_at(&out, "2026-07");
    assert!(open.iter().all(|e| e.sealed_at.is_empty()), "{open:?}");
    // the month closes: it is sealed with its rows and keys, and its file is read-only
    let a = build_at(&out, "2026-08");
    let m = a.iter().find(|e| e.month == "2026-07").unwrap();
    assert!(!m.sealed_at.is_empty() && m.sealed_rows == m.rows && m.sealed_keys == m.keys && m.resealed == 0, "{m:?}");
    assert_eq!(fs::metadata(out.join("2026-07.parquet")).unwrap().permissions().mode() & 0o222, 0, "read-only");
    // seen again: the same seal, not a new one
    let b = build_at(&out, "2026-08");
    assert_eq!(b.iter().find(|e| e.month == "2026-07").unwrap().sealed_at, m.sealed_at);
    let states = || verify(&out).unwrap().into_iter().filter(|v| v.1 != Now::Open).map(|v| v.1).collect::<Vec<_>>();
    assert_eq!(states(), [Now::Matches]);
    // a late row (the file grows into a closed month): the seal no longer matches, and is renewed once
    fs::write(&src, lines(2, 10) + &lines(3, 10)).unwrap();
    crate::parse::run(vec![job(c1)], &out, "t@x", 2, false, false, None);
    assert!(matches!(states()[..], [Now::Unsealed(n)] if n > m.rows), "a run wrote it: {:?}", states());
    settled(&out);
    assert!(matches!(states()[..], [Now::Changed(n)] if n > m.rows), "the old seal must see the change: {:?}", states());
    let c = build_at(&out, "2026-08");
    let n = c.iter().find(|e| e.month == "2026-07").unwrap();
    assert!(n.resealed == 1 && n.sealed_rows == n.rows && n.sealed_rows > m.sealed_rows, "{n:?}");
    assert_eq!(states(), [Now::Matches]);
    // the file is cut off, then gone: until the next `build` its seal says so
    let f = out.join("2026-07.parquet");
    let all = fs::read(&f).unwrap();
    let put = |b: &[u8]| {
        let _ = fs::remove_file(&f);
        fs::write(&f, b).unwrap();
    };
    put(&all[..all.len() / 2]);
    assert!(matches!(states()[..], [Now::Damaged(_)]), "{:?}", states());
    assert!(check(&out, true).unwrap_err().contains("2026-07.parquet cannot be read as a month"));
    fs::remove_file(&f).unwrap();
    assert_eq!(states(), [Now::Gone]);
    assert_eq!(check(&out, true).unwrap(), [Changed { month: "2026-07".into(), had: n.rows, now: 0, gone: true, same_keys: false }]);
    // put back as it was, at another time: nothing to say
    put(&all);
    assert_eq!((states(), check(&out, true)), (vec![Now::Matches], Ok(vec![])));
    fs::remove_file(&f).unwrap();
    build_at(&out, "2026-08");
    assert!(check(&out, true).unwrap().is_empty() && states().is_empty());
    let _ = fs::remove_dir_all(&d);
}

/// The month file written again, each batch as `f` makes it.
fn rewrite(p: &Path, f: impl Fn(RecordBatch) -> RecordBatch) {
    let all: Vec<RecordBatch> = open_month(p).unwrap().build().unwrap().map(|b| f(b.unwrap())).collect();
    let _ = fs::remove_file(p);
    let mut w = parquet::arrow::ArrowWriter::try_new(fs::File::create(p).unwrap(), all[0].schema(), None).unwrap();
    all.iter().for_each(|b| w.write(b).unwrap());
    w.close().unwrap();
}

/// The seal covers what the rows say, and a month that another tool wrote with other types is told as such (#149).
#[test]
fn a_seal_sees_other_text_and_other_types() {
    use arrow::array::{ArrayRef, Int32Array, LargeStringArray};
    use arrow::datatypes::{DataType, Field, Schema};
    let d = tmp("seal-text");
    let (src, out) = (d.join("s.jsonl"), d.join("out"));
    fs::write(&src, lines(2, 10)).unwrap();
    crate::parse::run(vec![crate::parse::Job { path: src.display().to_string(), size: 1, verdict: String::new(), ctx: Default::default() }], &out, "t@x", 2, false, false, None);
    let f = out.join("2026-07.parquet");
    let had = build_at(&out, "2026-08").remove(0);
    let state = || verify(&out).unwrap().remove(0).1;
    let replace = |name: &str, make: &dyn Fn(&StringArray) -> ArrayRef| rewrite(&f, |b| {
        let at = b.schema().index_of(name).unwrap();
        let mut cols = b.columns().to_vec();
        cols[at] = make(col::<StringArray>(&b, name).unwrap());
        let fields: Vec<_> = b.schema().fields().iter().zip(&cols).map(|(f, c)| f.as_ref().clone().with_data_type(c.data_type().clone())).collect();
        RecordBatch::try_new(std::sync::Arc::new(Schema::new(fields)), cols).unwrap()
    });
    assert_eq!(state(), Now::Matches);
    replace("text", &|t| std::sync::Arc::new(t.iter().map(|x| x.map(|x| format!("not {x}"))).collect::<StringArray>()));
    let other = Changed { month: "2026-07".into(), had: had.rows, now: had.rows, gone: false, same_keys: true };
    assert!(!other.lost() && other.to_string().contains("another program wrote the file"), "{other}");
    assert_eq!((state(), check(&out, true)), (Now::Text, Ok(vec![other.clone()])));
    // the next run takes it as it is; a seal of a version before has no hash
    assert_eq!(build_at(&out, "2026-08")[0].sealed_at, had.sealed_at, "the same rows, the same seal");
    assert_eq!(state(), Now::Matches);
    let p = out.join("meta/months.json");
    let old: serde_json::Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
    let mut bare = old.clone();
    bare["months"][0].as_object_mut().unwrap().remove("file_hash");
    fs::write(&p, bare.to_string()).unwrap();
    assert_eq!(state(), Now::Rows);
    assert_eq!(build_at(&out, "2026-08")[0].file_hash, old["months"][0]["file_hash"].as_str().unwrap(), "made once for a month that is not read again");
    // strings of another type, as other tools write them: the same in the file, and the next run goes on with them
    for name in ["s", "sid", "text"] {
        replace(name, &|s| std::sync::Arc::new(LargeStringArray::from_iter(s.iter())));
    }
    assert_eq!((state(), check(&out, true)), (Now::Text, Ok(vec![other])));
    let late = d.join("late.jsonl");
    fs::write(&late, lines(4, 1)).unwrap();
    crate::parse::run(vec![crate::parse::Job { path: late.display().to_string(), size: 1, verdict: String::new(), ctx: Default::default() }], &out, "t@x", 2, false, false, None);
    assert_eq!(build_at(&out, "2026-08")[0].rows, had.rows + 5, "its line without a time is in both files");
    // a damaged text: no hash is made of it, so it does not pass for what was sealed
    let good = fs::read(&f).unwrap();
    let text = open_month(&f).unwrap().metadata().row_group(0).columns().iter().find(|c| c.column_path().string() == "text").unwrap().byte_range();
    let mut bad = good.clone();
    bad[(text.0 + text.1 / 2) as usize..(text.0 + text.1) as usize].fill(0xff);
    let put = |b: &[u8]| {
        let _ = fs::remove_file(&f);
        fs::write(&f, b).unwrap();
    };
    put(&bad);
    assert!(as_sealed(&out, "2026-07").is_err() && check(&out, true).unwrap_err().contains("2026-07.parquet cannot be read as a month"));
    fs::remove_file(&p).unwrap();
    assert_eq!(build_at(&out, "2026-08")[0].file_hash, "");
    assert!(matches!(state(), Now::Damaged(_)));
    put(&good);
    build_at(&out, "2026-08");
    assert_eq!((state(), as_sealed(&out, "2026-07"), as_sealed(&out, "2026-09")), (Now::Matches, Ok(()), Ok(())));
    // numbers of another type are another file
    rewrite(&f, |b| {
        let at = b.schema().index_of("h").unwrap();
        let (mut cols, mut fields) = (b.columns().to_vec(), b.schema().fields().to_vec());
        cols[at] = std::sync::Arc::new(Int32Array::from(vec![7; b.num_rows()]));
        fields[at] = std::sync::Arc::new(Field::new("h", DataType::Int32, false));
        RecordBatch::try_new(std::sync::Arc::new(Schema::new(fields)), cols).unwrap()
    });
    assert!(matches!(state(), Now::Damaged(e) if e == "the column h is of the type Int32") && check(&out, true).is_err());
    put(&good);
    rewrite(&f, |b| b.project(&(0..b.num_columns()).filter(|&i| b.schema().field(i).name() != "body").collect::<Vec<_>>()).unwrap());
    assert!(matches!(state(), Now::Damaged(e) if e == "it has no column body") && check(&out, true).is_err());
    let _ = fs::remove_dir_all(&d);
}

/// A month that lost rows by another hand than a run's is told before a run seals what is left; an open month too. A list of
/// seals that cannot be read is said and kept (#149).
#[test]
fn a_month_that_lost_rows_is_told_once() {
    let d = tmp("seal-lost");
    let (src, out) = (d.join("s.jsonl"), d.join("out"));
    fs::write(&src, lines(2, 10)).unwrap();
    crate::parse::run(vec![crate::parse::Job { path: src.display().to_string(), size: 1, verdict: String::new(), ctx: Default::default() }], &out, "t@x", 2, false, false, None);
    let f = out.join("2026-07.parquet");
    for now in ["2026-08", "2026-07"] {
        let rows = build_at(&out, now)[0].rows;
        rewrite(&f, |b| b.slice(0, 3));
        let lost = Changed { month: "2026-07".into(), had: rows, now: 3, gone: false, same_keys: false };
        assert_eq!(check(&out, true).unwrap(), std::slice::from_ref(&lost));
        assert!(lost.to_string().contains("has 3 rows"), "{lost}");
        assert_eq!(build_at(&out, now)[0].rows, 3);
        assert_eq!(check(&out, true).unwrap(), []);
        rewrite(&f, |b| arrow::compute::concat_batches(&b.schema(), [&b, &b]).unwrap());
        let more = check(&out, true).unwrap();
        assert!(more.len() == 1 && !more[0].lost() && !more[0].same_keys && more[0].now == 6, "another program wrote it: {more:?}");
        assert_eq!(verify(&out).unwrap()[0].1, Now::Changed(6), "of an open month as well");
    }
    fs::remove_file(&f).unwrap();
    fs::create_dir_all(&f).unwrap();
    assert_eq!(verify(&out).unwrap()[0].1, Now::Gone, "no file, though the month is open");
    fs::remove_dir(&f).unwrap();
    let p = out.join("meta/months.json");
    let all = fs::read(&p).unwrap();
    fs::write(&p, &all[..all.len() / 2]).unwrap();
    assert!(list(&out).unwrap_err().contains("months.json cannot be read") && verify(&out).is_err());
    build_at(&out, "2026-08");
    assert_eq!(fs::read(p.with_extension("json.bad")).unwrap(), all[..all.len() / 2]);
    assert_eq!(list(&out).unwrap(), []);
    let _ = fs::remove_dir_all(&d);
}

fn job(p: &Path) -> crate::parse::Job {
    crate::parse::Job { path: p.display().to_string(), size: fs::metadata(p).unwrap().len(), verdict: String::new(), ctx: Default::default() }
}

/// One run over these files, up to where it renews the seals.
fn merge(out: &Path, files: &[&Path]) {
    crate::parse::run(files.iter().map(|p| job(p)).collect(), out, "t@x", 2, false, false, None);
}

fn put(from: &[u8], to: &Path) {
    let _ = fs::remove_file(to);
    fs::write(to, from).unwrap();
}

/// A run that is killed after its months are in place leaves them without a new seal. That is no damage, and a copy from before put
/// over it is a loss.
#[test]
fn a_run_that_did_not_come_to_its_end_is_known() {
    let d = tmp("unended");
    let (a, b, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    fs::write(&b, lines(3, 4)).unwrap();
    merge(&out, &[&a]);
    assert!(unended(&out));
    let had = build_at(&out, "2026-08").remove(0);
    assert!(!unended(&out) && !out.join("_unsealed.tsv").exists());
    let f = out.join("2026-07.parquet");
    let copy = fs::read(&f).unwrap();
    merge(&out, &[&b]);
    let now = rows_now(&f);
    let state = || verify(&out).unwrap().remove(0).1;
    assert!(now > had.rows && unended(&out));
    assert_eq!((state(), check(&out, true)), (Now::Unsealed(now), Ok(vec![])));
    assert!(!state().is_bad() && !state().is_right() && as_sealed(&out, "2026-07").unwrap_err().contains("`relic-scan run`"));
    let new = fs::read(&f).unwrap();
    put(&copy, &f);
    let lost = check(&out, true).unwrap();
    assert_eq!(lost, [Changed { month: "2026-07".into(), had: now, now: had.rows, gone: false, same_keys: false }], "the late rows are not in the copy");
    assert_eq!(state(), Now::Changed(had.rows), "though it is the file that was sealed");
    put(&new, &f);
    assert_eq!(check(&out, true).unwrap(), []);
    // what a run found goes with it when it dies, and the next one says it: the file that its merge made hides the loss
    note(&out, &lost);
    assert_eq!(check(&out, true).unwrap(), []);
    let gone = Changed { month: "2026-07".into(), had: now + 1, now: 0, gone: true, same_keys: false };
    note(&out, std::slice::from_ref(&gone));
    assert_eq!(check(&out, true).unwrap(), [gone]);
    build_at(&out, "2026-08");
    assert_eq!((state(), check(&out, true)), (Now::Matches, Ok(vec![])));
    // killed before the first month was put in its place: nothing is missing, and a new month was not there yet
    announce(&out, [("2026-07", 99, a.as_path()), ("2026-09", 5, b.as_path())].into_iter());
    assert_eq!((state(), check(&out, true)), (Now::Matches, Ok(vec![])));
    let _ = fs::remove_dir_all(&d);
}

fn rows_now(p: &Path) -> u64 {
    open_month(p).unwrap().metadata().file_metadata().num_rows() as u64
}

/// What a run will read is looked at before it writes, also where size and time are as they were (#168).
#[test]
fn damage_that_keeps_size_and_time_stops_a_run_before_it_writes() {
    let d = tmp("bad-disk");
    let (a, b, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    fs::write(&b, lines(3, 4)).unwrap();
    merge(&out, &[&a]);
    crate::meta::build(&out, "t@x", &Default::default(), 2);
    build_at(&out, "2026-08");
    let (f, list) = (out.join("2026-07.parquet"), out.join("meta/months.json"));
    let good = fs::read(&f).unwrap();
    let text = open_month(&f).unwrap().metadata().row_group(0).columns().iter().find(|c| c.column_path().string() == "text").unwrap().byte_range();
    let mut bad = good.clone();
    bad[(text.0 + text.1 / 2) as usize..(text.0 + text.1) as usize].fill(0xff);
    let at = fs::metadata(&f).unwrap().modified().unwrap();
    let spoil = |b: &[u8]| {
        put(b, &f);
        fs::File::options().write(true).open(&f).unwrap().set_modified(at).unwrap();
    };
    spoil(&bad);
    let why = before_merge(&out, "2026-07").unwrap_err();
    assert!(why.contains("its size and time are") && why.contains("Put it back from a copy"), "{why}");
    let r = std::panic::catch_unwind(|| merge(&out, &[&b]));
    assert!(r.is_err() && fs::read(&f).unwrap() == bad && !unended(&out), "nothing was put in place");
    assert_eq!(check(&out, true), Ok(vec![]), "a run without a row for the month does not read it");
    let whole = fs::read(&list).unwrap();
    let mut older: serde_json::Value = serde_json::from_slice(&whole).unwrap();
    older["months"][0].as_object_mut().unwrap().remove("file_hash");
    fs::write(&list, older.to_string()).unwrap();
    assert!(check(&out, true).is_err() && as_sealed(&out, "2026-07").is_err());
    fs::write(&list, &whole).unwrap();
    fs::remove_file(out.join("meta/cache/2026-07.tsv")).unwrap();
    assert!(check(&out, true).unwrap_err().contains("Nothing was written"), "the tables have no sums of it: it is read for them");
    assert_eq!(check(&out, false), Ok(vec![]), "a dry run does not look");
    fs::remove_file(&list).unwrap();
    assert!(check(&out, true).is_err(), "no entry at all");
    // other rows that can be read, and a seal without a hash: the rows are compared
    fs::write(&list, older.to_string()).unwrap();
    put(&good, &f);
    assert_eq!((as_sealed(&out, "2026-07"), check(&out, true)), (Ok(()), Ok(vec![])));
    rewrite(&f, |b| b.slice(0, 2));
    assert!(as_sealed(&out, "2026-07").unwrap_err().contains("its rows are not those"));
    let _ = fs::remove_dir_all(&d);
}

/// A month that lost rows is a loss until it has them again, whatever the runs since then have sealed.
#[test]
fn a_loss_is_known_until_the_rows_are_back() {
    let d = tmp("still-lost");
    let (a, out) = (d.join("a.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    merge(&out, &[&a]);
    let had = build_at(&out, "2026-08").remove(0).rows;
    let f = out.join("2026-07.parquet");
    let good = fs::read(&f).unwrap();
    rewrite(&f, |b| b.slice(0, 2));
    let lost = check(&out, true).unwrap();
    let log = |c: &[Changed]| crate::scanlog::append(&out, serde_json::json!({"job": "index", "months_changed": c}), vec![]);
    log(&lost);
    log(&[Changed { month: "2026-07".into(), had: 1, now: 2, gone: false, same_keys: false }]);
    build_at(&out, "2026-08");
    assert_eq!((check(&out, true).unwrap(), still_lost(&out)), (vec![], vec![Changed { month: "2026-07".into(), had, now: 2, gone: false, same_keys: false }]));
    put(&good, &f);
    assert_eq!(still_lost(&out), []);
    let _ = fs::remove_dir_all(&d);
}

/// A file that needs a codec this program was built without is whole: other words, and another way on.
#[test]
fn a_file_packed_in_another_way_is_not_damaged() {
    let say = |why: &str| way_on(Path::new("/o/2026-07.parquet"), &why);
    assert!(say("Parquet argument error: Disabled feature at compile time: flate2").contains("write it again with zstd"));
    assert!(say("Data corruption detected").contains("Put it back from a copy"));
}

/// Another program can add columns, also one called `file` as the raw rows have.
#[test]
fn a_column_named_file_does_not_make_rows_raw() {
    use arrow::array::{ArrayRef, StringArray};
    let d = tmp("file-column");
    let (a, b, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    fs::write(&b, lines(3, 4)).unwrap();
    merge(&out, &[&a]);
    let f = out.join("2026-07.parquet");
    let before = month_rows(&f);
    rewrite(&f, |b| {
        let mut fields = b.schema().fields().to_vec();
        let mut cols = b.columns().to_vec();
        for name in ["file", "line"] {
            fields.push(std::sync::Arc::new(arrow::datatypes::Field::new(name, arrow::datatypes::DataType::Utf8, true)));
            cols.push(std::sync::Arc::new(StringArray::from(vec!["x"; b.num_rows()])) as ArrayRef);
        }
        RecordBatch::try_new(std::sync::Arc::new(arrow::datatypes::Schema::new(fields)), cols).unwrap()
    });
    merge(&out, &[&b]);
    let after = month_rows(&f);
    let own = |r: &&String| !r.contains("no time"); // such a line is in both files
    assert!(before.iter().filter(own).all(|r| after.contains(r)) && after.len() > before.len(), "the rows keep their sources: {after:#?}");
    let _ = fs::remove_dir_all(&d);
}
