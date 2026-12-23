//! 5 s3: the S3 copy of the sealed months. Same job as the page's Export card (s3job): c checks against the store and
//! sends nothing, s sends what is missing and never replaces a month that differs.

use super::*;

/// (words, colour) for an item's action, as the page's chips say it.
pub(super) fn act(a: &str) -> (&'static str, Color) {
    match a {
        "same" => ("identical in S3", CYAN),
        "upload" => ("sent", CYAN),
        "would send" => ("not in S3 yet", AMBER),
        "differs" => ("differs from S3", RED),
        "missing" => ("not in S3", AMBER),
        "outdated" => ("older in S3: send updates it", AMBER),
        "refused" => ("differs from S3: not replaced", RED),
        "no hash" => ("its copy has no hash: not compared", RED),
        "changed" => ("not the file that was sealed: not sent", RED),
        "no copy" => ("not in S3, and changed here: not sent", RED),
        "gone" => ("gone from S3, though its lists name it", RED),
        "cut" => ("damaged in S3, and no whole file here", RED),
        "part" => ("only a part of the month: not sent", AMBER),
        _ => ("?", DIM),
    }
}

/// What a finished job says: the counts, and its notes. It counts the items, each object once: `summary` counts a month that is
/// changed here twice, for the pages of older versions.
fn said(j: &serde_json::Value) -> Vec<(String, Color)> {
    let acts: Vec<&str> = j["items"].as_array().into_iter().flatten().filter_map(|i| i["action"].as_str()).collect();
    let n = |of: &[&str]| acts.iter().filter(|a| of.contains(a)).count();
    let counts = format!("{} same · {} sent · {} missing · {} outdated · {} differ", n(&["same"]), n(&["upload"]), n(&["missing", "gone", "no copy"]),
        n(&["outdated"]), n(&["differs", "refused", "no hash", "changed", "cut"]));
    let mut v = vec![(counts, if acts.iter().any(|a| act(a).1 == RED) { RED } else { CYAN })];
    v.extend(j["summary"]["notes"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).map(|t| (t.to_string(), AMBER)));
    v
}

impl App {
    pub(super) fn s3_view(&self, f: &mut Frame, a: Rect) {
        let j = crate::s3job::status(Path::new(&self.out));
        let st = |k: &str| j[k].as_str().unwrap_or("").to_string();
        let kv = |k: &str, v: String, c: Color| Line::from(vec![Span::styled(format!("{k:<12}"), Style::new().fg(DIM)), Span::styled(v, Style::new().fg(c).bold())]);
        let mut top = if j["configured"].as_bool() == Some(true) {
            let mut v = vec![kv("to", st("to"), Color::Reset)];
            if !st("endpoint").is_empty() {
                v.push(kv("endpoint", st("endpoint"), Color::Reset));
            }
            v
        } else {
            vec![kv("to", "not set: put it in Settings (page or app)".into(), AMBER)]
        };
        let ok = j["creds"]["ok"].as_bool() == Some(true);
        top.push(kv("keys", j["creds"]["detail"].as_str().unwrap_or("").to_string(), if ok { Color::Reset } else { RED }));
        let (done, total) = (j["done"].as_u64().unwrap_or(0), j["total"].as_u64().unwrap_or(0));
        if j["running"].as_bool() == Some(true) {
            top.push(kv(&st("job"), format!("{done}/{total}  {}", bar(done as f64 / total.max(1) as f64, 24)), PINK));
        } else if let Some(e) = j["error"].as_str() {
            top.push(kv("error", e.to_string(), RED));
        } else if j["summary"].is_object() {
            top.extend(said(&j).into_iter().enumerate().map(|(i, (what, c))| kv(if i == 0 { j["job"].as_str().unwrap_or("") } else { "" }, what, c)));
        } else {
            top.push(kv("", "press c to check against S3, s to send what is missing".into(), DIM));
        }
        // a long note takes more than one row, and it breaks between words: a row is not full to its end, one more may be needed
        let room = (a.width as usize).saturating_sub(12).max(1);
        let high = top.iter().map(|l| l.width().div_ceil(room).max(1)).sum::<usize>() + usize::from(top.iter().any(|l| l.width() + 2 > a.width as usize));
        let [h, rest] = Layout::vertical([Constraint::Length(high as u16 + 2), Constraint::Min(3)]).areas(a);
        f.render_widget(Paragraph::new(top).block(self.frame("S3 copy of the sealed months".into())).wrap(Wrap { trim: false }), h);
        let items = j["items"].as_array().cloned().unwrap_or_default();
        let rows: Vec<Row> = items.iter().map(|i| {
            let (t, c) = act(i["action"].as_str().unwrap_or(""));
            Row::new(vec![
                Cell::from(i["key"].as_str().unwrap_or("").split('/').skip(1).collect::<Vec<_>>().join("/")),
                Cell::from(size(i["size"].as_i64().unwrap_or(0))),
                Cell::from(Span::styled(t, Style::new().fg(c))),
            ])
        }).collect();
        let t = Table::new(rows, [Constraint::Min(20), Constraint::Length(10), Constraint::Min(38)]).block(self.frame(format!("{} objects", items.len())));
        f.render_widget(t, rest);
    }

    /// c = check, s = send; the reason a job did not start goes to the toast.
    pub(super) fn s3_start(&mut self, verify: bool) {
        match crate::s3job::start(Path::new(&self.out), verify) {
            Ok(()) => self.toast = Some((if verify { "checking against S3…" } else { "sending to S3…" }.into(), Instant::now())),
            Err(e) => self.toast = Some((e, Instant::now())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_words() {
        for a in ["same", "upload", "would send", "differs", "missing", "outdated", "refused", "changed", "no hash", "no copy", "gone", "cut", "part"] {
            assert_ne!(act(a).0, "?", "{a}");
        }
        assert_eq!(act("nope").0, "?");
    }

    #[test]
    fn a_finished_job_counts_each_object_once_and_shows_the_notes() {
        // `summary` counts both changed months in `differs` too, and the one that S3 does not have in `missing`
        let mut j = serde_json::json!({"job": "check", "summary": {"same": 1, "differs": 2, "missing": 1, "changed": 2, "notes": ["2026-06: not sent"]},
            "items": [{"action": "same"}, {"action": "changed"}, {"action": "no copy"}, {"action": "outdated"}, {"action": "part"}]});
        assert_eq!(said(&j), [("1 same · 0 sent · 1 missing · 1 outdated · 1 differ".to_string(), RED), ("2026-06: not sent".to_string(), AMBER)]);
        j["items"] = serde_json::json!([{"action": "same"}, {"action": "missing"}]);
        j["summary"] = serde_json::json!({});
        assert_eq!(said(&j), [("1 same · 0 sent · 1 missing · 0 outdated · 0 differ".to_string(), CYAN)]);
    }
}
