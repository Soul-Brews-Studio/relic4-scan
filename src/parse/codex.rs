//! Codex writes what a response cost on a line of its own, after the response's rows: a `token_usage_record` with the
//! response's id and, right after it, an `event_msg` `token_count` (older versions: only the token_count). So the rows
//! the model wrote wait here until that line comes, then all of them get its msg_id and tokens (the merge keeps the
//! tokens on one row per msg_id, as for Claude).
//!
//! A token line that finds no row waiting gets a row of its own (`alone`), so the session's sums still equal the file's
//! total: a response whose output was not saved (an empty answer), and every response of Codex 0.39 and thereabouts,
//! which wrote the token_count before the response's rows and a turn_context between two responses.

use serde_json::{Map, Value};

use super::*;

/// A response's tokens as Codex writes them: `usage` of a record, `info.last_token_usage` of a token_count.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Cost {
    out: i64,
    inp: i64,
    cache_read: Option<i64>,
    cache_write: Option<i64>,
}

impl Cost {
    fn is_nothing(&self) -> bool {
        (self.out, self.inp, self.cache_read.unwrap_or(0), self.cache_write.unwrap_or(0)) == (0, 0, 0, 0)
    }
}

fn cost(u: &Value) -> Option<Cost> {
    let n = |k: &str| u.get(k).and_then(Value::as_i64);
    let (cache_read, cache_write) = (n("cached_input_tokens"), n("cache_write_input_tokens"));
    // Codex's input holds the cached tokens too; the column does not (Claude's input_tokens does not)
    let inp = n("input_tokens")? - cache_read.unwrap_or(0) - cache_write.unwrap_or(0);
    Some(Cost { out: n("output_tokens")?, inp: inp.max(0), cache_read, cache_write })
}

/// A line that says where a response ends.
pub(super) enum Mark {
    /// a turn begins or is aborted: what came before it has no token line, and never will. A forked subagent's file
    /// begins with its parent's last turn, copied without its token lines: those rows are not its first response.
    Turn,
    Record(String, Cost),
    /// the session's total so far, and the last response
    Count(Value, Cost),
}

pub(super) fn mark_of(r: &Map<String, Value>) -> Option<Mark> {
    let p = r.get("payload")?;
    match r.get("type")?.as_str()? {
        "turn_context" => Some(Mark::Turn),
        "token_usage_record" => Some(Mark::Record(p.get("response_id")?.as_str().filter(|s| !s.is_empty())?.into(), cost(p.get("usage")?)?)),
        "event_msg" => match p.get("type")?.as_str()? {
            "task_started" | "turn_aborted" => Some(Mark::Turn),
            // info is null when the line only tells the rate limits
            // and a line that counts nothing (seen as a session's last one, with a total of nothing too) is no response
            "token_count" => Some(Mark::Count(p.get("info")?.get("total_token_usage")?.clone(),
                                              cost(p.get("info")?.get("last_token_usage")?).filter(|c| !c.is_nothing())?)),
            _ => None,
        },
        _ => None,
    }
}

/// The rows of the response being read.
#[derive(Default)]
pub(super) struct Held {
    /// true: an earlier run wrote this row already, without tokens; it goes out again only with them
    rows: Vec<(Raw, bool)>,
    /// the last token_count's total: a token_count that repeats it (a rate-limit update) is no new response
    total: Option<Value>,
    /// the record whose token_count is still to come: that one is the same response
    twin: Option<Cost>,
}

impl Held {
    pub(super) fn push(&mut self, r: Raw, old: bool) {
        self.rows.push((r, old));
    }

    /// Returns the response the line tells the cost of, if no row was waiting for it: `alone` makes its row.
    pub(super) fn mark(&mut self, m: Mark, line: &[u8], emit: &mut dyn FnMut(Raw)) -> Option<(String, Cost)> {
        let usage = match m {
            Mark::Turn => {
                self.flush(None, emit);
                self.twin = None; // nothing from before the turn is waited for: look_back may start here
                return None;
            }
            Mark::Record(id, c) => {
                self.twin = Some(c);
                (id, c)
            }
            Mark::Count(total, c) => {
                if self.total.as_ref() == Some(&total) {
                    return None;
                }
                self.total = Some(total);
                if self.twin.take() == Some(c) {
                    return None;
                }
                // it names no response: its own hash is the id, the same in every copy of the file (without the
                // line's end, which a last line may not have yet)
                (format!("tc_{:016x}", engine::key(line.trim_ascii_end())), c)
            }
        };
        let none = self.rows.is_empty();
        self.flush(Some(usage.clone()), emit);
        none.then_some(usage)
    }

