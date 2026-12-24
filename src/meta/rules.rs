//! The path rules (sql.py MACROS, one for one): tier, engine, repo (cat), project, parent and home of a file.

use super::*;


pub(super) const UUID: &str = "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}";

pub(super) struct Rx {
    pub(super) wf: Regex,
    pub(super) sub: Regex,
    pub(super) main_uuid: Regex,
    pub(super) main_rollout: Regex,
    pub(super) main_omp: Regex,
    pub(super) sub_omp: Regex,
    pub(super) parent_omp: Regex,
    pub(super) main_other: Regex,
    pub(super) history: Regex,
    pub(super) proj: Regex,
    pub(super) parent: Regex,
    pub(super) home: Regex,
    pub(super) gh: Regex,
    pub(super) gh_org: Regex,
    pub(super) gh_wt: Regex,
    pub(super) dashes: Regex,
    pub(super) wts: Regex,
    pub(super) wts_wt: Regex,
}

pub(super) fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| {
        let r = |p: &str| Regex::new(p).expect("meta rule");
        Rx {
            wf: r(r"/subagents/workflows/.*agent-[^/]+\.jsonl$"),
            sub: r(r"/subagents/agent-[^/]+\.jsonl$"),
            main_uuid: r(&format!(r"/{UUID}\.jsonl$")),
            main_rollout: r(&format!(r"rollout-.*{UUID}\.jsonl(\.zst)?$")),
            main_omp: r(r"/\.(omp|pi)/.*_[0-9a-fA-F-]+\.jsonl$"),
            // omp keeps a subagent's transcript inside its parent session's folder, named for its task:
            //   sessions/<project>/<time>_<uuid>/<Task>.jsonl  (the parent is sessions/<project>/<time>_<uuid>.jsonl)
            // and that of a task's own task one folder further down: <time>_<uuid>/<Task>/<Task of it>.jsonl
            sub_omp: r(&format!(r"/\.(?:omp|pi)/(?:.*/)?([^/]*_{UUID}/.+\.jsonl)$")),
            parent_omp: r(&format!(r"/\.(?:omp|pi)/.*_({UUID})/.+\.jsonl$")),
            main_other: r(r"/\.(omx|thclaws|gemini)/"),
            history: r(r"history\.jsonl$"),
            proj: r(&format!(r"/([^/]+)/(?:{UUID}\.jsonl|{UUID}/subagents/)")),
            parent: r(&format!(r"/({UUID})/subagents/")),
            home: r(r"^(.*?/\.?(?:claude|codex|omp|omx|pi|thclaws|gemini)[^/]*)/"),
            gh: r(r".*github-com-(.*)$"),
            gh_org: r(r"^(soul-brews-studio|laris-co|dustboy-pm25|floodboy-cm|nazt|nat-weerawan)-"),
            gh_wt: r(r"(-worktree-|-wt-|--claude-worktrees-).*$"),
            dashes: r(r"^-+|-+$"),
            wts: r(r".*-worktrees-(.*)$"),
            wts_wt: r(r"(-worktree-|-wt-).*$"),
        }
    })
}

/// DuckDB regexp_extract: group `g` of the first match, "" when there is none.
pub(super) fn extract(re: &Regex, s: &str, g: usize) -> String {
    re.captures(s).and_then(|c| c.get(g)).map(|m| m.as_str().to_string()).unwrap_or_default()
}

pub fn tier_of(path: &str) -> &'static str {
    let r = rx();
    if r.wf.is_match(path) {
        "workflow-agent"
    } else if r.sub.is_match(path) || r.sub_omp.is_match(path) {
        "subagent"
    } else if r.main_uuid.is_match(path) || r.main_rollout.is_match(path) || r.main_omp.is_match(path)
        || (r.main_other.is_match(path) && !r.history.is_match(path)) {
        "main"
    } else {
        "other"
    }
}

pub use crate::engine::engine_of;

