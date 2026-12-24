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
    let said = |r: &Carried, dry_run| say(r, "OLD", dry_run).join("\n");
    assert!(said(&dry, true).contains(&format!("the month {MONTH} would lack up to 3 rows that an older index had lost")), "{}", said(&dry, true));
    // session 1 came back from its file. However often it is given, and after more runs
    for _ in 0..2 {
        let r = carry(&old, &new, 2, false).unwrap();
        assert!(said(&r, false).contains(&format!("the month {MONTH} lacks up to 3 rows that an older index had lost")), "{}", said(&r, false));
        assert!(said(&r, false).contains("No transcript that this index has read has them") && !said(&r, false).contains("--accept"), "{}", said(&r, false));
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
    let says = crate::meta::months(&new)["lost"][0]["says"].to_string();
    assert!(says.contains(&format!("the month {MONTH} lacks {had} rows that it had, and up to 3 rows that an older index had lost (found on ")), "{says}");
    assert!(says.contains(&format!("`relic-scan seals --accept {MONTH} --out {}` takes", new.display())), "{says}");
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

fn f(n: u32) -> String {
    format!("{P}/{}.jsonl", uuid(n))
}

/// The list of an index's months, changed by hand.
fn list_of(out: &Path, change: impl FnOnce(&mut serde_json::Value)) {
    let list = manifest::path(out);
    let mut seals = serde_json::from_slice(&fs::read(&list).unwrap()).unwrap();
    change(&mut seals);
    fs::write(&list, seals.to_string()).unwrap();
}

/// The loss was found on December 10, and not today.
fn found_on_the_10th(old: &Path) {
    list_of(old, |seals| seals["lost"][MONTH]["at"] = 1_796_860_800.into());
}

/// Only a line that the older index had read before can have come back.
#[test]
fn a_row_that_it_never_had_does_not_pass_for_a_lost_one() {
    let (h, old, _, whole) = lossy("never");
    let days = |year: &str| [1, 2].map(|i| line(6, i, "of another").replace("2026-12-01T", year));
    let lacks_in = |name: &str| {
        let new = h.index(name, "t@x", &[], &[]);
        (carry(&old, &new, 2, false).unwrap().lacks.iter().map(|l| l.rows).collect::<Vec<_>>(), new)
    };
    found_on_the_10th(&old);
    // a file that it has never seen, with rows of the days before that
    h.write(&f(6), &days("2026-12-09T"));
    assert_eq!(lacks_in("file").0, [3]);
    // one that it knows, which went on: with a line of the day after, and with one that a slow disk wrote later
    let known = [line(1, 1, "a1"), line(1, 2, "a2")];
    let and = |day: &str, n: u32| known.iter().cloned().chain([line(1, n, "went on").replace("2026-12-01T", day)]).collect::<Vec<_>>();
    h.write(&f(1), &and("2026-12-11T", 3));
    assert_eq!(lacks_in("later").0, [3]);
    h.write(&f(1), &and("2026-12-09T", 3));
    let (lacks, new) = lacks_in("line");
    assert_eq!(lacks, [3]);
    // its home has another name now: these are still the files that it had read
    fs::rename(h.path(".claude"), h.path(".claude-moved")).unwrap();
    assert_eq!(lacks_in("moved").0, [3]);
    carry(&whole, &new, 2, false).unwrap();
    assert_eq!(super::lost::lacks(&new), []);
}

/// Nor can a row from after the loss, of a line that the older index has read since: its rules gave no row of it.
#[test]
fn a_row_from_after_the_loss_does_not_pass_for_a_lost_one() {
    let (h, old, ..) = lossy("after");
    found_on_the_10th(&old);
    h.write(&f(1), &[line(1, 1, "a1"), line(1, 2, "a2"), line(1, 3, "went on").replace("2026-12-01T", "2026-12-11T")]);
    h.index("old", "t@x", &[], &[]);
    let mut lost = serde_json::Value::Null;
    list_of(&old, |seals| lost = seals["lost"].clone());
    without(&old, "went on"); // it makes the list anew
    list_of(&old, |seals| seals["lost"] = lost);
    assert_eq!(lacks(&old), [(5, 0)]);
    let new = h.index("new", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    assert_eq!(lacks(&new), [(3, 3)]);
}

/// The same message in another file of its session is a row that the older index has, and not one that it lost.
#[test]
fn a_message_that_another_file_says_did_not_come_back() {
    let (h, old, ..) = lossy("two-files");
    let twice = line(5, 1, "twice");
    h.write(&f(5), std::slice::from_ref(&twice));
    h.write(&f(5).replace("/-w/", "/-w2/"), &[twice.replacen("{", "{\"slug\":\"x\",", 1)]);
    h.index("old", "t@x", &[], &[]);
    fs::remove_file(h.path(&f(5))).unwrap();
    let new = h.index("new", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    assert_eq!(lacks(&new), [(3, 3)]);
}

/// A row of another month, whose transcript stays: an index without any month file is none to carry.
fn november(h: &Home) {
    h.write(&format!("{P}/{}.jsonl", uuid(9)), &[line(9, 1, "before").replace("2026-12-", "2026-11-")]);
}

/// An older index with sessions of its own, whose transcripts are gone.
fn another(name: &str, n: std::ops::Range<u32>) -> (Home, PathBuf) {
    let h = Home::new(name);
    november(&h);
    n.clone().for_each(|n| h.write(&format!("{P}/{}.jsonl", uuid(n)), &[line(n, 1, &format!("other {n}"))]));
    let out = h.index("old", "t@x", &[], &[]);
    n.for_each(|n| fs::remove_file(h.path(&format!("{P}/{}.jsonl", uuid(n)))).unwrap());
    (h, out)
}

/// Rows that another index brings do not make up for a loss, however many they are and whichever comes first. Two losses are two.
#[test]
fn two_older_indexes_do_not_hide_what_one_had_lost() {
    let (h, old, _, whole) = lossy("two");
    let (_o, other) = another("two-other", 10..14);
    let new = h.index("one-way", "t@x", &[], &[]);
    assert_eq!([&old, &other].map(|o| (carry(o, &new, 2, false).unwrap().gone, lacks(&new))), [(0, vec![(3, 3)]), (4, vec![(3, 3)])]);
    let new = h.index("other-way", "t@x", &[], &[]);
    assert_eq!([&other, &old].map(|o| (carry(o, &new, 2, false).unwrap().gone, lacks(&new))), [(4, vec![]), (0, vec![(3, 3)])]);
    // the other one loses its month as well, and a copy of each brings its rows back
    let copy = alone(&h, "copy-of-other", &other);
    fs::remove_file(month(&other)).unwrap();
    for (name, order, first) in [("a", [&old, &other], 3), ("b", [&other, &old], 4)] {
        let new = h.index(name, "t@x", &[], &[]);
        assert_eq!(order.map(|o| { carry(o, &new, 2, false).unwrap(); lacks(&new) }), [vec![(first, first)], vec![(7, 7)]]);
        // given once more they say the same, and since when
        let at = |out: &Path| manifest::lost(out)[0].at;
        let list = fs::read_to_string(manifest::path(&new)).unwrap().replace(&format!("\"at\": {}", at(&new)), "\"at\": 5");
        fs::write(manifest::path(&new), list).unwrap();
        order.iter().for_each(|o| drop(carry(o, &new, 2, false).unwrap()));
        assert_eq!((lacks(&new), at(&new)), (vec![(7, 7)], 5));
        carry(&whole, &new, 2, false).unwrap();
        assert_eq!(lacks(&new), [(4, 4)]);
        carry(&copy, &new, 2, false).unwrap();
        assert_eq!(lacks(&new), []);
    }
}

/// As many rows as were lost do not say that it was these: not when a copy brings them, and not when they are here.
#[test]
fn as_many_rows_do_not_end_a_loss() {
    let (h, old, _, whole) = lossy("as-many");
    let new = h.index("new", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    without(&whole, "a1");
    assert_eq!((carry(&whole, &new, 2, false).unwrap().gone, lacks(&new)), (3, vec![(1, 1)]));
    // of two rows one is here, and beside it one of a line that gave none before the loss
    let h = Home::new("as-many-here");
    november(&h);
    h.write(&f(1), &[line(1, 1, "stays"), line(1, 2, "gives a row today")]);
    h.write(&f(2), &[line(2, 1, "goes")]);
    let old = h.index("old", "t@x", &[], &[]);
    without(&old, "gives a row today");
    fs::remove_file(month(&old)).unwrap();
    h.index("old", "t@x", &[], &[]);
    fs::remove_file(h.path(&f(2))).unwrap();
    assert_eq!(lacks(&old), [(2, 0)]);
    let new = h.index("new", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    assert_eq!(lacks(&new), [(1, 1)]);
}

/// A copy whose month was replaced after its list was written: the file that went away is not in it.
#[test]
fn a_month_that_was_replaced_is_not_the_one_in_the_list() {
    let (h, old, _, whole) = lossy("replaced");
    let (_o, other) = another("replaced-other", 10..17);
    let new = h.index("new", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    manifest::build_at(&whole, &manifest::bangkok_month());
    fs::copy(month(&other), month(&whole)).unwrap();
    assert_eq!((carry(&whole, &new, 2, false).unwrap().gone, lacks(&new)), (7, vec![(3, 3)]));
}

/// The older index loses its month once more after it was carried: that loss has the first one in it.
#[test]
fn a_loss_that_grew_is_one() {
    let (h, old, ..) = lossy("grew");
    november(&h);
    let new = h.index("new", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    assert_eq!(lacks(&new), [(3, 3)]);
    h.write(&f(7), &[line(7, 1, "later")]);
    h.index("old", "t@x", &[], &[]);
    [h.path(&f(7)), month(&old)].iter().for_each(|p| fs::remove_file(p).unwrap());
    h.index("old", "t@x", &[], &[]);
    assert_eq!(lacks(&old), [(7, 0)]);
    carry(&old, &new, 2, false).unwrap();
    assert_eq!(lacks(&new), [(4, 4)], "the three rows from before, and the later one");
}

/// The transcripts are put back, and a run reads them: when the older index is given once more, nothing is missed.
#[test]
fn transcripts_that_are_put_back_end_a_loss() {
    let (h, old, ..) = lossy("put-back");
    let new = h.index("new", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    h.write(&f(2), &[line(2, 1, "b")]);
    h.write(&f(3), &[line(3, 1, "c1"), line(3, 2, "c2")]);
    h.index("new", "t@x", &[], &[]);
    assert_eq!(lacks(&new), [(3, 3)], "a run does not know which rows are missing");
    assert_eq!((carry(&old, &new, 2, false).unwrap().lacks, lacks(&new)), (vec![], vec![]));
}

/// The month went away, rows came in, and it went away again: a copy of the first file has not all of it.
#[test]
fn a_month_that_was_lost_twice_is_not_whole_with_one_of_its_files() {
    let (h, old, _, whole) = lossy("twice");
    let second = alone(&h, "second", &old);
    november(&h);
    h.index("old", "t@x", &[], &[]);
    fs::remove_file(month(&old)).unwrap();
    fs::remove_file(h.path(&format!("{P}/{}.jsonl", uuid(4)))).unwrap();
    h.index("old", "t@x", &[], &[]);
    assert_eq!(lacks(&old), [(6, 0)]);
    let after = |name: &str, copies: &[&PathBuf]| {
        let new = h.index(name, "t@x", &[], &[]);
        std::iter::once(&old).chain(copies.iter().copied()).map(|o| { carry(o, &new, 2, false).unwrap(); lacks(&new) }).collect::<Vec<_>>()
    };
    assert_eq!(after("a", &[&whole, &second]), [vec![(4, 4)], vec![(1, 1)], vec![]]);
    assert_eq!(after("b", &[&second, &whole]), [vec![(4, 4)], vec![(3, 3)], vec![]]);
}

/// An index of some days misses the rows of a month that lies in them whole.
#[test]
fn an_index_of_some_days_knows_what_its_months_lack() {
    let (h, old, ..) = lossy("days");
    for (from, to, n) in [("2026-12-01", "2026-12-31", 1), ("2026-11-30", "", 1), ("", "2026-12-31", 1), ("2026-12-02", "2026-12-31", 0), ("2026-12-01", "2026-12-30", 0)] {
        let name = format!("days{from}{to}");
        let new = h.index(&name, "t@x", &[], &[]);
        fs::write(new.join("_range"), format!("{from}\t{to}\tsome\n")).unwrap();
        carry(&old, &new, 2, false).unwrap();
        assert_eq!(lacks(&new), vec![(3, 3); n], "{name}");
    }
}

/// The month's row of `text` once more, as a row that only an older rule gave.
fn with_another(out: &Path, text: &str) {
    edit(out, |b| {
        let i = col::<StringArray>(&b, "text").iter().position(|t| t == Some(text)).unwrap();
        let one = b.slice(i, 1);
        let one = put(one, "idx", Int64Array::from(vec![70]));
        arrow::compute::concat_batches(&b.schema(), &[b, put(one, "text", StringArray::from(vec!["by an older rule"]))]).unwrap()
    });
    manifest::build_at(out, &manifest::bangkok_month());
}

/// Every transcript that the older index had read is there: what is not here is what today's rules do not give, and nobody misses it.
/// One row that an index before it had brought is of no transcript that it knew.
#[test]
fn only_rows_that_no_transcript_gives_are_missed() {
    let f = |n: u32| format!("{P}/{}.jsonl", uuid(n));
    for brought in [false, true] {
        let h = Home::new(if brought { "brought" } else { "older-rules" });
        november(&h);
        h.write(&f(1), &[line(1, 1, "stays")]);
        h.write(&f(2), &[line(2, 1, "goes first")]);
        let before = h.index("before", "t@x", &[], &[]);
        fs::remove_file(h.path(&f(2))).unwrap();
        let old = h.index("old", "t@x", &[], &[]);
        if brought {
            assert_eq!(carry(&before, &old, 2, false).unwrap().gone, 1);
        } else {
            with_another(&old, "stays");
        }
        fs::remove_file(month(&old)).unwrap();
        h.index("old", "t@x", &[], &[]);
        assert_eq!(lacks(&old), [(2, 0)]);
        let new = h.index("new", "t@x", &[], &[]);
        let missed = if brought { vec![(1, 1)] } else { vec![] };
        assert_eq!((carry(&old, &new, 2, false).unwrap().lacks.len(), lacks(&new)), (missed.len(), missed.clone()));
        // the index before it has the very rows that went away
        carry(&before, &new, 2, false).unwrap();
        assert_eq!(lacks(&new), []);
    }
}

/// A transcript that is gone ended before the month, by its last line, and had a newer one above it.
#[test]
fn a_file_can_have_a_newer_line_above_its_last_one() {
    let h = Home::new("newer-above");
    november(&h);
    h.write(&format!("{P}/{}.jsonl", uuid(1)), &[line(1, 1, "stays")]);
    let f = format!("{P}/{}.jsonl", uuid(2));
    // December begins at 17:00 UTC of the day before in Bangkok
    let at = |min: u32, text: &str, time: &str| line(2, min, text).replace(&format!("2026-12-01T02:{min:02}:00.000Z"), time);
    h.write(&f, &[at(1, "in December", "2026-11-30T17:00:00.010Z"), at(2, "written after it", "2026-11-30T16:59:59.950Z")]);
    let old = h.index("old", "t@x", &[], &[]);
    fs::remove_file(month(&old)).unwrap();
    h.index("old", "t@x", &[], &[]);
    fs::remove_file(h.path(&f)).unwrap();
    let new = h.index("new", "t@x", &[], &[]);
    assert_eq!((carry(&old, &new, 2, false).unwrap().gone, lacks(&new)), (1, vec![(1, 1)]), "the row of November came over, and the other one is lost");
}

/// A transcript that is gone and ended in November had no row of December. One of which the ledger has no time can have had one.
#[test]
fn the_time_of_a_file_says_which_months_miss_it() {
    let h = Home::new("two-months");
    november(&h);
    h.write(&f(8), &[line(8, 1, "long before").replace("2026-12-", "2026-10-")]);
    h.write(&f(1), &[line(1, 1, "stays")]);
    let old = h.index("old", "t@x", &[], &[]);
    ["2026-11", MONTH].iter().for_each(|m| fs::remove_file(old.join(format!("{m}.parquet"))).unwrap());
    h.index("old", "t@x", &[], &[]);
    fs::remove_file(h.path(&f(9))).unwrap();
    let missed = |name: &str| {
        let new = h.index(name, "t@x", &[], &[]);
        carry(&old, &new, 2, false).unwrap();
        manifest::lost(&new).into_iter().map(|l| (l.month, l.rows)).collect::<Vec<_>>()
    };
    assert_eq!(missed("new"), [("2026-11".to_string(), 1)]);
    let ledger = old.join("_ledger.tsv");
    let without_time = |l: &str| {
        let mut c: Vec<&str> = l.split('\t').collect();
        if c[6].contains(&uuid(9)) {
            c[5] = "";
        }
        c.join("\t") + "\n"
    };
    let all: String = fs::read_to_string(&ledger).unwrap().lines().map(without_time).collect();
    fs::write(&ledger, all).unwrap();
    assert_eq!(missed("no-time"), [("2026-11".to_string(), 1), (MONTH.to_string(), 1)]);
}

/// What nobody misses any more stays so when the same index is given again; and a copy that came first has what it had lost.
#[test]
fn a_loss_that_is_settled_does_not_come_back() {
    let (h, old, _, whole) = lossy("settled");
    let new = h.index("accepted", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    assert_eq!((manifest::accept(&new, MONTH), lacks(&new)), (Ok(3), vec![]));
    assert_eq!((carry(&old, &new, 2, false).unwrap().lacks, lacks(&new)), (vec![], vec![]));
    let new = h.index("copy-first", "t@x", &[], &[]);
    assert_eq!(carry(&whole, &new, 2, false).unwrap().gone, 3);
    assert_eq!((carry(&old, &new, 2, false).unwrap().lacks, lacks(&new)), (vec![], vec![]));
}

/// Somebody deletes a month while a carry works on another one: what it says at its end has that too.
#[test]
fn what_went_away_during_a_carry_is_in_what_it_says() {
    use std::io::Write;
    let (h, old, ..) = lossy("during");
    november(&h);
    let new = h.index("new", "t@x", &[], &[]);
    // the older ledger is asked twice: can it be opened, and what does it say. The second answer waits until the month is gone
    let ledger = old.join("_ledger.tsv");
    let had = fs::read(&ledger).unwrap();
    fs::remove_file(&ledger).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(&ledger).status().unwrap().success());
    let gone = new.join("2026-11.parquet");
    let other = std::thread::spawn(move || {
        drop(fs::OpenOptions::new().write(true).open(&ledger).unwrap());
        let mut second = fs::OpenOptions::new().write(true).open(&ledger).unwrap();
        fs::remove_file(gone).unwrap();
        second.write_all(&had).unwrap();
    });
    let r = carry(&old, &new, 2, false).unwrap();
    other.join().unwrap();
    assert_eq!(r.lacks, manifest::lost(&new));
    assert_eq!(r.lacks.iter().map(|l| (l.month.as_str(), l.rows, l.older)).collect::<Vec<_>>(), [("2026-11", 1, 0), (MONTH, 3, 3)]);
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
    // one from before there was a ledger does not say which transcripts it had read
    fs::remove_file(old.join("_ledger.tsv")).unwrap();
    let new = h.index("no-ledger", "t@x", &[], &[]);
    carry(&old, &new, 2, false).unwrap();
    assert_eq!(lacks(&new), [(1, 1)]);
}
