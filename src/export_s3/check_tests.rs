//! What an export and --verify say of a store that is not as its lists say, that gives no answer, or that cannot get a month.

use super::tests::{Sent, at, opts};
use super::*;

/// An export, or with `how` a "verify" or an "overwrite": what it did with each object ("same p/2026-07.parquet"), and its counts.
fn go(s: &Sent, how: &str) -> (Vec<String>, Summary) {
    let mut acts = vec![];
    let o = Opts { verify: how == "verify", overwrite: how == "overwrite", ..opts(&s.d, &s.addr) };
    let r = run_with(&o, &mut |i| acts.push(format!("{} {}", i.action, i.key))).unwrap();
    (acts, r)
}

/// The file of a month here, as something else than what was sealed. It can be read-only, so it is not written into.
fn damage(s: &Sent, month: &str) {
    let file = s.d.join(format!("out/{month}.parquet"));
    fs::remove_file(&file).unwrap();
    fs::write(&file, b"damaged").unwrap();
}

/// Both lists name June, the store has lost it, and its file is gone here: no trace of it may go without a word.
#[test]
fn a_month_that_the_store_lost_is_missing() {
    let s = Sent::new("export-s3-gone");
    fs::remove_file(s.d.join("out/2026-06.parquet")).unwrap();
    s.put("2026-06.parquet", None);
    for how in ["verify", "verify", ""] {
        let (acts, r) = go(&s, how);
        assert_eq!((acts[0].as_str(), r.missing, r.same), ("gone p/2026-06.parquet", 1, 2), "{acts:?} {r:?}");
        assert!(r.notes.len() == 1 && r.notes[0].starts_with("2026-06: the lists in the store name it"), "{r:?}");
    }
    // the export took it out of the lists
    let v = go(&s, "verify").1;
    assert_eq!((v.missing, v.same, v.notes.len(), s.says().len()), (0, 4, 0, 2), "{v:?}");
}

/// A list that cannot be read, or that says another thing of a month than its object, is not only older.
#[test]
fn a_list_that_is_wrong_differs() {
    let s = Sent::new("export-s3-wrong-list");
    let (seals, manifest) = ("meta/months.json", "export-manifest.json");
    let good = s.json(manifest);
    let with = |k: &str, v: serde_json::Value| {
        let mut m = good.clone();
        m["objects"]["p/2026-06.parquet"][k] = v;
        m.to_string()
    };
    let (sha, size) = (with("sha256", serde_json::json!("of another file")), with("size", serde_json::json!(1)));
    for (key, bad) in [(seals, "{"), (seals, "[1]"), (manifest, "{"), (manifest, ""), (manifest, sha.as_str()), (manifest, size.as_str())] {
        s.put(key, Some(bad.as_bytes()));
        let (acts, v) = go(&s, "verify");
        assert!(v.differs == 1 && acts.contains(&format!("differs p/{key}")), "{bad}: {acts:?}");
        assert!(v.notes.len() == 1 && v.notes[0].starts_with(&format!("p/{key}: damaged")), "{v:?}");
        s.export().unwrap();
        assert_eq!(s.verify().same, 5, "{bad}");
    }
    // damaged, and its size and hash still those of the good one
    for key in [seals, manifest] {
        s.store.lock().unwrap().get_mut(&at(key)).unwrap().0[0] = b'?';
        assert_eq!(s.verify().differs, 1, "{key}");
        s.export().unwrap();
        assert_eq!(s.verify().same, 5, "{key}");
    }
}

/// An object that lost half of its bytes can have kept its metadata, the hash too. Its size says it.
#[test]
fn an_object_that_was_cut_in_the_store_is_not_the_same() {
    let s = Sent::new("export-s3-cut");
    for key in ["2026-07.parquet", "meta/months.json", "export-manifest.json"] {
        let good = s.store.lock().unwrap()[&at(key)].0.clone();
        s.store.lock().unwrap().get_mut(&at(key)).unwrap().0.truncate(good.len() / 2);
        let (acts, _) = go(&s, "verify");
        assert!(acts.contains(&format!("differs p/{key}")), "{acts:?}");
        // a month waits for --overwrite, a list does not
        assert_eq!(s.export().unwrap().refused, usize::from(key.starts_with("2026")), "{key}");
        go(&s, "overwrite");
        assert!(s.store.lock().unwrap()[&at(key)].0 == good, "{key}");
        assert_eq!(s.verify().same, 5, "{key}");
    }
}