    /// Let the rows go: with their response's id and tokens, or without (a turn or the file ends first).
    pub(super) fn flush(&mut self, usage: Option<(String, Cost)>, emit: &mut dyn FnMut(Raw)) {
        for (mut r, old) in self.rows.drain(..) {
            if let Some((id, c)) = &usage {
                r.msg_id = Some(id.clone());
                (r.out_tokens, r.in_tokens, r.cache_read, r.cache_write) = (Some(c.out), Some(c.inp), c.cache_read, c.cache_write);
            } else if old {
                continue;
            }
            emit(r);
        }
    }
}

/// The row of a response that has no other: a thinking row without text (the model worked, nothing of it was saved), with
/// the token line's own type, hash and time. It carries the response's id and tokens.
pub(super) fn alone(p: &At, typ: &str, (id, c): (String, Cost)) -> Raw {
    let stp = engine::stamp(p.ts);
    Raw {
        month: stp.month, s: "thinking", h: p.h, idx: 0, engine: p.eng, role: Some("thinking".into()), typ: Some(typ.into()),
        sid: p.session.to_string(), ts: stp.ts, ts_th: stp.ts_th, text: Some(String::new()), kind: None, call_id: None, name: None,
        body: None, err: None, red: None, model: (!p.turn.is_empty()).then(|| p.turn.to_string()), msg_id: Some(id),
        out_tokens: Some(c.out), in_tokens: Some(c.inp), cache_read: c.cache_read, cache_write: c.cache_write,
        file: p.file.clone(), line: p.line,
    }
}

/// How far look_back reads: first this much, then 4 times more until the mark is found, at most BACK_MAX. Two marks were
/// at most 650 KB apart in 2,098 responses. A response longer than the limit keeps its first rows without an id.
const BACK: u64 = if cfg!(test) { 256 } else { 1 << 20 }; // small in tests: they go through the widening
const BACK_MAX: u64 = 16 << 20;

/// A run may end between a response and its token line. For the next one, which reads on from `end`: the lines before
/// `end` from the last mark on, and a Held that knows the total before them; feeding it those lines gives the state a
/// read from the start would have here.
pub(super) fn look_back(path: &str, end: u64) -> Option<(Vec<u8>, Held)> {
    use std::io::{Seek, SeekFrom};
    let mut want = BACK;
    let mut f = fs::File::open(path).ok()?;
    loop {
        let from = end.saturating_sub(want);
        f.seek(SeekFrom::Start(from)).ok()?;
        let mut buf = vec![];
        Read::by_ref(&mut f).take(end - from).read_to_end(&mut buf).ok()?;
        let mut pos = if from == 0 { 0 } else { memchr::memchr(b'\n', &buf).map_or(buf.len(), |i| i + 1) };
        // the engine is told by the path: the lines of a Claude transcript in a project named codex have no payload
        if pos < buf.len() && memchr::memmem::find(&buf[pos..], b"\"payload\"").is_none() {
            return None;
        }
        // the last mark and the total before it: sure once a total was seen (the first one may repeat one before the
        // window), or when the file starts here. As in Held::mark, a record's own token_count is no mark
        let (mut at, mut before, mut sure, mut total, mut twin) = (pos, None, from == 0, None, None);
        for line in split_lines(&buf[pos..]) {
            let m = MARKS.iter().any(|k| memchr::memmem::find(line, k).is_some()).then(|| engine::parse(line)).flatten();
            let m = m.as_ref().and_then(Value::as_object).and_then(mark_of);
            let ends = match &m {
                None => false,
                Some(Mark::Turn) => {
                    twin = None;
                    true
                }
                Some(Mark::Record(_, c)) => {
                    twin = Some(*c);
                    true
                }
                Some(Mark::Count(t, c)) => total.as_ref() != Some(t) && twin.take() != Some(*c),
            };
            if ends {
                (at, before, sure) = (pos, total.clone(), from == 0 || total.is_some());
            }
            if let Some(Mark::Count(t, _)) = m {
                total = Some(t);
            }
            pos += line.len();
        }
        if sure || want >= BACK_MAX {
            buf.drain(..at);
            return Some((buf, Held { total: before, ..Default::default() }));
        }
        want *= 4;
    }
}

/// Words of the lines mark_of knows, to parse only those.
const MARKS: [&[u8]; 5] = [b"token_usage_record", b"token_count", b"turn_context", b"task_started", b"turn_aborted"];
