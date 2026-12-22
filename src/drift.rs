//! Record types the parser does not know, counted per agent, so an agent's format change shows on the first run after its
//! update (#103). A type is known when we extract rows from it, or have looked at it in real files and decided that it
//! holds no conversation of its own. One that holds conversation we drop stays out of the lists on purpose, so it keeps
//! showing up: Codex response_item/agent_message (text between agents), Claude attachment/queued_command (what the user
//! types while the agent works) and declined-call. docs/CONTRACTS.md says what to do when a type shows up.
//!
//! The key is "<agent> <type>": Codex "type/payload.type" for response_item and event_msg; Claude and omp also
//! "type/block type" for a content block. Nothing finer is looked at: not the other kinds of Claude attachment or
//! system line, nor the items inside a Codex item_completed.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// api-request-blob gives rows (it has a `message`); the other api-*, *-latch and data-flow-* lines are bookkeeping.
/// call-started, last-prompt and (nearly always) queue-operation repeat what a tool_use, user or queued_command line says.
const CLAUDE: &[&str] = &["attachment", "assistant", "user", "api-request", "api-request-blob", "data-flow-records", "last-prompt",
    "atis-latch", "mode", "permission-mode", "api-request-shape", "ai-title", "api-request-route", "system", "call-started",
    "queue-operation", "pr-link", "file-history-snapshot", "file-history-delta", "tools-used", "cost-state", "isolation-latch",
    "data-flow-incomplete", "derived-from", "summary", "custom-title", "agent-setting", "progress", "fork-context-ref"];
const CODEX: &[&str] = &["token_usage_record", "inter_agent_communication_metadata", "world_state", "turn_context", "session_meta"];
const CODEX_ITEM: &[&str] = &["custom_tool_call", "custom_tool_call_output", "reasoning", "message", "function_call",
    "function_call_output", "additional_tools"];
/// item_completed and task_complete repeat the response_item lines.
const CODEX_EVENT: &[&str] = &["item_completed", "token_count", "task_started", "task_complete", "thread_settings_applied", "turn_aborted"];
const OMP: &[&str] = &["message", "title", "session", "model_change", "thinking_level_change", "custom", "title_change", "custom_message"];
const HEADER: &[&str] = &["user", "assistant", "header"];
const BLOCKS: &[&str] = &["tool_use", "tool_result", "toolCall", "thinking", "text", "input_text", "output_text", "image",
    "tool_addition", "tool_removal"];

/// Transcripts are untrusted input: how many distinct keys are held while reading, how many of them (the most counted)
/// are reported, and how long each part of a key may be. What does not fit is counted under MORE.
const HOLD: usize = 1000;
const SHOW: usize = 40;
const PART: usize = 48;
pub const MORE: &str = "(more types)";
const NO_TYPE: &str = "(no type)";

/// The agent whose format a file has: its innermost agent home. A copy in a folder whose name says nothing was found by
/// its file name (scan.rs shape_root): rollout-* is Codex, also in a claude-backup folder, the rest is Claude. Not
/// engine_of: it looks for a name anywhere in the path, so a Claude project about codex is "codex" to it, and every one
/// of its lines would be unknown here.
pub fn agent_of(path: &str) -> &'static str {
    let mut parts = path.rsplit('/');
    let rollout = parts.next().is_some_and(|name| name.starts_with("rollout-"));
    match parts.find_map(crate::scan::agent_kind) {
        None | Some("claude") => if rollout { "codex" } else { "claude" },
        Some(k) => k,
    }
}

fn typ(v: Option<&Value>) -> &str {
    v.and_then(|v| v.get("type")).and_then(Value::as_str).unwrap_or("")
}

/// A type as part of a key: short, and only characters that are harmless in a terminal, a log and a page.
fn part(t: &str) -> String {
    if t.is_empty() {
        return NO_TYPE.into();
    }
    t.chars().take(PART).map(|c| if c.is_ascii_alphanumeric() || "-_.:".contains(c) { c } else { '?' }).collect()
}

#[derive(Default)]
pub struct Drift(BTreeMap<String, u64>);

impl Drift {
    fn add(&mut self, key: String, n: u64) {
        let key = if self.0.len() < HOLD || self.0.contains_key(&key) { key } else { MORE.into() };
        *self.0.entry(key).or_default() += n;
    }