/// --overwrite sent other files of the same size, and was cut off before the lists: the seals there are of the files before them.
#[test]
fn a_seal_of_another_file_of_the_same_size_is_not_taken() {
    let s = Sent::new("export-s3-same-size");
    s.june_goes_and_july_grows();
    for month in ["2026-06", "2026-07"] {
        let other = vec![b'x'; s.object(month).0 as usize];
        s.put(&format!("{month}.parquet"), Some(&other));
    }
    s.export().unwrap();
    let says = s.says();
    assert_eq!(says[0], ("2026-06".into(), None, Some(s.object("2026-06"))));
    assert_eq!(says[1], ("2026-07".into(), None, Some(s.object("2026-07"))));
}

/// --overwrite sent another July and its seal, and was cut off before the manifest. Then July changes here, or its file goes away:
/// the seal in the store is the right one.
#[test]
fn a_seal_that_was_sent_without_its_manifest_stays() {
    let s = Sent::new("export-s3-half-lists");
    let manifest = s.json("export-manifest.json");
    s.june_goes_and_july_grows();
    go(&s, "overwrite");
    let sent = s.says();
    assert_eq!((sent[1].0.as_str(), sent[1].1), ("2026-07", Some(3)));
    for gone in [false, true] {
        s.put("export-manifest.json", Some(manifest.to_string().as_bytes()));
        if gone {
            fs::remove_file(s.d.join("out/2026-07.parquet")).unwrap();
        } else {
            damage(&s, "2026-07");
        }
        s.export().unwrap();
        assert_eq!(s.says(), sent);
    }
}

/// The store has the only whole copies: June is gone here, July is damaged. Then both are cut there, with the hash they had. The
/// lists must not take the new size for the right one: every export and every --verify says it.
#[test]
fn a_month_with_no_whole_copy_left_is_said_every_time() {
    let s = Sent::new("export-s3-cut-last");
    let (says, manifest) = (s.says(), s.json("export-manifest.json"));
    fs::remove_file(s.d.join("out/2026-06.parquet")).unwrap();
    damage(&s, "2026-07");
    let keys = ["2026-06.parquet", "2026-07.parquet"];
    let good = keys.map(|key| s.store.lock().unwrap()[&at(key)].0.clone());
    let set = |i: usize, len: usize| s.store.lock().unwrap().get_mut(&at(keys[i])).unwrap().0 = good[i][..len].to_vec();
    (0..2).for_each(|i| set(i, good[i].len() / 2));
    for how in ["verify", "", "overwrite", "verify"] {
        let (acts, r) = go(&s, how);
        assert!(keys.iter().all(|key| acts.contains(&format!("cut p/{key}"))), "{how}: {acts:?}");
        assert_eq!((r.differs, r.refused, r.changed, r.uploaded), if how == "verify" { (2, 0, 0, 0) } else { (0, 2, 0, 0) }, "{how}");
        assert!(r.notes.len() == 2 && r.notes.iter().all(|n| n.contains("damaged in the store")), "{:?}", r.notes);
        assert_eq!((s.says(), s.json("export-manifest.json")), (says.clone(), manifest.clone()), "{how}");
    }
    // put back there
    (0..2).for_each(|i| set(i, good[i].len()));
    let (acts, v) = go(&s, "verify");
    assert_eq!((v.differs, v.refused, v.changed), (0, 0, 1), "{acts:?}");
    // a manifest that is wrong about the size only: the seal says that the object is whole
    let mut wrong = manifest.clone();
    wrong["objects"]["p/2026-06.parquet"]["size"] = serde_json::json!(1);
    s.put("export-manifest.json", Some(wrong.to_string().as_bytes()));
    assert!(go(&s, "verify").0.contains(&"differs p/export-manifest.json".to_string()));
    s.export().unwrap();
    assert_eq!((s.says(), s.json("export-manifest.json")), (says, manifest));
}

