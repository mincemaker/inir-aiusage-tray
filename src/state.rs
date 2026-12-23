use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::usage::Usage;

/// Last good usage per account key, shown while the first fetch is in flight.
pub type Cache = BTreeMap<String, Usage>;

/// Writes a cache file as JSON with mode 0600 through a unique temp file and `rename`.
///
/// # Errors
///
/// Returns the underlying I/O error when the directory or file cannot be written.
pub fn save_json(path: &Path, cache: &impl Serialize) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = path.with_extension(format!("{}.{nanos}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let written = serde_json::to_writer(&mut file, cache)
        .map_err(io::Error::other)
        .and_then(|()| file.flush())
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Missing or corrupt files give an empty cache: it is only a warm start.
pub fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub const INTERVAL_SECS: i64 = 300;
pub const MAX_BACKOFF_SECS: i64 = 1800;

#[derive(Debug)]
pub enum Outcome {
    Ok(Usage),
    /// Local access token expiry or HTTP 401. Only the CLI refreshes the access token.
    Unauthorized,
    /// 429, with `Retry-After` seconds when the server sent one.
    RateLimited(Option<i64>),
    Failed(String),
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Account {
    pub usage: Option<Usage>,
    pub stale: bool,
    pub error: Option<String>,
    backoff_secs: i64,
    next_try_at: i64,
    /// The wait until `next_try_at` came from a 429.
    rate_limited: bool,
}

impl Account {
    pub fn due(&self, now: i64) -> bool {
        now >= self.next_try_at
    }

    /// A manual refresh skips the regular wait, but not a 429's: retrying early
    /// only earns another 429. After a 401 it goes ahead, as the CLI may have
    /// just refreshed the access token.
    pub fn due_on_refresh(&self, now: i64) -> bool {
        !self.rate_limited || self.due(now)
    }

    pub fn apply(&mut self, outcome: Outcome, now: i64) {
        let mut wait = INTERVAL_SECS;
        self.stale = true;
        self.rate_limited = matches!(outcome, Outcome::RateLimited(_));
        match outcome {
            Outcome::Ok(u) => {
                self.usage = Some(u);
                self.stale = false;
                self.error = None;
                self.backoff_secs = 0;
            }
            Outcome::Unauthorized => self.error = Some("auth expired".into()),
            Outcome::RateLimited(Some(retry_after)) => {
                wait = retry_after;
                self.error = Some("rate limited".into());
            }
            Outcome::RateLimited(None) => {
                self.backoff_secs =
                    (self.backoff_secs * 2).clamp(2 * INTERVAL_SECS, MAX_BACKOFF_SECS);
                wait = self.backoff_secs;
                self.error = Some("rate limited".into());
            }
            Outcome::Failed(e) => self.error = Some(e),
        }
        self.next_try_at = now.saturating_add(wait);
    }
}

/// GTK side: drop snapshots older than the one already shown.
pub fn accept(shown: &mut u64, incoming: u64) -> bool {
    let newer = incoming > *shown;
    if newer {
        *shown = incoming;
    }
    newer
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::Window;

    fn ok() -> Outcome {
        Outcome::Ok(Usage {
            session: Some(Window {
                percent: 5.0,
                resets_at: None,
            }),
            weekly: None,
            free_resets: None,
        })
    }

    #[test]
    fn success_stores_usage_and_waits_interval() {
        let mut a = Account::default();
        assert!(a.due(0));
        a.apply(ok(), 100);
        assert!(a.usage.is_some() && !a.stale);
        assert!(!a.due(100 + INTERVAL_SECS - 1));
        assert!(a.due(100 + INTERVAL_SECS));
    }

    #[test]
    fn failure_keeps_previous_usage_as_stale() {
        let mut a = Account::default();
        a.apply(ok(), 0);
        a.apply(Outcome::Failed("timeout".into()), 300);
        assert!(a.usage.is_some());
        assert!(a.stale);
        assert_eq!(a.error.as_deref(), Some("timeout"));
        a.apply(ok(), 600);
        assert!(!a.stale && a.error.is_none());
    }

    #[test]
    fn unauthorized_retries_at_normal_interval_until_cli_refreshes_token() {
        let mut a = Account::default();
        a.apply(Outcome::Unauthorized, 0);
        assert_eq!(a.error.as_deref(), Some("auth expired"));
        assert!(!a.due(INTERVAL_SECS - 1));
        assert!(a.due(INTERVAL_SECS));
        a.apply(ok(), INTERVAL_SECS);
        assert!(a.error.is_none());
    }

    #[test]
    fn manual_refresh_waits_out_a_rate_limit_but_not_other_failures() {
        let mut a = Account::default();
        a.apply(ok(), 0);
        assert!(a.due_on_refresh(1), "after success");
        a.apply(Outcome::Unauthorized, 0);
        assert!(a.due_on_refresh(1), "after 401");
        a.apply(Outcome::Failed("timeout".into()), 0);
        assert!(a.due_on_refresh(1), "after a failure");
        a.apply(Outcome::RateLimited(Some(120)), 0);
        assert!(!a.due_on_refresh(119), "inside the 429 wait");
        assert!(a.due_on_refresh(120), "once the 429 wait is over");
    }

    #[test]
    fn rate_limit_without_retry_after_backs_off_to_thirty_minutes() {
        let mut a = Account::default();
        a.apply(Outcome::RateLimited(Some(120)), 0);
        let mut now = 120;
        for wait in [600, 1200, 1800, 1800] {
            a.apply(Outcome::RateLimited(None), now);
            assert!(
                !a.due(now + wait - 1),
                "retry before the {wait}s wait ended"
            );
            now += wait;
            assert!(a.due(now), "still waiting after {wait}s");
        }
    }

    #[test]
    fn retry_after_over_thirty_minutes_blocks_automatic_and_manual_retries() {
        let mut a = Account::default();
        a.apply(Outcome::RateLimited(Some(3600)), 100);
        assert!(
            !a.due(3699),
            "automatic retry before the server's wait ended"
        );
        assert!(
            !a.due_on_refresh(3699),
            "manual retry before the server's wait ended"
        );
        assert!(a.due(3700));
        assert!(a.due_on_refresh(3700));
    }

    #[test]
    fn retry_after_that_overflows_the_deadline_does_not_allow_early_retry() {
        let mut a = Account::default();
        a.apply(Outcome::RateLimited(Some(i64::MAX)), 100);
        assert!(!a.due(i64::MAX - 1));
        assert!(!a.due_on_refresh(i64::MAX - 1));
    }

    #[test]
    fn success_resets_backoff() {
        let mut a = Account::default();
        a.apply(Outcome::RateLimited(None), 0);
        a.apply(Outcome::RateLimited(None), 0);
        a.apply(ok(), 0);
        a.apply(Outcome::RateLimited(None), 0);
        assert!(a.due(2 * INTERVAL_SECS));
    }

    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("agent-tray-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn cache_round_trips_with_private_mode_and_no_temp_left() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch_dir("roundtrip");
        let path = dir.join("state.json");
        let mut cache = Cache::new();
        let Outcome::Ok(u) = ok() else { unreachable!() };
        cache.insert("claude:/home/u/.claude".into(), u);
        save_json(&path, &cache).unwrap();
        save_json(&path, &cache).unwrap();
        assert_eq!(load_json::<Cache>(&path), cache);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn missing_or_corrupt_cache_is_empty() {
        let dir = scratch_dir("corrupt");
        assert!(load_json::<Cache>(&dir.join("state.json")).is_empty());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("state.json"), "{not json").unwrap();
        assert!(load_json::<Cache>(&dir.join("state.json")).is_empty());
    }

    #[test]
    fn older_generation_is_dropped() {
        let mut shown = 0;
        assert!(accept(&mut shown, 2));
        assert!(!accept(&mut shown, 1));
        assert!(!accept(&mut shown, 2));
        assert!(accept(&mut shown, 3));
        assert_eq!(shown, 3);
    }
}
