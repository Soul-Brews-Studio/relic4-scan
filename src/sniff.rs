//! Content sniffing: is this .jsonl an agent transcript, and whose? Reads the first 64 KB only.
//!
//! Two independent tests, learned from ground truth (50,188 dev@mac files, 47,102 of which produced truth
//! rows; see docs/LEARNED.md "fingerprints"):
//!   1. SIGNATURE of the first JSON objects: which agent writes lines shaped like this
//!        claude   sessionId + uuid/parentUuid, or a claude metadata type (permission-mode, queue-operation,
//!                 file-history-snapshot, summary+leafUuid, ai-title, last-prompt, agent-setting …)
//!        codex    session_meta / response_item / event_msg / turn_context with a payload
//!        omp/pi   {"type":"title","v":…} then {"type":"session","version":…,"id":…}
//!        thclaws  {"type":"header","cwd":…,"id":…}
//!      and the look-alikes that are NOT transcripts:
//!        claude history.jsonl {"display","project",…}, workflow journal.jsonl {"type":"launched|started"},
//!        omx logs (watcher_start, agent-turn-complete, tmux_hook …), channel access logs {"op","ts"}
//!   2. PROOF: the real parser (engine.rs) run on those lines yields at least one text/thinking/tool row
//! verdict: transcript (proof) · transcript-empty (signature, no message yet) · not-transcript

use std::fs::File;
use std::io::Read;

use serde_json::{Map, Value};

use crate::engine;

pub struct Sniff {
    pub agent: &'static str,
    pub verdict: &'static str,
    #[allow(dead_code)]
    pub why: String,
}

const CLAUDE_META: &[&str] = &["user", "assistant", "system", "summary", "permission-mode", "queue-operation", "mode",
    "agent-setting", "last-prompt", "ai-title", "custom-title", "cost-state", "progress", "attachment",
    "file-history-snapshot", "fork-context-ref"];
const CODEX_TYPES: &[&str] = &["session_meta", "response_item", "event_msg", "turn_context", "compacted"];
const RUNNER_TYPES: &[&str] = &["launched", "started", "finished", "failed", "phase", "agent-turn-complete", "watcher_start",
    "leader_nudge_tick", "tmux_hook", "auto_nudge_skipped", "visual_verdict_parse_no_match", "visual_verdict_persisted"];

fn signature(o: &Map<String, Value>, path: &str) -> Option<(&'static str, bool)> {
    // (agent, is_transcript_shape)
    let t = o.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if o.contains_key("display") && o.contains_key("project") {
        return Some(("claude", false)); // ~/.claude/history.jsonl: the prompt log, not a conversation
    }
    if RUNNER_TYPES.contains(&t) {
        return Some((if path.contains(".omx") { "omx" } else { "runner" }, false));
    }
    if CODEX_TYPES.contains(&t) && o.contains_key("payload") {
        return Some(("codex", true));
    }
    if (t == "title" && o.contains_key("v")) || (t == "session" && o.contains_key("version") && o.contains_key("id")) {
        return Some((if path.contains("/.pi/") { "pi" } else { "omp" }, true));
    }
    if t == "header" && o.contains_key("cwd") && o.contains_key("id") {
        // Grok Bot chats exported by `maw grokbot export` reuse the thclaws header shape under ~/.grokbot
        return Some((if path.contains("/.grokbot") { "grokbot" } else { "thclaws" }, true));
    }
    // workflow agents' first lines carry parentUuid/agentId but no sessionId (relic v2.1 lesson: subagent shapes vary)
    let claude_id = o.contains_key("sessionId") || o.contains_key("parentUuid") || o.contains_key("agentId");
    if (claude_id && (o.contains_key("uuid") || o.contains_key("parentUuid") || o.contains_key("message") || CLAUDE_META.contains(&t)))
        || t == "file-history-snapshot" || (t == "summary" && o.contains_key("leafUuid")) || t == "fork-context-ref" {
        return Some(("claude", true));
    }
    None
}