/// The store has lost its seals. June's file is gone here and July's is damaged, but their seals are here, of files of the size
/// that the objects have.
#[test]
fn a_seal_that_the_store_lost_comes_from_here() {
    let s = Sent::new("export-s3-seal-here");
    let first = s.says();
    fs::remove_file(s.d.join("out/2026-06.parquet")).unwrap();
    damage(&s, "2026-07");
    for lost in [None, Some(&b"{"[..])] {
        s.put("meta/months.json", lost);
        assert_eq!(s.export().unwrap().changed, 1);
        assert_eq!(s.says(), first);
    }
    // objects of another size are of other files
    s.put("meta/months.json", None);
    for key in ["2026-06.parquet", "2026-07.parquet"] {
        s.put(key, Some(b"another file"));
    }
    s.export().unwrap();
    assert_eq!(s.says().iter().map(|r| r.1).collect::<Vec<_>>(), [None, None, Some(1)]);
}

/// No list names last month, but it can be there all the same. No answer about it is said, and does not stop the export.
#[test]
fn a_month_that_could_not_be_asked_for_is_counted() {
    let s = Sent::new("export-s3-unasked");
    let last = format!("{}.parquet", three_years(&crate::manifest::bangkok_month())[34]);
    for status in [429, 500, 503, 401, 403] {
        s.answer("HEAD", &last, Some(status));
        let r = s.export().unwrap();
        assert_eq!((r.unasked, r.same, r.notes.len()), (1, 5, 1), "{r:?}");
        assert!(r.notes[0].contains(&format!("HEAD p/{last}: HTTP {status}")), "{r:?}");
    }
    // the connection is dropped so many times
    let cut = |key: &str, times: usize| s.store.lock().unwrap().insert(format!("!HEAD {}", at(key)), (vec![0; times], String::new()));
    for (times, unasked) in [(1, 0), (2, 1)] {
        cut(&last, times);
        assert_eq!(s.export().unwrap().unasked, unasked);
    }
    // June is not here any more, and the lists name it: without an answer they could lose it
    s.june_goes_and_july_grows();
    cut("2026-06.parquet", 1);
    assert_eq!(s.export().unwrap().refused, 1);
    cut("2026-06.parquet", 2);
    assert!(s.export().unwrap_err().starts_with("HEAD p/2026-06.parquet"));
}

/// A copy that lost its metadata: nothing says that the month was sealed again.
#[test]
fn a_copy_without_a_hash_is_not_compared() {
    let s = Sent::new("export-s3-hashless");
    s.store.lock().unwrap().get_mut(&at("2026-07.parquet")).unwrap().1.clear();
    for (how, counts) in [("", (1, 0)), ("verify", (0, 1))] {
        let (acts, r) = go(&s, how);
        assert_eq!((acts[1].as_str(), (r.refused, r.differs), r.same), ("no hash p/2026-07.parquet", counts, 4), "{r:?}");
        assert!(r.notes.len() == 1 && r.notes[0].starts_with("2026-07: the copy in the store has no hash"), "{r:?}");
    }
    assert_eq!(go(&s, "overwrite").0[1], "upload p/2026-07.parquet");
    assert_eq!(s.verify().same, 5);
}

/// Damaged here and never sent: there is no copy in the store that stays, or that could be put back.
#[test]
fn a_month_that_is_changed_here_and_not_in_the_store_says_both() {
    let s = Sent::new("export-s3-no-copy");
    damage(&s, "2026-07");
    let r = s.export().unwrap();
    assert!((r.changed, r.missing) == (1, 0) && r.notes[0].contains("what the store has stays"), "{r:?}");
    s.put("2026-07.parquet", None);
    for how in ["verify", ""] {
        let (acts, r) = go(&s, how);
        assert_eq!((acts[1].as_str(), r.changed, r.missing, r.notes.len()), ("no copy p/2026-07.parquet", 1, 1, 1), "{r:?}");
        assert!(r.notes[0].starts_with("2026-07: not in the store") && !r.notes[0].contains("stays"), "{r:?}");
    }
}

