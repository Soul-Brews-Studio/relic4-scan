//! The months that lack rows: how that is counted, and when it ends.

use super::tests::{merge, put, rewrite, rows_now};
use super::*;
use crate::parse::tests::{lines, tmp};

fn lacks(out: &Path) -> Vec<u64> {
    lost(out).iter().map(|l| l.rows).collect()
}

/// What a run does with the months before it reads a row.
fn begin(out: &Path) -> Vec<Changed> {
    let found = check(out, true).unwrap();
    take(out, "test", &found, None, &|| Ok(())).unwrap();
    found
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
    let run = || begin(&out);
    merge(&out, &[&a]);
    run();
    let (good, had) = (fs::read(&f).unwrap(), rows_now(&f));
    rewrite(&f, |b| b.slice(0, 2));
    let found = run();
    assert_eq!(found, [Changed { month: "2026-07".into(), had, now: 2, gone: false, same_keys: false }]);
    assert_eq!((run(), lacks(&out)), (vec![], vec![had - 2]), "said once, and kept");
    let missed = |at: Option<i64>| {
        let mut l = load(&out).unwrap();
        let of = l.lost.as_mut().unwrap().get_mut("2026-07").unwrap();
        let was = of.at;
        of.at = at.unwrap_or(was);
        fs::write(path(&out), serde_json::to_vec(&l).unwrap()).unwrap();
        was
    };
    assert!(lost(&out)[0].to_string().starts_with(&format!("the month 2026-07 lacks {} that it had (found on 20", rows(had - 2))));
    missed(Some(5));
    // many rows come in: more than it had
    merge(&out, &[&b]);
    run();
    let now = rows_now(&f);
    assert!(now > had && lacks(&out) == [had - 2]);
    assert_eq!(missed(None), 5, "rows that come in are no loss");
    let (entry, all) = (list(&out).unwrap()[0].lacks.clone().unwrap(), load(&out).unwrap().lost.unwrap());
    assert_eq!((entry.rows, entry.at), (had - 2, all["2026-07"].at), "the entry says it as well");
    // it goes as a whole, and then the copy from before all this is put back
    let whole = fs::read(&f).unwrap();
    fs::remove_file(&f).unwrap();
    assert_eq!(still_lack(&out, &check(&out, true).unwrap()).iter().map(|l| l.rows).collect::<Vec<_>>(), [had - 2 + now], "more than went away now");
    assert!(run()[0].gone && lacks(&out) == [had - 2 + now]);
    assert!(missed(Some(6)) > 5, "these were missed now");
    put(&good, &f);
    assert_eq!(lacks(&out), [now - 2], "it counts from when it is there, not from the next run on");
    let found = run();
    assert!(missed(None) > 6, "it lacks others now than before");
    assert_eq!(found, [Changed { month: "2026-07".into(), had: 0, now: had, gone: false, same_keys: false }]);
    assert!(found[0].to_string().contains(&format!("is there again, with {}", rows(had))) && !found[0].lost());
    assert_eq!((run(), lacks(&out)), (vec![], vec![now - 2]), "what came after the copy is missing");
    // the one from before it went brings these back as well; and what a run writes that is killed then brings nothing back
    put(&whole, &f);
    assert_eq!((run()[0].had, lacks(&out)), (had, vec![had - 2]));
    fs::remove_file(&f).unwrap();
    run();
    merge(&out, &[&b]);
    assert_eq!((run(), lacks(&out)), (vec![], vec![had - 2 + now]));
    let _ = fs::remove_dir_all(&d);
}

