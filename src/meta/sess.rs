//! A row of meta/files.parquet, and one of meta/sessions.parquet: how the copies of a session become one.

use std::collections::BTreeSet;

use super::{Agg, Key, Usage};

/// The newest line of a file, and how many it has (FileState::age).
pub(super) type Age = (Option<i64>, i64);

/// A file on disk, or one that is gone, in a state it was left in.
pub(super) struct FileRow {
    pub(super) path: String,
    pub(super) home: String,
    pub(super) on_disk: bool,
    /// the session it is of
    pub(super) key: Option<Key>,
    /// how new its title is, its branch and its version, compared with those of its copies: as new as the state that says it
    pub(super) ages: [Age; 3],
    /// its first time
    pub(super) began: Option<i64>,
    pub(super) size: i64,
    pub(super) lines: i64,
    pub(super) last_ms: Option<i64>,
    /// the first id its lines name; of a Claude file whose name says no session, that of its own, which is the last one
    pub(super) file_sid: Option<String>,
    /// the first id its lines name: another session's when it was resumed from that
    pub(super) begins: String,
    pub(super) base: String,
    pub(super) tier: &'static str,
    pub(super) engine: &'static str,
    pub(super) proj: Option<String>,
    pub(super) parent_sid: Option<String>,
    pub(super) cat: String,
    pub(super) agg: Agg,
    pub(super) meta: crate::engine::SessMeta,
}

/// A session: every copy folded, and the counts of the months.
pub(super) struct Sess<'a> {
    pub(super) base: String,
    pub(super) tier: &'static str,
    pub(super) engine: &'static str,
    pub(super) last_ms: Option<i64>,
    pub(super) copies: i64,
    pub(super) size: i64,
    pub(super) proj: Option<&'a str>,
    pub(super) file_sid: Option<&'a str>,
    pub(super) parent_sid: Option<&'a str>,
    pub(super) agg: Agg,
    pub(super) months: BTreeSet<&'a str>,
    pub(super) meta: crate::engine::SessMeta,
    /// the first time of the copy that says where it began
    pub(super) began: Option<i64>,
    pub(super) ages: [Age; 3],
    pub(super) usage: Usage,
}
impl<'a> Sess<'a> {
    pub(super) fn of(base: &str, tier: &'static str, engine: &'static str) -> Sess<'a> {
        Sess {
            base: base.into(), tier: if tier == "other" { "main" } else { tier }, engine, last_ms: None, copies: 0, size: 0, proj: None,
            file_sid: None, parent_sid: None, agg: Agg::default(), months: BTreeSet::new(), meta: Default::default(), began: None,
            ages: Default::default(), usage: Usage::default(),
        }
    }
    /// One more file of it. The copy that was written to last, of those that say it, says what the session is called now, and the
    /// one that began first where that was.
    pub(super) fn add(&mut self, f: &'a FileRow) {
        self.last_ms = self.last_ms.max(f.last_ms);
        if f.on_disk {
            self.copies += 1;
            self.size = self.size.max(f.size);
        }
        self.proj = self.proj.or(f.proj.as_deref());
        self.file_sid = self.file_sid.or(f.file_sid.as_deref());
        self.parent_sid = self.parent_sid.or(f.parent_sid.as_deref());
        let mine = std::mem::take(&mut self.meta);
        // one without a time, or that does not say where, is behind the others
        let at = f.began.filter(|_| !f.meta.cwd.is_empty());
        let earlier = at.is_some_and(|at| self.began.is_none_or(|b| at < b));
        let first = if earlier { &f.meta } else { &mine };
        self.meta = first.clone();
        self.began = if earlier { at } else { self.began };
        let (mut mine, mut its) = (mine, f.meta.clone());
        for (i, (a, b)) in mine.newest().into_iter().zip(its.newest()).enumerate() {
            if !b.is_empty() && (a.is_empty() || f.ages[i] > self.ages[i]) {
                (*a, self.ages[i]) = (std::mem::take(b), f.ages[i]);
            }
        }
        self.meta.take(its);
        self.meta.take(mine);
    }
}
