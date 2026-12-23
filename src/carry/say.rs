use super::Carried;
use crate::num;

/// What `carry` did, for people.
pub fn say(r: &Carried, old: &str, out: &str, dry_run: bool) -> Vec<String> {
    let rows = |n: u64| format!("{} row{}", num(n), if n == 1 { "" } else { "s" });
    let them = |n: u64| if n == 1 { "it" } else { "them" };
    let mut v = vec![match (r.gone, dry_run) {
        (0, _) if r.files + r.lent == 0 => format!("nothing to carry over from {old}"),
        (0, _) => format!("no row of {old} is missing here"),
        (n, true) => format!("{} would be carried over from {old}: nothing on disk gives {} any more", rows(n), them(n)),
        (n, false) => format!("{} carried over from {old}: nothing on disk gives {} any more", rows(n), them(n)),
    }];
    if let Some((was, now)) = &r.renamed {
        let keep = if let [one] = &was[..] { format!(": to keep the old name make it with `relic-scan run --agent {one}`") } else { String::new() };
        v.push(format!("the rows of {old} are of {}. Those that come over {} of {now}, as this index is{keep}", was.join(" and of "), if dry_run { "would be" } else { "are" }));
    }
    if r.sessions > 0 {
        v.push(format!("{} session{} had no row in this index", num(r.sessions), if r.sessions == 1 { "" } else { "s" }));
    }
    if r.files > 0 {
        v.push(format!("{} deleted or rewritten file{}: the folder, title and branch that only they gave their sessions {}", num(r.files),
                       if r.files == 1 { "" } else { "s" }, if dry_run { "would be taken over as well" } else { "are taken over as well" }));
    }
    if r.lent > 0 {
        v.push(format!("{} that this index has as well {} what only {old} knew: that a deleted file's session had them too, or the tokens of their \
                        response", rows(r.lent), if dry_run { "would get" } else { "got" }));
    }
    if r.read > 0 {
        v.push(format!("{} left out: today's rules give no such row, and the line is still in its file", rows(r.read)));
    }
    if r.unread > 0 {
        let most = r.unread_in.as_ref().map(|d| format!(", most of them in {}", crate::tilde(d))).unwrap_or_default();
        v.push(format!("{} left out: this index has not read {} (newer than its last run, or not of its --root, --exclude, --kind or range){most}", rows(r.unread), them(r.unread)));
    }
    for l in &r.lacks {
        let l = l.to_string();
        v.push(if dry_run { l.replacen(" lacks ", " would lack ", 1) } else { l });
    }
    v.extend(crate::manifest::advice(out, &r.lacks));
    v
}
