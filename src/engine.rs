//! Port of jsonl-truth's line parser: src/relic4/engine.py (extract, extract_tools, thinking_of, redact,
//! ts_of, stamp, key) as driven by src/relic4/store.py parse_chunk. Every function mirrors its Python twin;
//! docs/OUTPUT-CHAIN.md lists the rules and verify/understand.py checks them on real files.


use chrono::{DateTime, Datelike, Timelike};
use serde_json::{Map, Value};

/// The command with which an agent goes on with one of its sessions: before the session's id.
pub const RESUME: [(&str, &str); 2] = [("claude", "claude --resume"), ("codex", "codex resume")];

/// The whole command for this session; None for an agent that has none. The command is pasted into a shell, and a transcript can name
/// itself anything: only a plain id is offered, and none that reads as an option (the page does the same: resumeOf in core.js).
pub fn resume(engine: &str, sid: &str) -> Option<String> {
    let plain = !sid.is_empty() && !sid.starts_with('-') && sid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    RESUME.iter().find(|r| r.0 == engine && plain).map(|r| format!("{} {sid}", r.1))
}

// ---------- gjson-like accessors (engine.py gstr / graw / gbool / get) ----------

fn dumps(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default() // compact, key order kept: orjson.dumps(...).decode()
}

/// gjson .String(): strings as is, missing/null as "", anything else as its JSON.
pub fn gstr(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "true".into() } else { "false".into() },
        Some(x) => dumps(x),
    }
}

fn graw(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(x) => dumps(x),
    }
}

fn gbool(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        _ => false,
    }
}

fn get<'a>(o: Option<&'a Value>, k: &str) -> Option<&'a Value> {
    o.and_then(|x| x.as_object()).and_then(|m| m.get(k))
}

