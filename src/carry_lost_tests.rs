//! What an older index had lost before it was carried into a new one. The new one says so too, but for what came back by itself.

use super::*;
use std::path::PathBuf;

const MONTH: &str = "2026-12";

fn month(out: &Path) -> PathBuf {
    out.join(format!("{MONTH}.parquet"))
}

/// How many rows the month lacks, and how many of them an older index had lost.
fn lacks(out: &Path) -> Vec<(u64, u64)> {
    manifest::lost(out).iter().map(|l| (l.rows, l.older)).collect()
}

/// A folder with nothing but this copy of the month.
fn alone(h: &Home, name: &str, out: &Path) -> PathBuf {
    let d = h.0.join(name);
    fs::create_dir_all(&d).unwrap();
    fs::copy(month(out), month(&d)).unwrap();
    d
}

/// An index that lost the five rows of sessions 1 to 3, of which only the first is still on disk. One row has come in since. Then a copy
/// of the month from before session 3, and one of all five rows.
fn lossy(name: &str) -> (Home, PathBuf, PathBuf, PathBuf) {
    let h = Home::new(name);
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    h.write(&f(1), &[line(1, 1, "a1"), line(1, 2, "a2")]);
    h.write(&f(2), &[line(2, 1, "b")]);
    let early = alone(&h, "early", &h.index("old", "t@x", &[], &[]));
    h.write(&f(3), &[line(3, 1, "c1"), line(3, 2, "c2")]);
    let old = h.index("old", "t@x", &[], &[]);
    let whole = alone(&h, "whole", &old);
    [2, 3].iter().for_each(|&n| fs::remove_file(h.path(&f(n))).unwrap());
    fs::remove_file(month(&old)).unwrap();
    h.write(&f(4), &[line(4, 1, "since")]);
    h.index("old", "t@x", &[], &[]);
    assert_eq!(lacks(&old), [(5, 0)]);
    (h, old, early, whole)
}

#[test]
fn what_the_older_index_had_lost_stays_known() {
    let (h, old, _, whole) = lossy("lost");
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!(lacks(&new), []);
    let dry = carry(&old, &new, 2, true).unwrap();
    assert_eq!((dry.lacks.iter().map(|l| (l.rows, l.older)).collect::<Vec<_>>(), lacks(&new)), (vec![(3, 3)], vec![]), "a dry run writes nothing");
    let said = |r: &Carried, dry_run| say(r, "OLD", &new.display().to_string(), dry_run).join("\n");
    assert!(said(&dry, true).contains(&format!("the month {MONTH} would lack 3 rows that an older index had lost")), "{}", said(&dry, true));
    // session 1 came back from its file. However often it is given, and after more runs
    for _ in 0..2 {
        let r = carry(&old, &new, 2, false).unwrap();
        assert!(said(&r, false).contains(&format!("the month {MONTH} lacks 3 rows that an older index had lost")), "{}", said(&r, false));
        assert!(said(&r, false).contains(&format!("`relic-scan seals --accept {MONTH} --out {}`", new.display())), "{}", said(&r, false));
        assert_eq!((h.index("new", "t@x", &[], &[]), lacks(&new)), (new.clone(), vec![(3, 3)]));
        h.write(&format!("{P}/{}.jsonl", uuid(5)), &[line(5, 1, "more")]);
    }
    // the next one that is made anew knows it from this one
    let next = h.index("next", "t@x", &[], &[]);
    carry(&new, &next, 2, false).unwrap();
    assert_eq!(lacks(&next), [(3, 3)]);
    // what this one loses itself comes on top, and then nothing can be carried into it
    let had = h.rows(&new).len() as u64;
    let kept = alone(&h, "kept", &new);
    fs::remove_file(month(&new)).unwrap();
    assert_eq!(lacks(&new), [(3 + had, 3)]);
    assert!(carry(&old, &new, 2, false).unwrap_err().contains("Make a new index"));
    fs::copy(month(&kept), month(&new)).unwrap();
    assert_eq!((lacks(&new), carry(&old, &new, 2, false).is_ok()), (vec![(3, 3)], true));
    // a file with one row more than this one had is put there: no more are missing from before than are missing at all
    fs::remove_file(month(&new)).unwrap();
    fs::copy(month(&whole), month(&new)).unwrap();
    assert_eq!((had, lacks(&new)), (4, vec![(2, 2)]));
    manifest::accept(&new, MONTH).unwrap();
    assert_eq!(lacks(&new), []);
}

