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
    build_at(&out, "2026-08");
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

/// One run over these files, up to where it brings the list up to its months.
fn merge(out: &Path, files: &[&Path]) {
    crate::parse::run(files.iter().map(|p| job(p)).collect(), out, "t@x", 2, false, false, None);
}

fn put(from: &[u8], to: &Path) {
    let _ = fs::remove_file(to);
    fs::write(to, from).unwrap();
}

/// A run that is killed after its months are in place leaves them without a new seal. That is no damage. What it read is read again,
/// so only the rows of the list are missed when a file goes or an older copy is put over it.
#[test]
fn a_run_that_did_not_come_to_its_end_is_known() {
    let d = tmp("unended");
    let (a, b, c, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("c.jsonl"), d.join("out"));
    for (p, day, n) in [(&a, 2, 3), (&b, 3, 4), (&c, 4, 5)] {
        fs::write(p, lines(day, n)).unwrap();
    }
    merge(&out, &[&a]);
    let had = build_at(&out, "2026-08").remove(0);
    assert!(!out.join("_unsealed.tsv").exists());
    let f = out.join("2026-07.parquet");
    let copy = fs::read(&f).unwrap();
    merge(&out, &[&b]);
    let (one, now) = (fs::read(&f).unwrap(), rows_now(&f));
    let state = || verify(&out).unwrap().remove(0).1;
    assert!(now > had.rows);
    // the same at another time: a copy tool, or a disk that keeps only whole seconds
    put(&one, &f);
    assert_eq!((state(), check(&out, true)), (Now::Unsealed(now), Ok(vec![])));
    assert!(!state().is_bad() && !state().is_right() && as_sealed(&out, "2026-07").unwrap_err().contains("`relic-scan run`"));
    // the file from before that run: nothing is missing, its rows come again
    put(&copy, &f);
    assert_eq!((state(), check(&out, true)), (Now::Matches, Ok(vec![])));
    fs::remove_file(&f).unwrap();
    let gone = Changed { month: "2026-07".into(), had: had.rows, now: 0, gone: true, same_keys: false };
    assert_eq!(check(&out, true), Ok(vec![gone.clone()]));
    // a file that a killed run wrote and that has fewer rows than the list hides no loss (a merge into a month that was gone)
    put(&one, &f);
    announce(&out, [("2026-07", 1, f.as_path())].into_iter());
    rewrite(&f, |b| b.slice(0, 1));
    fs::write(out.join("_unsealed.tsv"), format!("merged\t2026-07\t1\t{}\n", fs::metadata(&f).unwrap().len())).unwrap();
    assert_eq!(check(&out, true).unwrap(), [Changed { now: 1, gone: false, ..gone }]);
    // killed twice, and then the file of the first of them is there
    put(&copy, &f);
    fs::remove_file(out.join("_unsealed.tsv")).unwrap();
    build_at(&out, "2026-08");
    merge(&out, &[&b]);
    let one = fs::read(&f).unwrap();
    take(&out, "test", &[], None).unwrap();
    merge(&out, &[&c]);
    take(&out, "test", &[], None).unwrap();
    assert_eq!((state(), check(&out, true), out.join("_unsealed.tsv").exists()), (Now::Matches, Ok(vec![]), false));
    put(&one, &f);
    assert_eq!(check(&out, true).unwrap().iter().map(|c| c.lost()).collect::<Vec<_>>(), [true]);
    let _ = fs::remove_dir_all(&d);
}

/// Somebody changes a month while a run is at work: the run that would seal what is there says it, and it is not forgotten.
#[test]
fn what_happens_to_a_month_during_a_run_is_seen() {
    let d = tmp("during");
    let (a, b, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3) + &lines(2, 3).replace("2026-07", "2026-06")).unwrap();
    fs::write(&b, lines(3, 4)).unwrap();
    merge(&out, &[&a]);
    take(&out, "test", &[], None).unwrap();
    let (june, july) = (out.join("2026-06.parquet"), out.join("2026-07.parquet"));
    let (had, whole) = (rows_now(&july), fs::read(&july).unwrap());
    // before the merge, and between the merge and the place: it stops, with nothing put in place
    rewrite(&july, |b| b.slice(0, 1));
    assert!(before_merge(&out, "2026-07").unwrap_err().contains("was changed by another program while this run was at work"));
    fs::remove_file(&july).unwrap();
    assert!(before_merge(&out, "2026-07").unwrap_err().contains("went away while this run was at work"));
    put(&whole, &july);
    take(&out, "test", &[], None).unwrap();
    let parts = out.join("_parts");
    crate::parse::run(vec![job(&b)], &d.join("other"), "t@x", 2, false, true, None);
    assert!(fs::rename(d.join("other/_parts"), &parts).is_ok());
    let m = crate::parse::merge_month(&parts, "2026-07", &out, "t@x");
    rewrite(&july, |b| b.slice(0, 1));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::parse::publish(&out, &[m])));
    assert!(r.is_err() && rows_now(&july) == 1 && !out.join("_unsealed.tsv").exists());
    // when its months are in their places: one that it wrote is cut, and one that it did not touch goes
    put(&whole, &july);
    take(&out, "test", &[], None).unwrap();
    merge(&out, &[&b]);
    let now = rows_now(&july);
    assert_eq!(placed(&out, "test"), Ok(vec![]));
    build_at(&out, "2026-08");
    put(&whole, &july);
    take(&out, "test", &[], None).unwrap();
    merge(&out, &[&b]);
    rewrite(&july, |b| b.slice(0, had as usize));
    let of_june = rows_now(&june);
    fs::remove_file(&june).unwrap();
    let lost = |month: &str, had, now, gone| Changed { month: month.into(), had, now, gone, same_keys: false };
    assert_eq!(placed(&out, "test").unwrap(), [lost("2026-06", of_june, 0, true), lost("2026-07", now, had, false)]);
    assert_eq!(super::lost(&out).iter().map(|l| (l.month.as_str(), l.rows)).collect::<Vec<_>>(), [("2026-06", of_june), ("2026-07", now - had)]);
    assert_eq!(check(&out, true), Ok(vec![]), "the list is as the files are");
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
    assert!(r.is_err() && fs::read(&f).unwrap() == bad && !out.join("_unsealed.tsv").exists(), "nothing was put in place");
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