/// Go strings.TrimSpace = Unicode White_Space, the same set as Rust's char::is_whitespace (not 0x1C-0x1F).
fn trim_go(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// Go's builder: a separator only once something non-empty was written.
fn join_nl<I: IntoIterator<Item = String>>(parts: I, sep: &str) -> String {
    let mut out = String::new();
    for p in parts {
        if !out.is_empty() {
            out.push_str(sep);
        }
        out.push_str(&p);
    }
    out
}

// ---------- time ----------

const MONTHS: [&str; 13] = ["", "January", "February", "March", "April", "May", "June", "July", "August", "September",
                            "October", "November", "December"];

pub fn parse_iso(t: &str) -> Option<i64> {
    // Python datetime.fromisoformat, tz-aware only (Go RFC3339 needs a zone)
    let d = DateTime::parse_from_rfc3339(t)
        .or_else(|_| DateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .or_else(|_| DateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S%z"))
        .or_else(|_| DateTime::parse_from_str(t, "%Y-%m-%dT%H:%M%z"))
        .ok()?;
    Some(d.timestamp_micros().div_euclid(1000)) // (d - EPOCH) // MS: floor to the millisecond
}

/// Epoch milliseconds, or None. Numbers: seconds (thclaws) or milliseconds.
pub fn ts_of(r: &Map<String, Value>) -> Option<i64> {
    match r.get("timestamp") {
        Some(Value::Number(n)) => {
            let f = n.as_f64()?;
            Some(if f > 1e12 { n.as_i64().unwrap_or(f as i64) } else { (f * 1000.0) as i64 })
        }
        Some(Value::String(t)) if t.chars().count() > 10 && t.chars().nth(10) == Some('T') => parse_iso(t),
        _ => None,
    }
}

pub struct Stamp {
    pub month: String, // "2026-10" or "undated"
    pub ts: String,    // UTC, 24 chars, Z
    pub ts_th: String, // +07:00
}

pub fn stamp(ms: Option<i64>) -> Stamp {
    let Some(ms) = ms else { return Stamp { month: "undated".into(), ts: String::new(), ts_th: String::new() } };
    let u = DateTime::from_timestamp_millis(ms).unwrap_or_default();
    let b = DateTime::from_timestamp_millis(ms + 7 * 3600 * 1000).unwrap_or_default();
    let f = format!(".{:03}", ms.rem_euclid(1000));
    let _ = MONTHS;
    Stamp {
        month: format!("{:04}-{:02}", b.year(), b.month()),
        ts: format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{f}Z", u.year(), u.month(), u.day(), u.hour(), u.minute(), u.second()),
        ts_th: format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{f}+07:00", b.year(), b.month(), b.day(), b.hour(), b.minute(), b.second()),
    }
}

// ---------- extract ----------

fn content_text(c: Option<&Value>) -> String {
    match c {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => join_nl(
            a.iter().filter(|it| it.is_object() && matches!(gstr(it.get("type")).as_str(), "text" | "input_text" | "output_text"))
                .map(|it| gstr(it.get("text"))),
            "\n",
        ),
        _ => String::new(),
    }
}

/// The session id that ends the name of a transcript: rollout-<time>-<id>.jsonl (.zst), <id>.jsonl, <time>_<id>.jsonl. "" when
/// the name ends in no UUID.
pub fn session_in_name(path: &str) -> &str {
    let b = path.rsplit('/').next().unwrap_or(path);
    let b = b.strip_suffix(".zst").unwrap_or(b).strip_suffix(".jsonl").unwrap_or("");
    let id = b.len().checked_sub(36).and_then(|i| b.get(i..)).unwrap_or("");
    let uuid = id.bytes().enumerate().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == b'-' } else { c.is_ascii_hexdigit() });
    if uuid { id } else { "" }
}

/// The same, for the agents that name a file for its session: there the name says whose it is, whatever id its lines name. The
/// name of any other chat is what someone called it.
pub fn session_named(path: &str) -> &str {
    if matches!(engine_of(path), "claude" | "codex" | "omp" | "pi") { session_in_name(path) } else { "" }
}

/// The session of a stored row. A release before v26.12.23 left it empty for a line that names none and stands before the one
/// that does, or in a file that has lost it: the name of its file has the id, as for a line read today (#147).
pub fn session_or_named<'a>(sid: &'a str, file: &'a str) -> &'a str {
    if sid.is_empty() { session_in_name(file) } else { sid }
}

pub struct Extract {
    pub typ: String,
    pub role: String,
    pub sess: String,
    pub ts: Option<i64>,
    pub text: String,
}

/// Claude Code, Codex, omp/pi and thclaws shapes -> (type, role, session, ts_ms, text).
pub fn extract(r: &Map<String, Value>) -> Extract {
    let typ = gstr(r.get("type"));
    let ts = ts_of(r);
    let mut sess = gstr(r.get("sessionId"));
    let payload = r.get("payload");
    if typ == "session_meta" {
        sess = gstr(get(payload, "id"));
    } else if typ == "session" || typ == "header" {
        sess = gstr(r.get("id"));
    }
    if sess.contains(['\t', '\n', '\r']) {
        sess = sess.replace(['\t', '\n', '\r'], " "); // the state is tab- and line-separated, and says the id of the next rows
    }
    if typ == "summary" {
        let text = gstr(r.get("summary"));
        return Extract { typ, role: String::new(), sess, ts, text };
    }
    // Claude Code: a message that came while the agent worked. The same message is a `user` line when the agent is idle, so
    // it is user text here too, whoever sent it: the type says who ("queued_command/human", /peer, /channel,
    // /coordinator; /prompt from versions that did not say). parse/queued.rs leaves out what another row says already.
    // A task's notification is no message: no text (#117)
    let q = r.get("attachment").filter(|a| typ == "attachment" && gstr(a.get("type")) == "queued_command");
    if let Some(q) = q {
        let text = trim_go(&content_text(q.get("prompt"))).to_string();
        let from = match gstr(get(q.get("origin"), "kind")) {
            k if !k.is_empty() => k,
            _ => gstr(q.get("commandMode")), // no origin: "prompt" or "task-notification"
        };
        let text = if from == "task-notification" { String::new() } else { text };
        let typ = if from.is_empty() { "queued_command".into() } else { format!("queued_command/{from}") };
        return Extract { typ, role: "user".into(), sess, ts, text };
    }
    let (mut role, mut c) = (String::new(), None);
    if let Some(Value::Object(m)) = r.get("message") {
        role = gstr(m.get("role"));
        c = m.get("content");
    } else if typ == "response_item" && gstr(get(payload, "type")) == "message" {
        role = gstr(get(payload, "role"));
        c = get(payload, "content");
    } else if typ == "user" || typ == "assistant" {
        role = typ.clone();
        c = r.get("content");
    }
    // developer/system text is not conversation; an omp tool result (role "toolResult") is already a tool row
    // (extract_tools), so it is not a text row as well
    if role == "developer" || role == "system" || role == "toolResult" {
        return Extract { typ, role, sess, ts, text: String::new() };
    }
    let text = trim_go(&content_text(c)).to_string();
    Extract { typ, role, sess, ts, text }
}

/// Which model answered, and the API response a line belongs to. Claude Code and omp/pi write them on the assistant
/// message: Claude `model`, `id`, `usage.output_tokens` (repeated on every content-block line of one response); omp
/// `model`, `responseId`, `usage.output`. Codex writes neither on its messages: see turn_model and parse/codex.rs.
#[derive(Default, Debug, PartialEq)]
pub struct Usage {
    pub model: String,
    pub msg_id: String,
    pub out_tokens: Option<i64>,
    /// input tokens and the prompt cache (Claude `input_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`;
    /// omp `input`, `cacheRead`, `cacheWrite`)
    pub in_tokens: Option<i64>,
    pub cache_read: Option<i64>,
    pub cache_write: Option<i64>,
}

pub fn usage_of(r: &Map<String, Value>) -> Usage {
    let Some(Value::Object(m)) = r.get("message") else { return Usage::default() };
    if gstr(m.get("role")) != "assistant" {
        return Usage::default();
    }
    let id = gstr(m.get("id"));
    let u = m.get("usage");
    Usage {
        model: gstr(m.get("model")),
        msg_id: if id.is_empty() { gstr(m.get("responseId")) } else { id },
        out_tokens: get(u, "output_tokens").or_else(|| get(u, "output")).and_then(Value::as_i64),
        in_tokens: get(u, "input_tokens").or_else(|| get(u, "input")).and_then(Value::as_i64),
        cache_read: get(u, "cache_read_input_tokens").or_else(|| get(u, "cacheRead")).and_then(Value::as_i64),
        cache_write: get(u, "cache_creation_input_tokens").or_else(|| get(u, "cacheWrite")).and_then(Value::as_i64),
    }
}

/// What a line says about its session as a whole: where it ran, what it is called, the branch, the agent's version.
/// Claude writes `cwd`, `gitBranch` and `version` on its lines and the name as a `custom-title` (or `ai-title`) line;
/// Codex writes `cwd` in the payload of its session_meta and turn_context lines; omp writes its version as
/// `runtime.version` on the lines after its `session` line.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct SessMeta {
    pub cwd: String,
    pub title: String,
    pub branch: String,
    pub version: String,
    /// a message that came in through a channel plugin (Discord, Telegram, a fleet bridge): the plugin, the room and
    /// the sender of the first such message of the session
    pub via: String,
    pub chat: String,
    pub from_user: String,
}