/// The last release writes the list without what it does not know. The loss stays known until the rows are back, or are not missed any more.
#[test]
fn a_loss_outlives_a_run_of_an_older_version() {
    let d = tmp("older-run");
    let (a, out) = (d.join("a.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    merge(&out, &[&a]);
    build_at(&out, "2026-08");
    let (f, list) = (out.join("2026-07.parquet"), path(&out));
    let had = rows_now(&f);
    rewrite(&f, |b| b.slice(0, 1));
    take(&out, "test", &check(&out, true).unwrap(), None, &|| Ok(())).unwrap();
    let older = || {
        let mut l: serde_json::Value = serde_json::from_slice(&fs::read(&list).unwrap()).unwrap();
        l.as_object_mut().unwrap().remove("lost").unwrap();
        l["months"][0].as_object_mut().unwrap().remove("lacks").unwrap();
        fs::write(&list, l.to_string()).unwrap();
    };
    older();
    assert_eq!(lacks(&out), [had - 1]);
    build_at(&out, "2026-08");
    assert!(super::list(&out).unwrap()[0].lacks.as_ref().is_some_and(|l| l.rows == had - 1), "the next run writes it again");
    // the list of a store has it in the entries alone, and the copy is not there
    let mut l = load(&out).unwrap();
    l.lost = None;
    fs::write(&list, serde_json::to_vec(&l).unwrap()).unwrap();
    fs::remove_file(copy_of(&out)).unwrap();
    assert_eq!(lacks(&out), [had - 1]);
    // a damaged list: which months lack rows is known all the same
    build_at(&out, "2026-08");
    fs::write(&list, "{").unwrap();
    build_at(&out, "2026-08");
    assert_eq!(lacks(&out), [had - 1]);
    assert!(accept(&out, "2026-06").unwrap_err().contains("is not one that lacks rows"));
    assert_eq!((accept(&out, "2026-07"), lacks(&out), copy_of(&out).exists()), (Ok(had - 1), vec![], false));
    assert!(super::list(&out).unwrap()[0].lacks.is_none());
    build_at(&out, "2026-08");
    assert_eq!((check(&out, true), lacks(&out)), (Ok(vec![]), vec![]));
    let _ = fs::remove_dir_all(&d);
}

/// Without a state and a ledger a run reads every transcript there is: what was gone comes back by itself, and only the rest is missing.
#[test]
fn an_index_that_reads_everything_again_misses_only_what_does_not_come_back() {
    let d = tmp("again");
    let (a, b, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    fs::write(&b, lines(3, 4)).unwrap();
    merge(&out, &[&a, &b]);
    fs::write(out.join("_state.tsv"), "").unwrap();
    build_at(&out, "2026-08");
    let f = out.join("2026-07.parquet");
    let had = rows_now(&f);
    let without = |file: Option<&str>| {
        fs::remove_file(&f).unwrap();
        file.into_iter().for_each(|x| fs::remove_file(out.join(x)).unwrap());
        (anew(&out), begin(&out).len())
    };
    assert_eq!((without(None), lacks(&out)), ((false, 1), vec![had]), "its transcripts count as read");
    accept(&out, "2026-07").unwrap();
    merge(&out, &[&a, &b]);
    build_at(&out, "2026-08");
    // no month is left either: the list is of an index that is gone
    assert_eq!((without(Some("_state.tsv")), lacks(&out)), ((true, 0), vec![]));
    merge(&out, &[&a, &b]);
    placed(&out, "test", true, &|| Ok(())).unwrap();
    assert!(lacks(&out).is_empty());
    // another month is there, as in a folder that was made of a store: this one is missed until the end
    let june = lines(2, 3).replace("2026-07", "2026-06");
    fs::write(d.join("june.jsonl"), june).unwrap();
    merge(&out, &[&d.join("june.jsonl")]);
    build_at(&out, "2026-08");
    assert_eq!((without(None), lacks(&out)), ((true, 1), vec![had]));
    merge(&out, &[&b]);
    placed(&out, "test", true, &|| Ok(())).unwrap();
    assert_eq!(lacks(&out), [had - rows_now(&f)], "what no transcript gives");
    merge(&out, &[&a]);
    placed(&out, "test", true, &|| Ok(())).unwrap();
    assert_eq!((rows_now(&f), lacks(&out)), (had, vec![]));
    // another file was there in the meantime, and went away as well: nobody misses its rows when the right ones are back
    assert_eq!((without(None), lacks(&out)), ((true, 1), vec![had]));
    let c = d.join("c.jsonl");
    fs::write(&c, lines(4, 9)).unwrap();
    merge(&d.join("other"), &[&c]);
    let other = fs::read(d.join("other/2026-07.parquet")).unwrap();
    put(&other, &f);
    let more = rows_now(&f);
    begin(&out);
    assert!(more > had && lacks(&out) == [had]);
    assert_eq!((without(None), lacks(&out)), ((true, 1), vec![had + more]));
    merge(&out, &[&a, &b]);
    placed(&out, "test", true, &|| Ok(())).unwrap();
    assert_eq!((rows_now(&f), lacks(&out)), (had, vec![]));
    // a run has put rows there when the other file takes its place, and what they were read from is gone when all is read again
    merge(&out, &[&c]);
    let all = rows_now(&f);
    put(&other, &f);
    placed(&out, "test", false, &|| Ok(())).unwrap();
    assert_eq!((lacks(&out), without(None), lacks(&out)), (vec![all - more], (true, 1), vec![all]));
    merge(&out, &[&a, &b]);
    placed(&out, "test", true, &|| Ok(())).unwrap();
    assert_eq!((rows_now(&f), lacks(&out)), (had, vec![all - had]), "the file from before that run is not all of it");
    let _ = fs::remove_dir_all(&d);
}

/// The file that went away is known by its rows, not by how many they are.
#[test]
fn another_file_with_as_many_rows_brings_none_back() {
    let d = tmp("wrong-file");
    let (a, b, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    fs::write(&b, lines(3, 40)).unwrap();
    merge(&out, &[&a]);
    build_at(&out, "2026-08");
    merge(&d.join("other"), &[&b]);
    let f = out.join("2026-07.parquet");
    let (good, had, other) = (fs::read(&f).unwrap(), rows_now(&f), fs::read(d.join("other/2026-07.parquet")).unwrap());
    fs::remove_file(&f).unwrap();
    begin(&out);
    // one with as many rows, and then one with more
    let c = d.join("c.jsonl");
    fs::write(&c, lines(4, 3)).unwrap();
    merge(&d.join("as-many"), &[&c]);
    put(&fs::read(d.join("as-many/2026-07.parquet")).unwrap(), &f);
    assert_eq!((rows_now(&f), lacks(&out), begin(&out)[0].lost(), lacks(&out)), (had, vec![had], false, vec![had]));
    put(&other, &f);
    assert!(rows_now(&f) > had && lacks(&out) == [had], "before the next run");
    assert!(!begin(&out)[0].lost() && lacks(&out) == [had]);
    put(&good, &f);
    assert!(lacks(&out).is_empty());
    assert!(begin(&out)[0].lost(), "the rows of the other file went away");
    assert_eq!((lacks(&out), begin(&out)), (vec![], vec![]));
    // the right file is put back when the run has just put a row of its own there: that one is missing then
    fs::remove_file(&f).unwrap();
    begin(&out);
    merge(&out, &[&b]);
    let new = rows_now(&f);
    put(&good, &f);
    placed(&out, "test", false, &|| Ok(())).unwrap();
    assert_eq!(lacks(&out), [new]);
    // an older version writes the list and leaves this out: the file that is there is the one that was, and still not all of it
    let mut l = load(&out).unwrap();
    l.months.iter_mut().for_each(|e| e.lacks = None);
    fs::write(path(&out), serde_json::to_vec(&File { lost: None, ..l }).unwrap()).unwrap();
    assert_eq!(lacks(&out), [new]);
    accept(&out, "2026-07").unwrap();
    settled(&out);
    // without a word of a run: another file under the hands of the next one
    let found = check(&out, true).unwrap();
    let list = fs::read(path(&out)).unwrap();
    for change in [&other[..], b""] {
        fs::remove_file(&f).unwrap();
        if !change.is_empty() {
            put(change, &f);
        }
        assert!(take(&out, "test", &found, None, &|| Ok(())).unwrap_err().contains("while this run was at work: run again"));
        assert_eq!(fs::read(path(&out)).unwrap(), list);
    }
    // and one that this run found missing is there again
    let found = check(&out, true).unwrap();
    put(&other, &f);
    assert!(found[0].gone && take(&out, "test", &found, None, &|| Ok(())).unwrap_err().contains("run again"));
    assert_eq!(fs::read(path(&out)).unwrap(), list);
    fs::remove_file(&f).unwrap();
    assert!(begin(&out)[0].gone && lacks(&out) == [had]);
    // meta/ is taken away, to have the tables made anew
    fs::remove_dir_all(out.join("meta")).unwrap();
    assert_eq!((begin(&out).len(), lacks(&out)), (0, vec![had]));
    let _ = fs::remove_dir_all(&d);
}

/// Which files went away says when a loss ends: not the one that somebody else put there since, and not the one that was there
/// before a run put more into it.
#[test]
fn a_loss_ends_with_the_files_that_went_away() {
    let d = tmp("which-files");
    let (a, b, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    fs::write(&b, lines(3, 40)).unwrap();
    merge(&out, &[&a]);
    build_at(&out, "2026-08");
    merge(&d.join("other"), &[&b]);
    let f = out.join("2026-07.parquet");
    let (good, had, other) = (fs::read(&f).unwrap(), rows_now(&f), fs::read(d.join("other/2026-07.parquet")).unwrap());
    // it goes, and the next run has nothing to do with this month; then another file is there for a while
    fs::remove_file(&f).unwrap();
    begin(&out);
    build_at(&out, "2026-08");
    put(&other, &f);
    begin(&out);
    fs::remove_file(&f).unwrap();
    assert!(begin(&out)[0].gone && lacks(&out)[0] > had);
    put(&good, &f);
    assert!(lacks(&out).is_empty(), "nobody misses the rows of the other one");
    begin(&out);
    assert!(lacks(&out).is_empty());
    // a run puts more into it, and it goes before the list says so: the keys there are those of the file before
    merge(&out, &[&b]);
    let all = rows_now(&f);
    fs::remove_file(&f).unwrap();
    placed(&out, "test", false, &|| Ok(())).unwrap();
    assert_eq!(lacks(&out), [all]);
    put(&good, &f);
    assert_eq!(lacks(&out), [all - had]);
    begin(&out);
    assert_eq!(lacks(&out), [all - had]);
    let _ = fs::remove_dir_all(&d);
}

/// Months, list and state are copied over an index from a backup, and what the index has of its own beside them stays.
#[test]
fn what_a_backup_brings_back_is_not_missed() {
    let d = tmp("backup");
    let (a, b, out) = (d.join("a.jsonl"), d.join("b.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    fs::write(&b, lines(3, 4)).unwrap();
    merge(&out, &[&a]);
    build_at(&out, "2026-08");
    let f = out.join("2026-07.parquet");
    let (list, month) = (fs::read(path(&out)).unwrap(), fs::read(&f).unwrap());
    let older = String::from_utf8(list.clone()).unwrap().replace(",\n  \"lost\": {}", "");
    assert!(older.len() < list.len(), "a list says that nothing is lost");
    for (more, list) in [(false, &list[..]), (false, older.as_bytes()), (true, older.as_bytes())] {
        fs::remove_file(&f).unwrap();
        assert!(begin(&out)[0].gone && lacks(&out).len() == 1);
        if more {
            merge(&out, &[&b]);
            assert!(begin(&out).is_empty() && lacks(&out).len() == 1);
        }
        put(list, &path(&out));
        put(&month, &f);
        assert!(copy_of(&out).exists() && lacks(&out).is_empty());
        assert!(begin(&out).is_empty() && lacks(&out).is_empty() && !copy_of(&out).exists());
    }
    let _ = fs::remove_dir_all(&d);
}

/// A merge can leave fewer rows, as those that say the same are one. A run that is killed after that has lost nothing.
#[test]
fn fewer_rows_by_the_hand_of_a_run_are_no_loss() {
    let d = tmp("folded");
    let (a, out) = (d.join("a.jsonl"), d.join("out"));
    fs::write(&a, lines(2, 3)).unwrap();
    merge(&out, &[&a]);
    build_at(&out, "2026-08");
    let f = out.join("2026-07.parquet");
    let from = stamp(&f).ok();
    let folded = |from| {
        rewrite(&f, |b| b.slice(0, 4));
        announce(&out, [("2026-07", 4, f.as_path(), from)].into_iter());
        (check(&out, true).unwrap().len(), verify(&out).unwrap()[0].1.clone())
    };
    let good = fs::read(&f).unwrap();
    assert_eq!(folded(from), (0, Now::Unsealed(4)));
    // an older copy was in the place of the month when the run made its own of it
    fs::remove_file(out.join("_unsealed.tsv")).unwrap();
    put(&good, &f);
    assert_eq!(folded(Some((1, 1))), (1, Now::Changed(4)));
    fs::remove_file(out.join("_unsealed.tsv")).unwrap();
    put(&good, &f);
    folded(from);
    assert_eq!((begin(&out), lacks(&out), verify(&out).unwrap()[0].1.clone()), (vec![], vec![], Now::Matches));
    let _ = fs::remove_dir_all(&d);
}

/// The command that is said to end a loss can be copied into a shell as it is, whatever the folder is called.
#[test]
fn the_folder_in_a_command_is_one_word_for_a_shell() {
    let home = std::env::var("HOME").unwrap();
    let flag = |p: &str| crate::out_flag(Path::new(p));
    assert_eq!([&format!("{home}/.relic-scan"), &format!("{home}/.relic-scan/")].map(|p| flag(p)), ["", ""], "the default one needs none");
    assert_eq!(flag(&format!("{home}/.relic-scan/claude@w-2026")), " --out ~/.relic-scan/claude@w-2026");
    assert_eq!(flag(&format!("{home}/my index")), " --out ~/'my index'");
    for p in ["/tmp/it's $HOME; `x`", "/tmp/a*b", "/tmp/ดัชนี ใหม่"] {
        let said = std::process::Command::new("sh").args(["-c", &format!("printf %s\\\\n{}", flag(p))]).output().unwrap();
        assert_eq!(String::from_utf8(said.stdout).unwrap(), format!("--out\n{p}\n"));
    }
}
