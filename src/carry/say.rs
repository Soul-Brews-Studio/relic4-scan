use super::Carried;
use crate::num;

/// What `carry` did, for people.
pub fn say(r: &Carried, old: &str, dry_run: bool) -> Vec<String> {
    let mut v = vec![match (r.gone, dry_run) {
        (0, _) => format!("nothing to carry over from {old}"),
        (n, true) => format!("{} rows would be carried over from {old}: nothing on disk gives them any more", num(n)),
        (n, false) => format!("{} rows carried over from {old}: nothing on disk gives them any more", num(n)),
    }];
    if let Some((was, now)) = &r.renamed {
        v.push(format!("the rows of {old} are of {was}. Those that come over {} of {now}, as this index is: to keep the old name make it with \
                        `relic-scan run --agent {was}`", if dry_run { "would be" } else { "are" }));
    }
    if r.sessions > 0 {
        v.push(format!("{} sessions had no row in this index", num(r.sessions)));
    }
    if r.files > 0 {
        v.push(format!("{} deleted or rewritten files: the folder, title and branch that only they gave their sessions {}", num(r.files),
                       if dry_run { "would be taken over as well" } else { "are taken over as well" }));
    }
    if r.lent > 0 {
        v.push(format!("{} rows that this index has as well {} of a deleted file's session again, or have the tokens that only it knew", num(r.lent),
                       if dry_run { "would be" } else { "are" }));
    }
    if r.read > 0 {
        v.push(format!("{} rows left out: their line is still in its file, and today's rules give no such row", num(r.read)));
    }
    if r.unread > 0 {
        v.push(format!("{} rows left out: this index has not read them (newer than its last run, or --kind, --exclude or a range)", num(r.unread)));
    }
    v
}