pub fn sess_meta_of(r: &Map<String, Value>) -> SessMeta {
    let typ = gstr(r.get("type"));
    let mut cwd = gstr(r.get("cwd"));
    if cwd.is_empty() && matches!(typ.as_str(), "session_meta" | "turn_context") {
        cwd = gstr(get(r.get("payload"), "cwd"));
    }
    let title = match typ.as_str() {
        "custom-title" => gstr(r.get("customTitle")),
        "ai-title" => gstr(r.get("aiTitle")),
        _ => String::new(),
    };
    SessMeta { cwd, title, branch: gstr(r.get("gitBranch")), version: version_of(r, &typ), ..Default::default() }
}

/// The version of the agent that wrote the line. The `version` of the line that opens an omp/pi (`session`) or thclaws
/// (`header`) file is the number of the file format, and so is any `version` that is not a string.
fn version_of(r: &Map<String, Value>, typ: &str) -> String {
    let own = r.get("version").filter(|_| !matches!(typ, "session" | "header"));
    get(r.get("runtime"), "version").or(own).and_then(Value::as_str).unwrap_or_default().to_string()
}

/// The channel a user message came in by: `<channel source="plugin:discord:discord" chat_id="…" user="…" …>`.
pub fn channel_of(text: &str) -> SessMeta {
    let Some(i) = text.find("<channel source=\"") else { return SessMeta::default() };
    let tag = &text[i..text[i..].find('>').map(|e| i + e).unwrap_or(text.len())];
    let attr = |k: &str| -> String {
        let pat = format!(" {k}=\"");
        tag.find(&pat).map(|p| &tag[p + pat.len()..]).and_then(|s| s.split('"').next()).unwrap_or("").to_string()
    };
    let via = tag["<channel source=\"".len()..].split('"').next().unwrap_or("").to_string();
    SessMeta { via, chat: attr("chat_id"), from_user: attr("user"), ..Default::default() }
}

