use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// 0.0..=100.0
    pub percent: f64,
    /// Unix seconds
    pub resets_at: Option<i64>,
}

impl Window {
    /// The window as it stands at `now`: once `resets_at` has passed, usage is back
    /// to zero and the next reset is unknown until the next fetch.
    #[must_use]
    pub fn as_of(&self, now: i64) -> Window {
        match self.resets_at {
            Some(r) if r <= now => window(0.0, None),
            _ => self.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Usage {
    pub session: Option<Window>,
    pub weekly: Option<Window>,
    /// Codex only.
    pub free_resets: Option<FreeResets>,
}

/// Codex's free "full reset" credits, which clear the rate limits on demand and lapse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeResets {
    pub available: usize,
    /// Unix seconds when the earliest available credit lapses.
    pub next_expires_at: Option<i64>,
}

impl FreeResets {
    /// "1 free reset · next expires in 7d 18h"; the time is left out once it has passed.
    pub fn text(&self, now: i64) -> String {
        let n = self.available;
        let count = format!("{n} free reset{}", if n == 1 { "" } else { "s" });
        match self.next_expires_at {
            Some(t) if t > now => {
                format!(
                    "{count} · next expires in {}",
                    crate::format::remaining(t - now)
                )
            }
            _ => count,
        }
    }
}

fn window(percent: f64, resets_at: Option<i64>) -> Window {
    Window {
        percent: percent.clamp(0.0, 100.0),
        resets_at,
    }
}

fn unix_secs(rfc3339: &str) -> Result<i64, String> {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .map(|t| t.timestamp())
        .map_err(|e| format!("{rfc3339:?}: {e}"))
}

pub fn parse_claude(body: &str) -> Result<Usage, String> {
    #[derive(serde::Deserialize)]
    struct Raw {
        five_hour: Option<Win>,
        seven_day: Option<Win>,
    }
    #[derive(serde::Deserialize)]
    struct Win {
        utilization: Option<f64>,
        resets_at: Option<String>,
    }
    let conv = |w: Option<Win>| -> Result<Option<Window>, String> {
        let Some(Win {
            utilization: Some(p),
            resets_at,
        }) = w
        else {
            return Ok(None);
        };
        let resets_at = resets_at.as_deref().map(unix_secs).transpose()?;
        Ok(Some(window(p, resets_at)))
    };
    let raw: Raw = serde_json::from_str(body).map_err(|e| e.to_string())?;
    Ok(Usage {
        session: conv(raw.five_hour)?,
        weekly: conv(raw.seven_day)?,
        free_resets: None,
    })
}

/// Reads NDJSON lines from `codex app-server` until the response for `id`.
pub fn rpc_result(
    lines: impl Iterator<Item = String>,
    id: u64,
) -> Result<serde_json::Value, String> {
    for line in lines {
        let Ok(mut msg) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if msg["id"] != id {
            continue;
        }
        if let Some(e) = msg.get("error") {
            return Err(e["message"].as_str().unwrap_or("rpc error").into());
        }
        return Ok(msg["result"].take());
    }
    Err("codex app-server exited".into())
}

/// `result` of `account/rateLimits/read`.
pub fn parse_codex(result: &serde_json::Value) -> Result<Usage, String> {
    let limits = result.get("rateLimits").ok_or("no rateLimits")?;
    let conv =
        |w: &serde_json::Value| Some(window(w["usedPercent"].as_f64()?, w["resetsAt"].as_i64()));
    Ok(Usage {
        session: conv(&limits["primary"]),
        weekly: conv(&limits["secondary"]),
        free_resets: free_resets(&result["rateLimitResetCredits"]["credits"]),
    })
}

/// A malformed field loses only the credits, never the limits.
fn free_resets(credits: &serde_json::Value) -> Option<FreeResets> {
    let available: Vec<&serde_json::Value> = credits
        .as_array()?
        .iter()
        .filter(|c| c["status"] == "available")
        .collect();
    if available.is_empty() {
        return None;
    }
    Some(FreeResets {
        available: available.len(),
        next_expires_at: available
            .iter()
            .filter_map(|c| c["expiresAt"].as_i64())
            .min(),
    })
}

/// stdout of `agy usage --json`. Shows the first model group (Gemini).
pub fn parse_agy(stdout: &str) -> Result<Usage, String> {
    let json: serde_json::Value = serde_json::from_str(stdout).map_err(|e| e.to_string())?;
    if json["status"] != "SUCCESS" {
        let reason = json["response"].as_str().unwrap_or("agy usage failed");
        return Err(reason.trim().to_owned());
    }
    let buckets = json["command"]["data"]["groups"][0]["buckets"]
        .as_array()
        .ok_or("agy: no usage groups")?;
    let find = |name: &str| -> Result<Option<Window>, String> {
        let Some(bucket) = buckets.iter().find(|b| b["window"] == name) else {
            return Ok(None);
        };
        let Some(remaining) = bucket["remaining_fraction"].as_f64() else {
            return Ok(None);
        };
        let resets_at = bucket["reset_time"].as_str().map(unix_secs).transpose()?;
        Ok(Some(window((1.0 - remaining) * 100.0, resets_at)))
    };
    Ok(Usage {
        session: find("5h")?,
        weekly: find("weekly")?,
        free_resets: None,
    })
}

/// Fraction of the window already elapsed, for the pace marker on the bar.
pub fn pace(window_secs: i64, resets_at: Option<i64>, now: i64) -> Option<f64> {
    // Clamped to the window first, so both fit in i32 and convert to f64 losslessly.
    let left = i32::try_from((resets_at? - now).clamp(0, window_secs)).ok()?;
    let window = i32::try_from(window_secs).ok()?;
    Some(1.0 - f64::from(left) / f64::from(window))
}

#[cfg(test)]
mod tests {
    use super::*;

    const H5: i64 = 5 * 3600;

    #[test]
    fn pace_fraction_of_window_elapsed() {
        assert_eq!(pace(H5, Some(1000 + H5), 1000), Some(0.0));
        assert_eq!(pace(H5, Some(1000 + H5), 1000 + H5 / 4), Some(0.25));
    }

    #[test]
    fn window_past_its_reset_reads_as_empty_with_unknown_reset() {
        let w = window(90.0, Some(1000));
        assert_eq!(w.as_of(999), w);
        assert_eq!(w.as_of(1000), window(0.0, None));
    }

    #[test]
    fn pace_clamps_outside_window() {
        assert_eq!(pace(H5, Some(1000), 2000), Some(1.0));
        assert_eq!(pace(H5, Some(1000 + 2 * H5), 1000), Some(0.0));
    }

    #[test]
    fn pace_unknown_without_reset_time() {
        assert_eq!(pace(H5, None, 1000), None);
    }

    #[test]
    fn claude_parses_both_windows() {
        let u = parse_claude(
            r#"{"five_hour":{"utilization":42.5,"resets_at":"2026-12-18T20:00:00.123456+00:00"},
                "seven_day":{"utilization":10.0,"resets_at":null},"seven_day_opus":null}"#,
        )
        .unwrap();
        assert_eq!(
            u.session,
            Some(Window {
                percent: 42.5,
                resets_at: Some(1_797_624_000)
            })
        );
        assert_eq!(
            u.weekly,
            Some(Window {
                percent: 10.0,
                resets_at: None
            })
        );
    }

    #[test]
    fn claude_null_window_and_over_100_clamp() {
        let u = parse_claude(r#"{"five_hour":null,"seven_day":{"utilization":104.0}}"#).unwrap();
        assert_eq!(u.session, None);
        assert_eq!(
            u.weekly,
            Some(Window {
                percent: 100.0,
                resets_at: None
            })
        );
    }

    #[test]
    fn claude_invalid_json_is_error() {
        assert!(parse_claude("<html>").is_err());
    }

    fn lines(v: &[&str]) -> impl Iterator<Item = String> {
        v.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn rpc_skips_notifications_and_other_ids() {
        let r = rpc_result(
            lines(&[
                r#"{"method":"codex/event","params":{}}"#,
                r#"{"id":1,"result":{"a":1}}"#,
                r#"{"id":2,"result":{"b":2}}"#,
            ]),
            2,
        );
        assert_eq!(r, Ok(serde_json::json!({"b":2})));
    }

    #[test]
    fn rpc_error_and_eof_are_errors() {
        let err = rpc_result(
            lines(&[r#"{"id":2,"error":{"message":"not logged in"}}"#]),
            2,
        );
        assert_eq!(err, Err("not logged in".into()));
        assert!(rpc_result(lines(&["garbage", r#"{"id":1,"result":{}}"#]), 2).is_err());
    }

    #[test]
    fn codex_primary_is_session_secondary_is_weekly() {
        let u = parse_codex(&serde_json::json!({"rateLimits":{
            "primary":{"usedPercent":12.0,"resetsAt":1_797_624_000},
            "secondary":{"usedPercent":130.0,"resetsAt":null}}}))
        .unwrap();
        assert_eq!(
            u.session,
            Some(Window {
                percent: 12.0,
                resets_at: Some(1_797_624_000)
            })
        );
        assert_eq!(
            u.weekly,
            Some(Window {
                percent: 100.0,
                resets_at: None
            })
        );
    }

    #[test]
    fn codex_free_resets_count_available_credits_and_earliest_expiry() {
        let limits = serde_json::json!({"primary": null, "secondary": null});
        let with = |credits: serde_json::Value| {
            parse_codex(&serde_json::json!({
                "rateLimits": limits,
                "rateLimitResetCredits": {"credits": credits}
            }))
            .unwrap()
            .free_resets
        };
        assert_eq!(
            with(serde_json::json!([
                {"status": "available", "expiresAt": 2000},
                {"status": "used", "expiresAt": 500},
                {"status": "available", "expiresAt": 1000}
            ])),
            Some(FreeResets {
                available: 2,
                next_expires_at: Some(1000)
            })
        );
        assert_eq!(
            with(serde_json::json!([{"status": "available"}])),
            Some(FreeResets {
                available: 1,
                next_expires_at: None
            })
        );
        assert_eq!(with(serde_json::json!([{"status": "used"}])), None);
        assert_eq!(with(serde_json::json!("garbled")), None);
        let none = parse_codex(&serde_json::json!({"rateLimits": limits})).unwrap();
        assert_eq!(none.free_resets, None);
    }

    #[test]
    fn free_resets_text_counts_and_shows_time_to_earliest_expiry() {
        let r = |available, next_expires_at| FreeResets {
            available,
            next_expires_at,
        };
        let day = 86_400;
        assert_eq!(
            r(1, Some(7 * day + 18 * 3600)).text(0),
            "1 free reset · next expires in 7d 18h"
        );
        assert_eq!(r(2, None).text(0), "2 free resets");
        assert_eq!(r(1, Some(100)).text(100), "1 free reset");
    }

    #[test]
    fn codex_missing_rate_limits_is_error() {
        assert!(parse_codex(&serde_json::json!({})).is_err());
    }

    const AGY: &str = include_str!("../fixtures/agy_usage.json");

    #[test]
    fn agy_first_group_remaining_becomes_used_percent() {
        let u = parse_agy(AGY).unwrap();
        assert_eq!(
            u.session,
            Some(Window {
                percent: 100.0,
                resets_at: Some(1_893_474_000),
            }),
            "5-hour window from the first group"
        );
        assert_eq!(
            u.weekly,
            Some(Window {
                percent: 12.5,
                resets_at: Some(1_893_974_400),
            }),
            "weekly window from the first group"
        );
    }

    #[test]
    fn agy_bucket_without_reset_time() {
        let only_3p = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[
            {"window":"weekly","remaining_fraction":1},
            {"window":"5h","remaining_fraction":0.25}]}]}}}"#;
        let u = parse_agy(only_3p).unwrap();
        assert_eq!(
            u.weekly,
            Some(Window {
                percent: 0.0,
                resets_at: None
            })
        );
        assert_eq!(
            u.session,
            Some(Window {
                percent: 75.0,
                resets_at: None
            })
        );
    }

    #[test]
    fn agy_failure_status_or_garbage_is_error() {
        assert!(parse_agy(r#"{"status":"ERROR","response":"Please sign in"}"#).is_err());
        assert!(parse_agy("Error: Please sign in to view account usage.").is_err());
        assert!(parse_agy(r#"{"status":"SUCCESS","command":{"data":{"groups":[]}}}"#).is_err());
    }
}