/// A month that lost rows is a loss until it has them again: rows that come later do not make up for them, and a copy that is put
/// back lacks the ones that came after it.
#[test]
fn a_loss_is_known_until_the_rows_are_back() {
    let d = tmp("still-lost");
    let (a, b, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    fs::write(&b, lines(3, 40)).unwrap();
    let f = out.join("2026-07.parquet");
    let lacks = || lost(&out).iter().map(|l| l.rows).collect::<Vec<_>>();
    // what a run finds first, and takes into the list
    let run = || {
        let found = check(&out, true).unwrap();
        take(&out, "test", &found, None).unwrap();
        found
    };
    merge(&out, &[&a]);
    run();
    let (good, had) = (fs::read(&f).unwrap(), rows_now(&f));
    rewrite(&f, |b| b.slice(0, 2));
    let found = run();
    assert_eq!(found, [Changed { month: "2026-07".into(), had, now: 2, gone: false, same_keys: false }]);
    assert_eq!((run(), lacks()), (vec![], vec![had - 2]), "said once, and kept");
    assert!(lost(&out)[0].to_string().starts_with(&format!("the month 2026-07 lacks {} that it had (found on 20", rows(had - 2))));
    // many rows come in: more than it had
    merge(&out, &[&b]);
    run();
    let now = rows_now(&f);
    assert!(now > had && lacks() == [had - 2]);
    // it goes as a whole, and then the copy from before all this is put back
    let whole = fs::read(&f).unwrap();
    fs::remove_file(&f).unwrap();
    assert!(run()[0].gone && lacks() == [had - 2 + now]);
    put(&good, &f);
    let found = run();
    assert_eq!(found, [Changed { month: "2026-07".into(), had: 0, now: had, gone: false, same_keys: false }]);
    assert!(found[0].to_string().contains(&format!("is there again, with {}", rows(had))) && !found[0].lost());
    assert_eq!((run(), lacks()), (vec![], vec![now - 2]), "what came after the copy is missing");
    // the one from before it went brings these back as well; and what a run writes that is killed then brings nothing back
    put(&whole, &f);
    assert_eq!((run()[0].had, lacks()), (had, vec![had - 2]));
    fs::remove_file(&f).unwrap();
    run();
    merge(&out, &[&b]);
    assert_eq!((run(), lacks()), (vec![], vec![had - 2 + now]));
    let _ = fs::remove_dir_all(&d);
}

/// The system does not give the file: no damage, and nobody is sent to a copy.
#[test]
fn a_file_that_may_not_be_read_is_not_damaged() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmp("closed");
    let (a, out) = (d.join("a.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    merge(&out, &[&a]);
    build_at(&out, "2026-08");
    let mode = |m| fs::set_permissions(out.join("2026-07.parquet"), fs::Permissions::from_mode(m)).unwrap();
    mode(0);
    if fs::File::open(out.join("2026-07.parquet")).is_err() { // root may read it all the same
        let why = check(&out, true).unwrap_err();
        assert!(why.contains("Permission denied") && why.contains("nothing is to be put back") && !why.contains("from a copy"), "{why}");
        let now = verify(&out).unwrap().remove(0).1;
        assert!(matches!(&now, Now::Closed(e) if e.contains("Permission denied")) && now.is_bad(), "{now:?}");
        assert!(before_merge(&out, "2026-07").unwrap_err().contains("nothing is to be put back"));
    }
    mode(0o444);
    assert_eq!(verify(&out).unwrap()[0].1, Now::Matches);
    let _ = fs::remove_dir_all(&d);
}

/// Without its list an index still has its months; and a `carry` that was killed is said until it is given again.
#[test]
fn an_index_without_a_list_and_a_carry_without_an_end() {
    let d = tmp("no-list");
    let (a, old, out) = (d.join("a.jsonl"), d.join("old"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    merge(&out, &[&a]);
    let n = rows_now(&out.join("2026-07.parquet"));
    fs::remove_file(out.join("_unsealed.tsv")).unwrap();
    assert_eq!(verify(&out).unwrap().iter().map(|x| (x.0.month.as_str(), &x.1)).collect::<Vec<_>>(), [("2026-07", &Now::Unknown(n))]);
    fs::create_dir_all(&old).unwrap();
    let marks = || fs::read_to_string(out.join("_unsealed.tsv")).unwrap_or_default().lines().filter(|l| l.starts_with("carry")).count();
    begin_carry(&out, &old);
    begin_carry(&out, &d);
    take(&out, "test", &[], None).unwrap();
    settled(&out);
    assert_eq!(marks(), 2, "a run does not end them");
    end_carry(&out, &old);
    assert_eq!(marks(), 1);
    begin_carry(&out, &old);
    fs::remove_dir(&old).unwrap();
    take(&out, "test", &[], None).unwrap();
    assert_eq!(marks(), 1, "what is not there any more is said once");
    end_carry(&out, &d);
    assert!(!out.join("_unsealed.tsv").exists());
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