impl SessMeta {
    /// The number of omp's file format, taken for a version before #106: a file that is gone cannot be asked again (run.rs).
    pub fn drop_format_number(&mut self) {
        if self.version.parse::<u64>().is_ok() {
            self.version.clear();
        }
    }
    /// Only what `known` says nothing about; and when this began `earlier`, its folder and channel: those are the session's first.
    pub fn beyond(mut self, known: &SessMeta, earlier: bool) -> SessMeta {
        for (a, b, first) in [(&mut self.cwd, &known.cwd, true), (&mut self.title, &known.title, false), (&mut self.branch, &known.branch, false),
                              (&mut self.version, &known.version, false)] {
            if !b.is_empty() && !(first && earlier && a != b) {
                a.clear();
            }
        }
        let same = (&self.via, &self.chat, &self.from_user) == (&known.via, &known.chat, &known.from_user);
        if !known.via.is_empty() && (same || !earlier) {
            (self.via, self.chat, self.from_user) = Default::default();
        }
        self
    }
    /// The title, the branch and the version: what the newest line says of them holds.
    pub fn newest(&mut self) -> [&mut String; 3] {
        [&mut self.title, &mut self.branch, &mut self.version]
    }
    /// Fold a later line in: the first cwd stays (where the session began); the others follow the newest line.
    pub fn take(&mut self, mut x: SessMeta) {
        for (a, b) in self.newest().into_iter().zip(x.newest()).filter(|(_, b)| !b.is_empty()) {
            *a = std::mem::take(b);
        }
        if self.cwd.is_empty() {
            self.cwd = x.cwd;
        }
        // the first channel message names the session's channel
        if self.via.is_empty() {
            (self.via, self.chat, self.from_user) = (x.via, x.chat, x.from_user);
        }
    }
}

/// Codex names the model once per turn, in a `turn_context` line; it holds for the turn's rows after it.
pub fn turn_model(r: &Map<String, Value>) -> Option<String> {
    (gstr(r.get("type")) == "turn_context").then(|| gstr(get(r.get("payload"), "model"))).filter(|m| !m.is_empty())
}

const TOOL_HINTS: [&[u8]; 5] = [b"tool_use", b"tool_result", b"_call", b"toolCall", b"toolResult"];

fn block_text(c: Option<&Value>) -> String {
    match c {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => join_nl(
            a.iter().filter_map(|it| it.as_object()).filter(|o| o.contains_key("text")).map(|o| gstr(o.get("text"))),
            "\n",
        ),
        other => graw(other),
    }
}

/// A list of content blocks ({"type":"input_text","text":…}, {"type":"input_image",…}), not any other JSON list. The types are
/// those of Codex's FunctionCallOutputContentItem.
fn is_blocks(a: &[Value]) -> bool {
    let known = |t: &str| matches!(t, "input_text" | "output_text" | "text" | "input_image" | "input_audio" | "encrypted_content");
    !a.is_empty() && a.iter().all(|b| b.get("type").and_then(Value::as_str).is_some_and(known))
}

