//! Claude Code keeps a message that came while the agent worked as an `attachment/queued_command` line. Some versions
//! also write it into the request they send, as a user row that says "… while you were working: <message>", and some as
//! a plain user line. Then the message has a row already, and the queued line gives none (#117).
//!
//! Only a row next to it counts as that copy (NEAR lines, before or after): the same words hundreds of lines away are a
//! quote, or the same request made again. So a queued row waits here for NEAR lines. A run that ends before the copy is
//! written lets the row go: a message shown twice is better than one that is lost.

use std::collections::VecDeque;

use super::*;

const NEAR: i64 = 30;
const SAID: &str = "while you were working:";

#[derive(Default)]
pub(super) struct Queued {
    waiting: VecDeque<(i64, String, Raw)>,
    /// the user rows of the last NEAR lines
    said: VecDeque<(i64, String)>,
}

/// Is this a type `extract` gives a queued_command line?
pub(super) fn is_queued(typ: &str) -> bool {
    typ.starts_with("queued_command")
}

fn words(t: &str) -> String {
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Does the user row `row` hold the message `msg`: the same text, or Claude's wrapper with the message right after it?
fn holds(row: &str, msg: &str) -> bool {
    row == msg || row.match_indices(SAID).any(|(i, _)| row[i + SAID.len()..].trim_start().starts_with(msg))
}

impl Queued {
    /// A line begins: rows that waited long enough go out, and user rows too far back are forgotten.
    pub(super) fn line(&mut self, at: i64, emit: &mut dyn FnMut(Raw)) {
        while self.waiting.front().is_some_and(|w| at - w.0 > NEAR) {
            emit(self.waiting.pop_front().unwrap().2);
        }
        while self.said.front().is_some_and(|s| at - s.0 > NEAR) {
            self.said.pop_front();
        }
    }

    /// The text of a user row (as written, so also what was cut from it or never indexed does not count).
    pub(super) fn user(&mut self, at: i64, text: &str) {
        let t = words(text);
        self.waiting.retain(|(_, m, _)| !holds(&t, m));
        self.said.push_back((at, t));
    }

    pub(super) fn push(&mut self, at: i64, r: Raw) {
        let m = words(r.text.as_deref().unwrap_or(""));
        if !self.said.iter().any(|(_, t)| holds(t, &m)) {
            self.waiting.push_back((at, m, r));
        }
    }

    pub(super) fn flush(&mut self, emit: &mut dyn FnMut(Raw)) {
        self.waiting.drain(..).for_each(|w| emit(w.2));
    }

    /// A run goes on at `end`, after `lines` lines: the user rows of the last lines before it, for a copy that came first.
    pub(super) fn look_back(&mut self, path: &str, end: u64, lines: i64) {
        use std::io::{Seek, SeekFrom};
        let from = end.saturating_sub(1 << 20); // 30 lines are far less; a longer stretch only risks a row too many
        let mut buf = vec![];
        let read = fs::File::open(path).and_then(|mut f| {
            f.seek(SeekFrom::Start(from))?;
            f.take(end - from).read_to_end(&mut buf)
        });
        if read.is_err() {
            return;
        }
        let pos = if from == 0 { 0 } else { memchr::memchr(b'\n', &buf).map_or(buf.len(), |i| i + 1) };
        let all = split_lines(&buf[pos..]);
        for (back, line) in all.iter().rev().take(NEAR as usize).enumerate().collect::<Vec<_>>().into_iter().rev() {
            let Some(serde_json::Value::Object(r)) = engine::parse(line) else { continue };
            let x = engine::extract(&r);
            if x.role == "user" && !x.text.is_empty() && !is_queued(&x.typ) {
                self.said.push_back((lines - back as i64, words(&engine::redact(&x.text).0)));
            }
        }
    }
}