pub(super) fn base_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Which session a file is of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Of<'a> {
    /// The one whose id its name has. A resumed or forked session's file starts with lines of the one it came from, so the first
    /// id inside it is not its own. A Claude subagent is named agent-<id>.jsonl, and its rows carry the id it works for.
    Name(&'a str),
    /// That of each of its rows: a name with no id in it (an omp subagent's, which is its task; a chat's) can come to hold another
    /// session. With it, what stands for the file when they carry no id.
    Rows(&'a str),
    /// None: an agent's file of an older Claude Code, beside those of the sessions. Its rows carry the id it works for.
    Nobody,
}

/// Codex makes x.jsonl.zst of x.jsonl when it is done with it: one session. Two sessions of omp can have a task of one name, so
/// its session's folder counts too; and a path that no agent gives (tier other) stands for itself.
pub(super) fn whose<'a>(path: &'a str, tier: &str) -> Of<'a> {
    let p = path.strip_suffix(".zst").unwrap_or(path);
    let (base, id) = (base_of(p), crate::engine::session_named(p));
    let agent = base.strip_prefix("agent-").and_then(|b| b.strip_suffix(".jsonl"));
    match tier {
        "other" if agent.is_some() => Of::Nobody,
        "main" | "other" if !id.is_empty() => Of::Name(id),
        "main" => Of::Rows(base),
        "other" => Of::Rows(p),
        _ => match rx().sub_omp.captures(p).and_then(|c| c.get(1)) {
            Some(task) => Of::Rows(task.as_str()),
            None => Of::Name(agent.unwrap_or(base)),
        },
    }
}

/// What a session is known by: its id, or the name of its file when nothing says one.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Key {
    Id(String),
    File(String),
}

/// The session of a file, or of a row in it; `sid`: the id that it says.
pub(super) fn key_of(whose: Of, sid: &str) -> Option<Key> {
    match whose {
        Of::Name(id) => Some(Key::Id(id.into())),
        Of::Rows(_) if !sid.is_empty() => Some(Key::Id(sid.into())),
        Of::Rows(name) => Some(Key::File(name.into())),
        Of::Nobody => None,
    }
}

/// The session of each row of many, as a number: that of the file it stands in, asked once for each file.
#[derive(Default)]
pub(crate) struct Sessions(HashMap<String, Option<(u64, bool)>>);

impl Sessions {
    /// `sid`: the id the row carries. None: the file is of no session.
    pub(crate) fn of(&mut self, path: &str, sid: &str) -> Option<u64> {
        let hash = |k: &Key| std::hash::BuildHasher::hash_one(&std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default(), k);
        if !self.0.contains_key(path) {
            let whose = whose(path, tier_of(path));
            self.0.insert(path.into(), key_of(whose, "").map(|k| (hash(&k), matches!(whose, Of::Rows(_)))));
        }
        self.0[path].map(|(own, by_row)| if by_row && !sid.is_empty() { hash(&Key::Id(sid.into())) } else { own })
    }
}

/// The id of a file's session, as meta/sessions.parquet has it; `file_sid`: the one that meta/files.parquet has for the file.
pub(crate) fn sid_of(path: &str, tier: &str, file_sid: Option<&str>) -> Option<String> {
    match key_of(whose(path, tier), file_sid.unwrap_or("")) {
        Some(Key::Id(id)) => Some(id),
        _ => None,
    }
}

pub(super) fn proj_of(path: &str) -> Option<String> {
    Some(extract(&rx().proj, path, 1)).filter(|s| !s.is_empty())
}

pub(super) fn parent_of(path: &str) -> Option<String> {
    Some(extract(&rx().parent, path, 1)).filter(|s| !s.is_empty())
        .or_else(|| Some(extract(&rx().parent_omp, path, 1)).filter(|s| !s.is_empty()))
}

pub(super) fn home_of(path: &str) -> String {
    extract(&rx().home, path, 1)
}

pub fn cat_of(engine: &str, proj: Option<&str>) -> String {
    let r = rx();
    if engine != "claude" {
        return format!("{engine} (no cwd in path)");
    }
    let Some(p) = proj.filter(|p| !p.is_empty()) else { return "(no project dir)".into() };
    let lp = p.to_lowercase();
    if lp.contains("oracle-probe-cwd") {
        "probe (automated)".into()
    } else if lp.contains("github-com-") {
        let x = extract(&r.gh, &lp, 1);
        let x = r.gh_org.replace(&x, "");
        let x = r.gh_wt.replace(&x, "");
        r.dashes.replace_all(&x, "").into_owned()
    } else if lp.contains("-worktrees-") {
        let x = extract(&r.wts, &lp, 1);
        r.wts_wt.replace(&x, "").into_owned()
    } else {
        "home / other".into()
    }
}