/// The text of a Codex tool result that an index from before #105 stored as the JSON of its blocks. None: it is no such list.
/// One of "text" blocks alone is an MCP server's answer, which Codex writes as a string: a string is kept as it is.
pub fn text_of_blocks(body: &str) -> Option<String> {
    let list: Value = body.starts_with("[{").then(|| serde_json::from_str(body).ok())??;
    let a = list.as_array()?;
    (is_blocks(a) && a.iter().any(|b| b["type"] != "text")).then(|| block_text(Some(&list)))
}

pub struct Tool {
    pub kind: &'static str,
    pub call_id: String,
    pub name: String,
    pub body: String,
    pub err: bool,
}

/// Calls and results, joinable by call_id.
pub fn extract_tools(line: &[u8], r: &Map<String, Value>) -> Vec<Tool> {
    if !TOOL_HINTS.iter().any(|h| memchr::memmem::find(line, h).is_some()) {
        return vec![];
    }
    let mut out = vec![];
    if gstr(r.get("type")) == "response_item" {
        let p = r.get("payload");
        match gstr(get(p, "type")).as_str() {
            "function_call" => out.push(Tool { kind: "call", call_id: gstr(get(p, "call_id")), name: gstr(get(p, "name")),
                                               body: gstr(get(p, "arguments")), err: false }),
            "custom_tool_call" => out.push(Tool { kind: "call", call_id: gstr(get(p, "call_id")), name: gstr(get(p, "name")),
                                                  body: gstr(get(p, "input")), err: false }),
            "function_call_output" | "custom_tool_call_output" => {
                let o = get(p, "output");
                let body = match o {
                    Some(Value::Object(m)) => gstr(m.get("content")),
                    // Codex 0.166 writes a custom tool's output as a list of blocks: its text, as for a Claude result
                    Some(Value::Array(a)) if is_blocks(a) => block_text(o),
                    other => gstr(other),
                };
                out.push(Tool { kind: "result", call_id: gstr(get(p, "call_id")), name: String::new(), body, err: false });
            }
            _ => {}
        }
        return out;
    }
    let m = r.get("message");
    if let Some(Value::Object(mm)) = m
        && gstr(mm.get("role")) == "toolResult" {
            return vec![Tool { kind: "result", call_id: gstr(mm.get("toolCallId")), name: gstr(mm.get("toolName")),
                               body: block_text(mm.get("content")), err: gbool(mm.get("isError")) }];
        }
    let c = match m {
        Some(Value::Object(mm)) if mm.contains_key("content") => mm.get("content"),
        _ => r.get("content"),
    };
    let Some(Value::Array(items)) = c else { return out };
    for it in items {
        let o = it.as_object();
        match gstr(get(Some(it), "type")).as_str() {
            "tool_use" => out.push(Tool { kind: "call", call_id: gstr(get(Some(it), "id")), name: gstr(get(Some(it), "name")),
                                          body: graw(o.and_then(|o| o.get("input"))), err: false }),
            "toolCall" => out.push(Tool { kind: "call", call_id: gstr(get(Some(it), "id")), name: gstr(get(Some(it), "name")),
                                          body: graw(o.and_then(|o| o.get("arguments"))), err: false }),
            "tool_result" => out.push(Tool { kind: "result", call_id: gstr(get(Some(it), "tool_use_id")), name: String::new(),
                                             body: block_text(o.and_then(|o| o.get("content"))),
                                             err: gbool(o.and_then(|o| o.get("is_error"))) }),
            _ => {}
        }
    }
    out
}

/// Readable reasoning: Claude/omp thinking blocks, Codex reasoning summary (content is encrypted).
/// None: the line has no thinking. Some(""): it thought, but the text was not saved (newer Claude Code writes a thinking
/// block as a signature only; a Codex reasoning item may have no summary), so the row is kept with empty text.
pub fn thinking_of(line: &[u8], r: &Map<String, Value>) -> Option<String> {
    if memchr::memmem::find(line, b"\"thinking\"").is_none() && memchr::memmem::find(line, b"\"reasoning\"").is_none() {
        return None;
    }
    let mut parts: Vec<String> = vec![];
    let mut blocks = 0;
    let mut add = |t: Option<&Value>| {
        let s = gstr(t);
        let s = trim_go(&s);
        if !s.is_empty() {
            parts.push(s.to_string());
        }
    };
    let payload = r.get("payload");
    if gstr(r.get("type")) == "response_item" && gstr(get(payload, "type")) == "reasoning" {
        for k in ["summary", "content"] {
            if let Some(Value::Array(v)) = get(payload, k) {
                for it in v {
                    add(get(Some(it), "text"));
                }
            }
        }
        return Some(parts.join("\n\n"));
    }
    let c = match r.get("message") {
        Some(Value::Object(mm)) if mm.contains_key("content") => mm.get("content"),
        _ => r.get("content"),
    };
    if let Some(Value::Array(items)) = c {
        for it in items {
            if gstr(get(Some(it), "type")) == "thinking" {
                blocks += 1;
                add(it.get("thinking"));
            }
        }
    }
    (blocks > 0).then(|| parts.join("\n\n"))
}