    /// Count a line if its type, or one of its content blocks, is unknown. A known line allocates nothing.
    pub fn line(&mut self, agent: &str, r: &Map<String, Value>) {
        let t = r.get("type").and_then(Value::as_str).unwrap_or("");
        // the type inside the type, where that one says what the line is
        let (known, inner) = match (agent, t) {
            ("codex" | "omx", "response_item" | "event_msg") => {
                let p = typ(r.get("payload"));
                (if t == "event_msg" { CODEX_EVENT } else { CODEX_ITEM }.contains(&p), Some(p))
            }
            ("codex" | "omx", _) => (CODEX.contains(&t), None),
            ("claude", "attachment") if typ(r.get("attachment")) == "queued_command" => (false, Some("queued_command")),
            ("claude", _) => (CLAUDE.contains(&t), None),
            ("omp" | "pi", _) => (OMP.contains(&t), None),
            _ => (HEADER.contains(&t), None), // thclaws, grokbot, gemini: only what extract() reads
        };
        if !known {
            let inner = inner.map(|p| format!("/{}", part(p))).unwrap_or_default();
            self.add(format!("{agent} {}{inner}", part(t)), 1);
        } else if matches!(agent, "claude" | "omp" | "pi")
            && let Some(Value::Array(blocks)) = r.get("message").and_then(|m| m.get("content")) {
                for b in blocks {
                    let b = typ(Some(b));
                    if !BLOCKS.contains(&b) {
                        self.add(format!("{agent} {}/{}", part(t), part(b)), 1);
                    }
                }
            }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn merge(&mut self, other: Drift) {
        for (k, n) in other.0 {
            self.add(k, n);
        }
    }

    /// The report: the SHOW most counted types, and the lines of all others together under MORE.
    pub fn report(mut self) -> BTreeMap<String, u64> {
        let mut more = self.0.remove(MORE).unwrap_or(0);
        let mut all: Vec<(String, u64)> = self.0.into_iter().collect();
        all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        more += all.drain(SHOW.min(all.len())..).map(|x| x.1).sum::<u64>();
        all.extend((more > 0).then(|| (MORE.into(), more)));
        all.into_iter().collect()
    }
}

/// The run's one line on stderr: the five most counted; the rest is in the run's line of _scans.jsonl.
pub fn say(m: &BTreeMap<String, u64>) -> String {
    let mut v: Vec<_> = m.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    let top = v.iter().take(5).map(|(k, n)| format!("{k} {}", crate::num(**n))).collect::<Vec<_>>().join(" · ");
    let rest = if v.len() > 5 { format!(" · {} more in _scans.jsonl", v.len() - 5) } else { String::new() };
    format!("record types this version does not know (docs/CONTRACTS.md): {top}{rest}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(agent: &str, lines: &[&str]) -> Vec<(String, u64)> {
        let mut d = Drift::default();
        for l in lines {
            d.line(agent, serde_json::from_str::<Value>(l).unwrap().as_object().unwrap());
        }
        d.report().into_iter().collect()
    }

    #[test]
    fn unknown_types_and_blocks_are_counted_and_known_ones_are_not() {
        assert_eq!(count("codex", &[
            r#"{"type":"response_item","payload":{"type":"message"}}"#, r#"{"type":"event_msg","payload":{"type":"token_count"}}"#,
            r#"{"type":"response_item","payload":{"type":"agent_message"}}"#, r#"{"type":"response_item","payload":{"type":"agent_message"}}"#,
            r#"{"type":"event_msg","payload":{"type":"message"}}"#, r#"{"type":"event_msg"}"#, r#"{"type":"user"}"#, r#"{"type":7}"#, "{}",
        ]), [("codex (no type)", 2), ("codex event_msg/(no type)", 1), ("codex event_msg/message", 1),
             ("codex response_item/agent_message", 2), ("codex user", 1)].map(|(k, n)| (k.to_string(), n)));
        assert_eq!(count("claude", &[
            r#"{"type":"user","message":{"content":"plain"}}"#, r#"{"type":"assistant","message":{"content":[{"type":"text"},{"type":"song"}]}}"#,
            r#"{"type":"attachment","attachment":{"type":"date"}}"#, r#"{"type":"attachment","attachment":{"type":"queued_command"}}"#,
        ]), [("claude assistant/song", 1), ("claude attachment/queued_command", 1)].map(|(k, n)| (k.to_string(), n)));
        assert_eq!(count("omp", &[r#"{"type":"message","message":{"content":[{"type":"toolCall"},{"type":"song"}]}}"#, r#"{"type":"title"}"#]),
                   [("omp message/song".to_string(), 1)]);
    }

    #[test]
    fn a_hostile_transcript_cannot_grow_the_report() {
        // characters that mean something to a terminal, a page or this key's own shape, and a very long name
        let long = format!("\u{1b}[2J<b>\n/(ไทย {}", "x".repeat(5000));
        let got = count("claude", &[&serde_json::json!({"type": long}).to_string()]);
        let key = &got[0].0["claude ".len()..];
        assert_eq!(key.len(), PART);
        assert!(key.starts_with("??2J?b?") && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '?'), "{key}");

        let (mut all, mut file) = (Drift::default(), Drift::default());
        for i in 0..HOLD + 500 {
            file.add(format!("claude t{i:05}"), if i == 700 { 9 } else { 1 });
        }
        assert_eq!(file.0.len(), HOLD + 1, "the types held are capped, MORE beside them");
        all.merge(file);
        assert!(all.0.len() <= HOLD + 1);
        let r = all.report();
        assert_eq!((r.len(), r["claude t00700"]), (SHOW + 1, 9), "the most counted types stay");
        assert_eq!(r.values().sum::<u64>(), HOLD as u64 + 500 + 8, "no line is lost, the dropped ones are under MORE");
        assert_eq!(r[MORE], HOLD as u64 + 500 - SHOW as u64);
        assert!(say(&r).ends_with("36 more in _scans.jsonl"), "{}", say(&r));
    }

    #[test]
    fn the_agent_is_the_innermost_home_or_the_file_name_not_a_name_in_the_project() {
        assert_eq!(agent_of("/u/x/.claude/projects/-u-x-codex-tools/s.jsonl"), "claude");
        assert_eq!(agent_of("/u/x/.claude/jobs/j/.codex/sessions/2026/rollout-1.jsonl"), "codex");
        assert_eq!(agent_of("/u/x/.omx/sessions/rollout-1.jsonl"), "omx");
        // copies in folders that are no agent's home by name, or by the name of another agent
        assert_eq!(agent_of("/data/kept/rollout-1.jsonl"), "codex");
        assert_eq!(agent_of("/data/claude-backup/codex/sessions/rollout-1.jsonl.zst"), "codex");
        assert_eq!(agent_of("/data/codex-box/projects/-u-x-codex-tools/s.jsonl"), "claude");
    }
}