/// Light verdict from the path alone (no read): transcript-shaped names, and known non-transcript names.
pub fn by_path(path: &str) -> Sniff {
    let name = path.rsplit('/').next().unwrap_or(path);
    let not = name == "journal.jsonl" || name == "history.jsonl" || name.ends_with("access.jsonl") || name == "session_index.jsonl"
        || path.contains("/logs/") || name.starts_with('.') || path.contains("/state/usage");
    if not {
        return Sniff { agent: "-", verdict: "not-transcript", why: "name".into() };
    }
    if crate::scan::tier(path) != "other" || path.contains("/.omp/") || path.contains("/.pi/") || path.contains("/sessions/") {
        return Sniff { agent: crate::engine::engine_of(path), verdict: "transcript-shaped", why: "path".into() };
    }
    Sniff { agent: "-", verdict: "unknown", why: "path".into() }
}

/// Read until `lines` complete lines (however long a line is) or `cap` bytes.
fn head_lines(path: &str, lines: usize, cap: usize) -> std::io::Result<Vec<u8>> {
    let mut f: Box<dyn Read> = if path.ends_with(".zst") {
        Box::new(zstd::stream::read::Decoder::new(File::open(path)?)?)
    } else {
        Box::new(File::open(path)?)
    };
    let mut buf = Vec::with_capacity(64 * 1024);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if memchr::memchr_iter(b'\n', &buf).count() >= lines || buf.len() >= cap {
            break;
        }
    }
    Ok(buf)
}