// ---------- line key + JSON parse ----------

/// blake2b(line, digest_size=8) read as a big-endian signed i64 (engine.py:364). The line keeps its "\n".
pub fn key(line: &[u8]) -> i64 {
    let h = blake2b_simd::Params::new().hash_length(8).hash(line);
    i64::from_be_bytes(h.as_bytes().try_into().unwrap())
}

/// engine.py LONE: a lone UTF-16 surrogate escape becomes � (what Go's gjson keeps), then parse again.
fn fix_lone_surrogates(line: &[u8]) -> Vec<u8> {
    let hex = |c: u8| c.is_ascii_hexdigit();
    let is_hi = |b: &[u8], i: usize| b.len() >= i + 6 && b[i] == b'\\' && b[i + 1] == b'u' && matches!(b[i + 2], b'd' | b'D')
        && matches!(b[i + 3], b'8' | b'9' | b'a' | b'b' | b'A' | b'B') && hex(b[i + 4]) && hex(b[i + 5]);
    let is_lo = |b: &[u8], i: usize| b.len() >= i + 6 && b[i] == b'\\' && b[i + 1] == b'u' && matches!(b[i + 2], b'd' | b'D')
        && (b[i + 3].is_ascii_hexdigit() && matches!(b[i + 3].to_ascii_lowercase(), b'c'..=b'f')) && hex(b[i + 4]) && hex(b[i + 5]);
    let mut out = Vec::with_capacity(line.len());
    let mut i = 0;
    while i < line.len() {
        let not_escaped = i == 0 || line[i - 1] != b'\\';
        if not_escaped && is_hi(line, i) && !is_lo(line, i + 6) {
            out.extend_from_slice(b"\\ufffd");
            i += 6;
            continue;
        }
        if not_escaped && is_lo(line, i) {
            let prev_hi_tail = i >= 3 && matches!(line[i - 3], b'8' | b'9' | b'a' | b'b' | b'A' | b'B') && hex(line[i - 2]) && hex(line[i - 1]);
            if !prev_hi_tail {
                out.extend_from_slice(b"\\ufffd");
                i += 6;
                continue;
            }
        }
        out.push(line[i]);
        i += 1;
    }
    out
}

/// The line as a JSON object, {} when it is JSON but not an object, None when it is not JSON at all.
pub fn parse(line: &[u8]) -> Option<Value> {
    serde_json::from_slice::<Value>(line).ok().or_else(|| serde_json::from_slice::<Value>(&fix_lone_surrogates(line)).ok())
}

mod redact;
pub use redact::redact;

/// The agent a transcript belongs to, from its path: the innermost agent home in it. The one rule for the month rows, the
/// session table and the format of the lines. A name anywhere else in the path says nothing: a Claude project about codex
/// is Claude (#118). A copy in a folder whose name says nothing was found by its file name (scan.rs shape_root): rollout-*
/// is Codex, also in a claude-backup folder, the rest is Claude.
pub fn engine_of(path: &str) -> &'static str {
    let mut parts = path.rsplit('/');
    let rollout = parts.next().is_some_and(|name| name.starts_with("rollout-"));
    match parts.find_map(crate::scan::agent_kind) {
        None | Some("claude") => if rollout { "codex" } else { "claude" },
        Some("omx-ops") => "omx",
        Some(k) => k,
    }
}

#[cfg(test)]
mod tests;