/// July lost rows here, and a run has sealed what was left: it is as it was sealed, and the copy in the store from before that is the
/// better one, however many rows have come in here since.
#[test]
fn a_month_that_lost_rows_here_does_not_replace_its_copy() {
    let s = Sent::new("export-s3-lost");
    // July has three rows here now; the copy there has one
    s.june_goes_and_july_grows();
    let list = s.d.join("out/meta/months.json");
    let whole = fs::read(&list).unwrap();
    let mut seals: serde_json::Value = serde_json::from_slice(&whole).unwrap();
    let july = seals["months"].as_array().unwrap().iter().position(|m| m["month"] == "2026-07").unwrap();
    seals["months"][july]["lacks"] = serde_json::json!({"rows": 7, "at": 1, "files": ["a"]});
    seals["lost"] = serde_json::json!({"2026-07": {"rows": 7, "at": 1}, "2026-06": {"rows": 2, "at": 1}});
    seals["carried"] = serde_json::json!({"2026-07": {"rows": 3, "files": ["of this folder"]}});
    fs::write(&list, seals.to_string()).unwrap();
    let first = s.says();
    for how in ["", "overwrite", "verify"] {
        let (acts, r) = go(&s, how);
        assert_eq!((acts[0].as_str(), r.changed, r.refused + r.differs, s.says()), ("changed p/2026-07.parquet", 1, 0, first.clone()), "{how}: {r:?}");
        assert!(r.notes.contains(&"2026-07: it lacks 7 rows here that were lost: not sent, and what the store has stays".to_string()), "{r:?}");
    }
    // without a copy there it is the best there is. That copy lacks the same rows, so the next one can replace it
    s.put("2026-07.parquet", None);
    assert_eq!(go(&s, "").0[0], "upload p/2026-07.parquet");
    let there = s.json("meta/months.json");
    assert!(there["months"][1]["lacks"]["rows"] == 7 && there["lost"].is_null() && there["carried"].is_null(),
            "it is said of the copy there, and nothing of what only this folder lacks or was given: {there}");
    let good = s.store.lock().unwrap().get(&at("2026-07.parquet")).unwrap().1.clone();
    s.store.lock().unwrap().get_mut(&at("2026-07.parquet")).unwrap().1.clear();
    assert_eq!((go(&s, "").0[0].as_str(), go(&s, "overwrite").0[0].as_str()), ("no hash p/2026-07.parquet", "upload p/2026-07.parquet"));
    assert_eq!(s.store.lock().unwrap().get(&at("2026-07.parquet")).unwrap().1, good);
    // what it lacks here against what the copy there lacks: rows and the files that they were in. When each was found says nothing
    for (rows, files, there_rows, there, goes) in [
        (5, &["a"][..], 7, &["a"][..], "upload"), // a new index has some of them again
        (8, &["a"], 7, &["a"], "changed"),        // more are missed here
        (3, &["b"], 7, &["a"], "changed"),        // others
        (7, &["a", "b"], 7, &["a"], "changed"),   // and others too
        (4, &["b"], 9, &["a", "b"], "upload"),    // one of the two files is back here
        (4, &[], 4, &[], "changed"),              // nobody knows which
    ] {
        s.put("2026-07.parquet", None);
        for (at_, rows, files, want) in [(1, there_rows, there, "upload"), (2, rows, files, goes)] {
            seals["months"][july]["lacks"] = serde_json::json!({"rows": rows, "at": at_, "files": files, "older": rows});
            fs::write(&list, seals.to_string()).unwrap();
            assert_eq!(go(&s, "overwrite").0[0], format!("{want} p/2026-07.parquet"), "{files:?} here and {there:?} there");
            s.store.lock().unwrap().get_mut(&at("2026-07.parquet")).unwrap().1.clear();
        }
    }
    // and once it has its rows again, it goes as usual
    s.put("2026-07.parquet", Some(b"another file"));
    fs::write(&list, &whole).unwrap();
    assert_eq!((go(&s, "").1.refused, go(&s, "overwrite").0[0].as_str()), (1, "upload p/2026-07.parquet"));
}