#[test]
fn a_copy_that_is_carried_too_ends_it() {
    let (h, old, early, whole) = lossy("copies");
    let all = ["a1", "a2", "b", "c1", "c2", "since"];
    let has = |out: &Path| all.iter().filter(|t| h.rows(out).iter().any(|r| r.contains(&format!(" {t} ")))).count();
    let new = h.index("new", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    // an older copy has a part of them
    assert_eq!((carry(&early, &new, 2, false).unwrap().gone, lacks(&new), has(&new)), (1, vec![(2, 2)], 4));
    assert_eq!((carry(&early, &new, 2, false).unwrap().gone, lacks(&new)), (0, vec![(2, 2)]));
    assert_eq!((carry(&whole, &new, 2, false).unwrap().gone, lacks(&new), has(&new)), (2, vec![], 6));
    assert_eq!((carry(&old, &new, 2, false).unwrap().lacks, lacks(&new)), (vec![], vec![]), "they are here now");
    // the file that went away has all, also a row that today's rules do not give
    let new = h.index("other", "t@x", &[], &[]);
    without(&new, "a2");
    carry(&old, &new, 2, false).unwrap();
    assert_eq!(lacks(&new), [(4, 4)]);
    assert_eq!((carry(&whole, &new, 2, false).unwrap().gone, lacks(&new), has(&new)), (3, vec![], 5));
}

/// A row that is newer than the loss is none of those that came back.
#[test]
fn a_newer_row_does_not_pass_for_a_lost_one() {
    let (h, old, ..) = lossy("newer");
    let day = |n: u32, year: &str| [line(n, 1, "late one"), line(n, 2, "late two")].map(|l| l.replace("2026-12-01T", year));
    let list = manifest::path(&old);
    // the loss was found on December 10
    let mut seals: serde_json::Value = serde_json::from_slice(&fs::read(&list).unwrap()).unwrap();
    seals["lost"][MONTH]["at"] = 1_796_860_800.into();
    fs::write(&list, seals.to_string()).unwrap();
    h.write(&format!("{P}/{}.jsonl", uuid(6)), &day(6, "2026-12-11T"));
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!(carry(&old, &new, 2, false).unwrap().lacks.iter().map(|l| l.rows).collect::<Vec<_>>(), [3]);
    h.write(&format!("{P}/{}.jsonl", uuid(7)), &day(7, "2026-12-09T"));
    let new = h.index("other", "t@x", &[], &[]);
    assert_eq!(carry(&old, &new, 2, false).unwrap().lacks.iter().map(|l| l.rows).collect::<Vec<_>>(), [1], "these can be of them");
}

/// Nothing is missed when every transcript of the month is still there, nor in an index that is only of a part of it.
#[test]
fn rows_that_came_back_are_not_missed() {
    let h = Home::new("came-back");
    (1..4).for_each(|n| h.write(&format!("{P}/{}.jsonl", uuid(n)), &[line(n, 1, "one"), line(n, 2, "two")]));
    let old = h.index("old", "t@x", &[], &[]);
    fs::remove_file(month(&old)).unwrap();
    h.write(&format!("{P}/{}.jsonl", uuid(4)), &[line(4, 1, "since")]);
    assert_eq!((h.index("old", "t@x", &[], &[]), lacks(&old)), (old.clone(), vec![(6, 0)]));
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!((carry(&old, &new, 2, false).unwrap().lacks, lacks(&new)), (vec![], vec![]));
    let codex = h.index("codex", "t@x", &["codex"], &[]);
    assert_eq!((carry(&old, &codex, 2, false).unwrap().lacks, lacks(&codex)), (vec![], vec![]));
}
