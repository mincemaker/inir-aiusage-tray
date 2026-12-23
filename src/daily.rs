//! Token totals per local day and model, parsed from Claude and Codex session logs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// Tokens by model, by local day.
pub type DayModel = BTreeMap<NaiveDate, BTreeMap<String, u64>>;

/// Claude Code `projects/**/*.jsonl`. Streaming writes the same message several
/// times with growing usage, so only the last line per message id counts.
pub fn parse_claude(text: &str, day_of: impl Fn(DateTime<Utc>) -> NaiveDate) -> DayModel {
    let mut last: BTreeMap<String, (NaiveDate, String, u64)> = BTreeMap::new();
    for v in json_lines(text) {
        let message = &v["message"];
        let usage = &message["usage"];
        let Some(id) = message["id"].as_str() else {
            continue;
        };
        let Some(day) = timestamp(&v).map(&day_of) else {
            continue;
        };
        let total: u64 = [
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .iter()
        .filter_map(|k| usage[*k].as_u64())
        .sum();
        let model = message["model"].as_str().unwrap_or("unknown").to_owned();
        last.insert(id.to_owned(), (day, model, total));
    }
    let mut out = DayModel::new();
    for (day, model, total) in last.into_values() {
        add(&mut out, day, model, total);
    }
    out
}

/// Codex `sessions/**/*.jsonl`: one `token_usage_record` per response, attributed
/// to the model of the latest `turn_context` before it.
pub fn parse_codex(text: &str, day_of: impl Fn(DateTime<Utc>) -> NaiveDate) -> DayModel {
    let mut out = DayModel::new();
    let mut model = String::from("unknown");
    for v in json_lines(text) {
        match v["type"].as_str() {
            Some("turn_context") => {
                if let Some(m) = v["payload"]["model"].as_str() {
                    m.clone_into(&mut model);
                }
            }
            Some("token_usage_record") => {
                let total = v["payload"]["usage"]["total_tokens"].as_u64();
                if let (Some(total), Some(t)) = (total, timestamp(&v)) {
                    add(&mut out, day_of(t), model.clone(), total);
                }
            }
            _ => {}
        }
    }
    out
}

/// What a log file looked like when it was last parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub modified: SystemTime,
    pub size: u64,
}

/// Per-file results, so unchanged logs are never parsed twice.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct LogCache {
    files: BTreeMap<PathBuf, (Stamp, DayModel)>,
}

impl LogCache {
    /// `seen` lists every log file on disk now. New or changed files go through
    /// `parse`; files no longer on disk are forgotten.
    pub fn refresh(
        &mut self,
        seen: Vec<(PathBuf, Stamp)>,
        mut parse: impl FnMut(&Path) -> DayModel,
    ) {
        let mut old = std::mem::take(&mut self.files);
        for (path, stamp) in seen {
            let entry = match old.remove(&path) {
                Some(kept) if kept.0 == stamp => kept,
                _ => (stamp, parse(&path)),
            };
            self.files.insert(path, entry);
        }
    }

    pub fn totals(&self) -> DayModel {
        let mut out = DayModel::new();
        for (_, per_file) in self.files.values() {
            for (day, models) in per_file {
                for (model, n) in models {
                    add(&mut out, *day, model.clone(), *n);
                }
            }
        }
        out
    }
}

/// Every `*.jsonl` under `root`, recursively, with its current stamp. Unreadable
/// entries are skipped: a missing log directory simply contributes nothing.
pub fn scan(root: &Path) -> Vec<(PathBuf, Stamp)> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "jsonl") {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                let size = meta.len();
                out.push((path, Stamp { modified, size }));
            }
        }
    }
    out
}

pub fn local_day(t: DateTime<Utc>) -> NaiveDate {
    t.with_timezone(&chrono::Local).date_naive()
}

fn json_lines(text: &str) -> impl Iterator<Item = serde_json::Value> + '_ {
    text.lines().filter_map(|l| serde_json::from_str(l).ok())
}

fn timestamp(v: &serde_json::Value) -> Option<DateTime<Utc>> {
    let t = DateTime::parse_from_rfc3339(v["timestamp"].as_str()?).ok()?;
    Some(t.with_timezone(&Utc))
}