/// `--list` needs one of the two lists.
#[test]
fn one_list_is_enough_for_the_table() {
    let s = Sent::new("export-s3-one-list");
    let list_now = || list::list(&opts(&s.d, &s.addr));
    let sizes = |rows: &[list::Row]| rows.iter().map(|r| (r.month.clone(), r.stored.as_ref().map(|o| o.0))).collect::<Vec<_>>();
    let (all, note) = list_now().unwrap();
    assert_eq!((all.len(), note), (3, None));
    for key in ["meta/months.json", "export-manifest.json"] {
        // `null` and an error page of the store are JSON too
        for bad in [None, Some(&b"{"[..]), Some(&b"null"[..]), Some(&b"{\"error\": \"no\"}"[..])] {
            s.put(key, bad);
            let (rows, note) = list_now().unwrap();
            assert_eq!(sizes(&rows), sizes(&all), "{key}");
            assert!(note.is_some_and(|n| n.starts_with(&format!("p/{key}"))), "{key}");
        }
        // an export writes the lost one again
        s.export().unwrap();
        assert_eq!(list_now().unwrap().0, all);
    }
    for key in ["meta/months.json", "export-manifest.json"] {
        s.put(key, None);
    }
    assert!(list_now().unwrap_err().contains("nothing was exported"));
}

/// `run --day` makes an index of some days. Its part of a month is not the month.
#[test]
fn a_part_of_a_month_is_not_sent_as_the_month() {
    let s = Sent::new("export-s3-part");
    let first = s.says();
    fs::write(s.d.join("out/_range"), "2026-06-15\t2026-08-31\tx\n").unwrap();
    // the store has June whole: it is neither refused nor different, and stays as it is
    for how in ["", "verify"] {
        let (acts, r) = go(&s, how);
        assert_eq!((acts[0].as_str(), r.refused + r.differs, r.same, r.notes.len()), ("part p/2026-06.parquet", 0, 4, 1), "{acts:?} {r:?}");
    }
    assert_eq!(s.says(), first);
    // it has neither June nor August: August goes there
    for key in ["2026-06.parquet", "2026-08.parquet"] {
        s.put(key, None);
    }
    s.export().unwrap();
    assert_eq!(s.says(), first[1..].to_vec());
    assert!(!s.store.lock().unwrap().contains_key(&at("2026-06.parquet")));

    for (from, to, month, whole) in [
        ("2026-05-01", "2026-05-31", "2026-05", true), ("2026-05-02", "2026-05-02", "2026-05", false), ("2026-05-02", "", "2026-05", false),
        ("", "2026-05-30", "2026-05", false), ("2026-04-20", "", "2026-05", true), ("2026-02-01", "2026-02-28", "2026-02", true),
        ("2026-02-01", "2026-02-27", "2026-02", false), ("2028-02-01", "2028-02-28", "2028-02", false),
    ] {
        let r = crate::range::Range { from: from.into(), to: to.into(), label: String::new() };
        assert_eq!(r.holds_month(month), whole, "{r:?}");
    }
}

/// The page of an older version does not know `changed`: with the other counts alone it must not call such a month well.
#[test]
fn the_page_gets_a_changed_month_as_a_difference_too() {
    let m = Summary { same: 2, changed: 1, closed: true, notes: vec!["why".into()], ..Default::default() };
    let of = |job: &str| {
        let j = crate::s3job::summary(job, &m);
        ["differs", "refused", "changed", "closed", "notes"].map(|k| j[k].to_string()).join(" ")
    };
    assert_eq!((of("check"), of("send")), (r#"1 0 1 true ["why"]"#.into(), r#"0 1 1 true ["why"]"#.into()));
}

/// The command, the page and the terminal view all show these.
#[test]
fn a_note_names_three_months_and_counts_the_others() {
    let items: Vec<Item> = (1..=5).map(|m| Item { key: format!("p/2026-0{m}.parquet"), size: 1, action: "refused" }).collect();
    let none = BTreeMap::new();
    let n = notes(&items, &none, false, &[]);
    assert!(n.len() == 1 && n[0].starts_with("2026-01, 2026-02, 2026-03 and 2 more: not the same"), "{n:?}");
    assert!(notes(&[], &none, false, &[]).is_empty() && notes(&[], &none, true, &[])[0].contains("GET is refused"));
}
