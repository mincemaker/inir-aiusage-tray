//! Network and child-process I/O for usage limits.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::config::{Account, Provider};
use crate::state::Outcome;
use crate::usage;

const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const CHILD_TIMEOUT: Duration = Duration::from_secs(15);

/// Maps an HTTP response to an [`Outcome`], parsing the body only on 200.
pub fn classify(status: u16, retry_after: Option<&str>, body: &str) -> Outcome {
    match status {
        200 => usage::parse_claude(body).map_or_else(Outcome::Failed, Outcome::Ok),
        401 => Outcome::Unauthorized,
        429 => Outcome::RateLimited(
            retry_after
                .map(str::trim)
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .map(|v| v.parse().unwrap_or(i64::MAX)),
        ),
        _ => Outcome::Failed(format!("HTTP {status}")),
    }
}

pub fn fetch(account: &Account) -> Outcome {
    match account.provider {
        Provider::Claude => claude(&account.config_dir),
        Provider::Codex => codex(&account.config_dir),
        Provider::Agy => agy(),
    }
}

/// `agy usage --json`; stdout is read on a thread so a hung CLI hits the timeout.
fn agy() -> Outcome {
    let child = Command::new("agy")
        .args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return Outcome::Failed(format!("agy: {e}")),
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Outcome::Failed("agy: no stdout".into());
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = String::new();
        let read = stdout.read_to_string(&mut out).map(|_| out);
        let _ = tx.send(read.map_err(|e| e.to_string()));
    });
    let out = rx
        .recv_timeout(CHILD_TIMEOUT)
        .unwrap_or_else(|_| Err("agy usage timed out".into()));
    let _ = child.kill();
    let _ = child.wait();
    match out.and_then(|s| usage::parse_agy(&s)) {
        Ok(u) => Outcome::Ok(u),
        Err(e) => Outcome::Failed(e),
    }
}

fn claude(config_dir: &Path) -> Outcome {
    let path = config_dir.join(".credentials.json");
    let token = match std::fs::read_to_string(&path)
        .map_err(|e| Outcome::Failed(format!("{}: {e}", path.display())))
        .and_then(|text| claude_token(&text, &path, chrono::Utc::now().timestamp_millis()))
    {
        Ok(t) => t,
        Err(outcome) => return outcome,
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .http_status_as_error(false)
        .build()
        .into();
    let response = agent
        .get(CLAUDE_USAGE_URL)
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .call();
    let mut response = match response {
        Ok(r) => r,
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    let status = response.status().as_u16();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = response.body_mut().read_to_string().unwrap_or_default();
    classify(status, retry_after.as_deref(), &body)
}

fn claude_token(text: &str, path: &Path, now_ms: i64) -> Result<String, Outcome> {
    let json: serde_json::Value =
        serde_json::from_str(text).map_err(|e| Outcome::Failed(e.to_string()))?;
    let oauth = &json["claudeAiOauth"];
    let token = oauth["accessToken"].as_str().ok_or_else(|| {
        Outcome::Failed(format!("{}: no claudeAiOauth.accessToken", path.display()))
    })?;
    if oauth["expiresAt"]
        .as_i64()
        .is_some_and(|expiry| expiry <= now_ms)
    {
        return Err(Outcome::Unauthorized);
    }
    Ok(token.to_owned())
}

fn codex(codex_home: &Path) -> Outcome {
    let child = Command::new("codex")
        .arg("app-server")
        .env("CODEX_HOME", codex_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => return Outcome::Failed(format!("codex: {e}")),
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Outcome::Failed("codex: no stdio".into());
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut lines = BufReader::new(stdout).lines().map_while(Result::ok);
        let mut send = |msg: serde_json::Value| -> Result<(), String> {
            writeln!(stdin, "{msg}")
                .and_then(|()| stdin.flush())
                .map_err(|e| e.to_string())
        };
        let result = (|| {
            send(serde_json::json!({"id": 1, "method": "initialize",
                "params": {"clientInfo": {"name": "agent-tray", "version": "1"}}}))?;
            usage::rpc_result(&mut lines, 1)?;
            send(serde_json::json!({"method": "initialized", "params": {}}))?;
            send(serde_json::json!({"id": 2, "method": "account/rateLimits/read", "params": {}}))?;
            usage::parse_codex(&usage::rpc_result(&mut lines, 2)?)
        })();
        let _ = tx.send(result);
    });
    let result = rx
        .recv_timeout(CHILD_TIMEOUT)
        .unwrap_or_else(|_| Err("codex app-server timed out".into()));
    let _ = child.kill();
    let _ = child.wait();
    match result {
        Ok(u) => Outcome::Ok(u),
        Err(e) => Outcome::Failed(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_token_expires_at_the_exact_millisecond() {
        let text = r#"{"claudeAiOauth":{"accessToken":"test","expiresAt":1800000000123}}"#;
        let token = |now| claude_token(text, Path::new(".credentials.json"), now);
        assert_eq!(token(1_800_000_000_122).unwrap(), "test");
        assert!(matches!(
            token(1_800_000_000_123),
            Err(Outcome::Unauthorized)
        ));
        assert!(matches!(
            token(1_800_000_000_124),
            Err(Outcome::Unauthorized)
        ));
    }

    #[test]
    fn claude_token_still_works_without_a_readable_expiry() {
        for text in [
            r#"{"claudeAiOauth":{"accessToken":"test"}}"#,
            r#"{"claudeAiOauth":{"accessToken":"test","expiresAt":null}}"#,
            r#"{"claudeAiOauth":{"accessToken":"test","expiresAt":"invalid"}}"#,
        ] {
            let token = claude_token(text, Path::new(".credentials.json"), 1_800_000_000_123);
            assert_eq!(token.unwrap(), "test");
        }
    }

    #[test]
    fn ok_body_is_parsed() {
        let o = classify(200, None, r#"{"five_hour":{"utilization":1.0}}"#);
        assert!(matches!(o, Outcome::Ok(u) if u.session.is_some()));
        assert!(matches!(classify(200, None, "<html>"), Outcome::Failed(_)));
    }

    #[test]
    fn auth_and_rate_limit_statuses() {
        assert!(matches!(classify(401, None, ""), Outcome::Unauthorized));
        assert!(matches!(
            classify(429, Some("120"), ""),
            Outcome::RateLimited(Some(120))
        ));
        assert!(matches!(
            classify(429, Some("Wed, 21 Oct 2026 07:28:00 GMT"), ""),
            Outcome::RateLimited(None)
        ));
        assert!(matches!(
            classify(429, None, ""),
            Outcome::RateLimited(None)
        ));
    }

    #[test]
    fn retry_after_ignores_invalid_delay_seconds() {
        for value in ["-1", "-0", "+1", "", "abc", "999999999999999999999x"] {
            assert!(
                matches!(classify(429, Some(value), ""), Outcome::RateLimited(None)),
                "invalid Retry-After: {value:?}"
            );
        }
    }

    #[test]
    fn retry_after_keeps_large_delay_seconds() {
        for (value, seconds) in [
            ("0", 0),
            (" 3600 ", 3600),
            ("999999999999999999999", i64::MAX),
        ] {
            assert!(
                matches!(classify(429, Some(value), ""), Outcome::RateLimited(Some(n)) if n == seconds),
                "Retry-After {value:?} should wait {seconds} seconds"
            );
        }
    }

    #[test]
    fn other_status_is_failure_with_code() {
        assert!(matches!(classify(503, None, "down"), Outcome::Failed(e) if e.contains("503")));
    }
}