/// Zero-token entries (aborted or synthetic messages) are dropped so they add no model rows.
fn add(out: &mut DayModel, day: NaiveDate, model: String, n: u64) {
    if n > 0 {
        *out.entry(day).or_default().entry(model).or_default() += n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn jst(t: DateTime<Utc>) -> NaiveDate {
        t.with_timezone(&FixedOffset::east_opt(9 * 3600).unwrap())
            .date_naive()
    }

    fn day(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn line(id: &str, ts: &str, model: &str, input: u64, output: u64) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","requestId":"req_{id}","message":{{"id":"{id}","model":"{model}","usage":{{"input_tokens":{input},"output_tokens":{output},"cache_creation_input_tokens":10,"cache_read_input_tokens":100}}}}}}"#
        )
    }

    #[test]
    fn claude_sums_all_four_counters_and_keeps_last_line_per_message() {
        let text = [
            line("m1", "2026-12-18T01:00:00Z", "claude-opus-5-5", 5, 1),
            line("m1", "2026-12-18T01:00:01Z", "claude-opus-5-5", 5, 40),
            r#"{"type":"user","timestamp":"2026-12-18T01:00:02Z","message":{"role":"user"}}"#
                .into(),
            "not json".into(),
            line("m2", "2026-12-18T02:00:00Z", "claude-sonnet-5-5", 1, 2),
        ]
        .join("\n");
        let got = parse_claude(&text, jst);
        let models = &got[&day("2026-12-18")];
        assert_eq!(models["claude-opus-5-5"], 5 + 40 + 10 + 100);
        assert_eq!(models["claude-sonnet-5-5"], 1 + 2 + 10 + 100);
    }

    #[test]
    fn claude_day_follows_local_midnight_not_utc() {
        // 15:30Z is 00:30 the next day in JST.
        let text = line("m1", "2026-12-18T15:30:00Z", "claude-opus-5-5", 1, 1);
        let got = parse_claude(&text, jst);
        assert!(got.contains_key(&day("2026-12-19")), "{got:?}");
        assert!(!got.contains_key(&day("2026-12-18")));
    }

    fn record(ts: &str, total: u64) -> String {
        format!(
            r#"{{"timestamp":"{ts}","type":"token_usage_record","payload":{{"response_id":"r","usage":{{"input_tokens":1,"output_tokens":1,"total_tokens":{total}}},"thread_token_usage":{{"total_tokens":999999}}}}}}"#
        )
    }

    fn turn(model: &str) -> String {
        format!(
            r#"{{"timestamp":"2026-12-18T00:00:00Z","type":"turn_context","payload":{{"model":"{model}"}}}}"#
        )
    }

    #[test]
    fn codex_sums_per_response_usage_under_current_model() {
        let text = [
            turn("gpt-6.1-sol"),
            record("2026-12-18T01:00:00Z", 300),
            r#"{"timestamp":"2026-12-18T01:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":300}}}}"#.into(),
            record("2026-12-18T01:00:05Z", 200),
            turn("gpt-6.1-mini"),
            record("2026-12-18T02:00:00Z", 50),
        ]
        .join("\n");
        let got = parse_codex(&text, jst);
        let models = &got[&day("2026-12-18")];
        assert_eq!(models["gpt-6.1-sol"], 500);
        assert_eq!(models["gpt-6.1-mini"], 50);
    }

    fn one(day_s: &str, model: &str, n: u64) -> DayModel {
        DayModel::from([(day(day_s), BTreeMap::from([(model.to_owned(), n)]))])
    }

    fn stamp(secs: u64, size: u64) -> Stamp {
        let modified = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        Stamp { modified, size }
    }

    #[test]
    fn refresh_parses_only_new_or_changed_files_and_drops_deleted() {
        let (a, b) = (PathBuf::from("/a.jsonl"), PathBuf::from("/b.jsonl"));
        let mut cache = LogCache::default();
        let mut parsed = Vec::new();
        cache.refresh(
            vec![(a.clone(), stamp(1, 10)), (b.clone(), stamp(1, 10))],
            |p| {
                parsed.push(p.to_owned());
                one("2026-12-18", "m", 5)
            },
        );
        assert_eq!(parsed, [a.clone(), b.clone()]);

        parsed.clear();
        cache.refresh(vec![(a, stamp(1, 10)), (b.clone(), stamp(2, 20))], |p| {
            parsed.push(p.to_owned());
            one("2026-12-18", "m", 7)
        });
        assert_eq!(parsed, vec![b.clone()], "unchanged a must not be re-read");
        assert_eq!(cache.totals(), one("2026-12-18", "m", 12));

        cache.refresh(vec![(b, stamp(2, 20))], |_| unreachable!("b is unchanged"));
        assert_eq!(cache.totals(), one("2026-12-18", "m", 7));
    }

    #[test]
    fn totals_merge_days_and_models_across_files() {
        let mut cache = LogCache::default();
        let mut results = vec![one("2026-12-18", "x", 1), one("2026-12-17", "y", 2)].into_iter();
        cache.refresh(
            vec![
                (PathBuf::from("/1"), stamp(1, 1)),
                (PathBuf::from("/2"), stamp(1, 1)),
            ],
            |_| results.next().unwrap(),
        );
        let mut want = one("2026-12-18", "x", 1);
        want.extend(one("2026-12-17", "y", 2));
        assert_eq!(cache.totals(), want);
    }
}