/// Full verdict: content signature + parser proof on the first complete lines.
pub fn sniff(path: &str) -> Sniff {
    let buf = match head_lines(path, 50, 8 << 20) {
        Ok(b) => b,
        Err(e) => return Sniff { agent: "-", verdict: "unreadable", why: e.to_string() },
    };
    let n = buf.len();
    if n == 0 {
        return Sniff { agent: "-", verdict: "empty", why: "0 bytes".into() };
    }
    let (mut agent, mut shape, mut why) = (None::<&'static str>, None::<bool>, String::new());
    let mut objects = 0;
    for line in buf.split_inclusive(|&b| b == b'\n').take(50) {
        let Some(Value::Object(o)) = engine::parse(line) else { continue };
        objects += 1;
        if agent.is_none()
            && let Some((a, t)) = signature(&o, path) {
                agent = Some(a);
                shape = Some(t);
                why = format!("type={}", o.get("type").and_then(|v| v.as_str()).unwrap_or("-"));
            }
        let x = engine::extract(&o);
        let rows = !x.text.is_empty() || engine::thinking_of(line, &o).is_some() || !engine::extract_tools(line, &o).is_empty();
        if rows && shape != Some(false) {
            let a = agent.unwrap_or_else(|| engine::engine_of(path));
            return Sniff { agent: a, verdict: "transcript", why: if why.is_empty() { "message rows".into() } else { why } };
        }
    }
    match (agent, shape) {
        (Some(a), Some(true)) => Sniff { agent: a, verdict: "transcript-empty", why },
        (Some(a), Some(false)) => Sniff { agent: a, verdict: "not-transcript", why },
        // a transcript-shaped path is never thrown away on a failed sniff: keep it, unverified
        _ if crate::scan::tier(path) != "other" => Sniff { agent: crate::engine::engine_of(path), verdict: "transcript-unverified",
                                                           why: "path shape, content unproven".into() },
        _ => Sniff { agent: "-", verdict: "not-transcript", why: if objects == 0 { "no JSON object".into() } else { "no agent signature".into() } },
    }
}

/// Raise it when `sniff` or `signature` can answer differently for the same bytes: every loose file is then read again.
const RULES: u32 = 2;

/// OUT/meta/sniff.tsv: the verdict of every loose file (a .jsonl outside the homes), kept while its path, inode, size and
/// mtime stay the same, so a run does not read thousands of unchanged files again (#98). st_dev is not compared: it
/// moves across macOS reboots (#93). The path is, because the verdict depends on it.
#[derive(Default)]
pub struct Known {
    text: String,
    by_path: std::collections::HashMap<String, (u64, u64, i64, String, String)>,
}

impl Known {
    fn head() -> String {
        format!("path\tino\tsize\tmtime_ms\tagent\tverdict\trelic-scan {} rules {RULES}\n", env!("CARGO_PKG_VERSION"))
    }

    /// The last run's verdicts; none when another version wrote them.
    pub fn load(out: &std::path::Path) -> Known {
        let text = std::fs::read_to_string(out.join("meta").join("sniff.tsv")).unwrap_or_default();
        let by_path = text.strip_prefix(Known::head().as_str()).unwrap_or_default().lines().filter_map(|l| {
            let [path, ino, size, mtime, agent, verdict] = l.split('\t').collect::<Vec<_>>().try_into().ok()?;
            if verdict.is_empty() {
                return None;
            }
            Some((path.to_string(), (ino.parse().ok()?, size.parse().ok()?, mtime.parse().ok()?, agent.to_string(), verdict.to_string())))
        }).collect();
        Known { text, by_path }
    }

    /// Give a file its verdict of the last run, if it is still the same file.
    pub fn apply(&self, f: &mut crate::scan::FileEntry) {
        if let Some((ino, size, mtime, agent, verdict)) = self.by_path.get(&f.path)
            && (*ino, *size, *mtime) == (f.ino, f.size, f.mtime) {
                f.agent = agent.clone();
                f.verdict = verdict.clone();
            }
    }

    /// Keep this run's verdicts for the next one; the file is written only when they differ from what it holds.
    pub fn save(&self, out: &std::path::Path, loose: &[crate::scan::FileEntry]) {
        let mut t = Known::head();
        for f in loose {
            // unreadable is about the moment, not the file; mtime 0 is one the system did not tell
            if f.verdict == "unreadable" || f.verdict.is_empty() || f.mtime == 0 || f.path.contains(['\t', '\n', '\r']) {
                continue;
            }
            t.push_str(&format!("{}\t{}\t{}\t{}\t{}\t{}\n", f.path, f.ino, f.size, f.mtime, f.agent, f.verdict));
        }
        if t != self.text {
            let _ = crate::make_dir(out, "meta");
            let _ = crate::vault::write_atomic(&out.join("meta").join("sniff.tsv"), t.as_bytes()); // without it the files are looked into again
        }
    }
}

#[cfg(test)]
mod grokbot_tests {
    use super::*;

    #[test]
    fn grokbot_header_under_dot_grokbot() {
        let o: Map<String, Value> = serde_json::from_str(r#"{"type":"header","cwd":"grokbot://Relic5 Oracle","id":"grokbot-x"}"#).unwrap();
        assert_eq!(signature(&o, "/Users/n/.grokbot/sessions/relic5/x.jsonl"), Some(("grokbot", true)));
        assert_eq!(signature(&o, "/Users/n/repo/.thclaws/sessions/x.jsonl"), Some(("thclaws", true)));
    }

    /// With the last run's verdicts a scan says what a scan without them says, and reads only what changed (#98).
    #[test]
    fn known_verdicts_are_used_only_for_the_same_file() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use std::time::{Duration, SystemTime};
        let d = std::env::temp_dir().join(format!("relic-scan-test-{}-known", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (root, out) = (d.join("root"), d.join("out"));
        std::fs::create_dir_all(root.join("repo/data")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let p = |n: &str| root.join("repo/data").join(n);
        let talk = r#"{"type":"user","sessionId":"s","uuid":"u","timestamp":"2026-12-01T00:00:00Z","message":{"role":"user","content":"hi"}}"#.to_string() + "\n";
        let data = "{\"a\":1}\n".to_string() + &" ".repeat(talk.len() - 9) + "\n"; // as many bytes, no transcript
        let data = data[..talk.len()].to_string();
        let write = |n: &str, s: &str, age: u64| {
            std::fs::write(p(n), s).unwrap();
            std::fs::File::options().write(true).open(p(n)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
        };
        for n in ["same", "touched", "grown", "replaced", "moved", "locked"] {
            write(&format!("{n}.jsonl"), &talk, 500);
        }
        write("empty.jsonl", "", 500);
        let lock = |mode| std::fs::set_permissions(p("locked.jsonl"), std::fs::Permissions::from_mode(mode)).unwrap();
        lock(0o000);
        let file = out.join("meta/sniff.tsv");
        let scan = |k: &Known| crate::scan::run(&[root.display().to_string()], 8, 2, &[], false, k).loose;
        let view = |v: &[crate::scan::FileEntry]| -> Vec<(String, String, String)> {
            v.iter().map(|f| (f.path.rsplit('/').next().unwrap().trim_end_matches(".jsonl").to_string(), f.agent.clone(), f.verdict.clone())).collect()
        };
        let first = scan(&Known::load(&out));
        Known::load(&out).save(&out, &first);
        assert_eq!(first.len(), 7);
        let root_user = first.iter().any(|f| f.path.ends_with("locked.jsonl") && f.verdict != "unreadable"); // root reads anything
        assert!(root_user || !std::fs::read_to_string(&file).unwrap().contains("locked.jsonl"));
        let ino = std::fs::metadata(&file).unwrap().ino();
        let k = Known::load(&out);
        assert_eq!(view(&scan(&k)), view(&first));
        k.save(&out, &scan(&k));
        assert_eq!(std::fs::metadata(&file).unwrap().ino(), ino, "nothing changed: not written");

        // the cache is what answers: a wrong verdict in it comes back, for the unchanged file only
        std::fs::write(&file, std::fs::read_to_string(&file).unwrap().replace("\ttranscript\n", "\tFROM-CACHE\n")).unwrap();
        lock(0o644);
        write("touched.jsonl", &data, 100); // as many bytes, another mtime
        write("grown.jsonl", &(talk.clone() + &talk), 500);
        let old = std::fs::metadata(p("replaced.jsonl")).unwrap().modified().unwrap();
        std::fs::write(p("new"), &data).unwrap(); // as many bytes and the same mtime, another inode
        std::fs::File::options().write(true).open(p("new")).unwrap().set_modified(old).unwrap();
        std::fs::rename(p("new"), p("replaced.jsonl")).unwrap();
        std::fs::rename(p("moved.jsonl"), p("moved2.jsonl")).unwrap();
        let k = Known::load(&out);
        let got: std::collections::BTreeMap<String, String> = view(&scan(&k)).into_iter().map(|(n, _, v)| (n, v)).collect();
        let want = [("empty", "empty"), ("grown", "transcript"), ("locked", "transcript"), ("moved2", "transcript"), ("replaced", "not-transcript"),
                    ("same", "FROM-CACHE"), ("touched", "not-transcript")];
        assert_eq!(got, want.map(|(a, b)| (a.to_string(), b.to_string())).into());

        // another version's file, a broken one, and one with torn lines: read as nothing, or as the lines that hold
        let good = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, good.replacen(&format!("rules {RULES}"), "rules 0", 1)).unwrap();
        assert!(Known::load(&out).by_path.is_empty());
        std::fs::write(&file, b"\xff\xfe not a table").unwrap();
        assert!(Known::load(&out).by_path.is_empty());
        std::fs::write(&file, good.clone() + "/x/torn.jsonl\t12\t3").unwrap();
        assert_eq!(Known::load(&out).by_path.len(), k.by_path.len());
        let _ = std::fs::remove_dir_all(&d);
    }
}
