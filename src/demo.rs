//! Dummy data for `--demo [file]`, to check the popup without fetching real usage.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{Days, NaiveDate};
use serde::Deserialize;

use crate::config::{self, Config, Provider};
use crate::daily::DayModel;
use crate::state::Account;
use crate::usage::{FreeResets, Usage, Window};

/// What the popup shows in demo mode: the accounts, their usage, and the token totals.
#[derive(Debug, Clone)]
pub struct Demo {
    pub config: Config,
    pub accounts: Vec<Account>,
    pub totals: DayModel,
}

/// Parses a demo file. Times in it count from `now`, and days back from `today`,
/// so the same file shows the same popup whenever it is launched.
///
/// # Errors
///
/// Returns an error when the text is not valid TOML or has an unknown key.
pub fn parse(text: &str, now: i64, today: NaiveDate) -> anyhow::Result<Demo> {
    let file: File = toml::from_str(text)?;
    let (accounts, config) = file
        .accounts
        .into_iter()
        .map(|a| {
            let window = |w: Option<WindowIn>| {
                w.map(|w| Window {
                    percent: w.percent,
                    resets_at: Some(now + w.resets_in),
                })
            };
            let mut account = Account::default();
            account.usage = Some(Usage {
                session: window(a.session),
                weekly: window(a.weekly),
                free_resets: a.free_resets.map(|r| FreeResets {
                    available: r.available,
                    next_expires_at: r.next_expires_in.map(|s| now + s),
                }),
            });
            account.stale = a.error.is_some();
            account.error = a.error;
            let cfg = config::Account {
                provider: a.provider,
                label: a.label,
                plan: a.plan,
                config_dir: PathBuf::new(),
            };
            (account, cfg)
        })
        .unzip();
    let totals = file
        .days
        .into_iter()
        .map(|d| (today - Days::new(d.ago), d.tokens))
        .collect();
    Ok(Demo {
        config: Config { accounts: config },
        accounts,
        totals,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    accounts: Vec<AccountIn>,
    #[serde(default)]
    days: Vec<DayIn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountIn {
    provider: Provider,
    label: String,
    #[serde(default)]
    plan: String,
    /// Shown as a failed fetch: the card is dimmed and shows this text.
    error: Option<String>,
    session: Option<WindowIn>,
    weekly: Option<WindowIn>,
    free_resets: Option<FreeResetsIn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowIn {
    percent: f64,
    /// Seconds from launch.
    resets_in: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FreeResetsIn {
    available: usize,
    /// Seconds from launch.
    next_expires_in: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DayIn {
    /// Days before today.
    ago: u64,
    tokens: BTreeMap<String, u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage;

    const NOW: i64 = 1_800_000_000;
    const SESSION_SECS: i64 = 5 * 3600;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 21).expect("valid date")
    }

    #[test]
    fn parses_accounts_usage_and_days_relative_to_launch() {
        let text = r#"
            [[accounts]]
            provider = "codex"
            label = "Pro"
            plan = "Plus"
            error = "auth expired"
            session = { percent = 16, resets_in = 600 }
            free_resets = { available = 2, next_expires_in = 3600 }

            [[days]]
            ago = 2
            tokens = { "gpt-5.5" = 1000 }
        "#;
        let demo = parse(text, NOW, today()).expect("parses");

        let cfg = &demo.config.accounts[0];
        assert_eq!(
            (cfg.provider, cfg.label.as_str(), cfg.plan.as_str()),
            (Provider::Codex, "Pro", "Plus")
        );
        let account = &demo.accounts[0];
        assert!(account.stale, "an account with an error is shown dimmed");
        assert_eq!(account.error.as_deref(), Some("auth expired"));
        let u = account.usage.clone().expect("usage");
        let session = u.session.expect("session");
        assert_eq!(
            (session.percent, session.resets_at),
            (16.0, Some(NOW + 600))
        );
        assert!(u.weekly.is_none(), "a window left out stays empty");
        let resets = u.free_resets.expect("free resets");
        assert_eq!(
            (resets.available, resets.next_expires_at),
            (2, Some(NOW + 3600))
        );
        let day = today() - chrono::Days::new(2);
        assert_eq!(demo.totals[&day]["gpt-5.5"], 1000);
    }

    #[test]
    fn unknown_key_is_error() {
        let text = r#"
            [[accounts]]
            provider = "claude"
            label = "Main"
            sesion = { percent = 1, resets_in = 1 }
        "#;
        assert!(parse(text, NOW, today()).is_err());
    }

    /// The shipped file shows every state the README describes, and its breakdown
    /// is no taller than the usage cards, as the popup keeps one height for both.
    #[test]
    fn shipped_demo_shows_every_state_in_the_readme() {
        let demo = parse(include_str!("../fixtures/demo.toml"), NOW, today()).expect("parses");
        let usages: Vec<usage::Usage> = demo
            .accounts
            .iter()
            .map(|a| a.usage.clone().expect("usage"))
            .collect();
        assert!(usages.iter().any(|u| u.session.as_ref().is_some_and(|w| {
            usage::pace(SESSION_SECS, w.resets_at, NOW).is_some_and(|p| w.percent / 100.0 > p)
        })));
        assert!(usages.iter().any(|u| u.free_resets.is_some()));
        assert!(demo.accounts.iter().any(|a| a.stale && a.error.is_some()));
        assert!(demo.totals.contains_key(&today()));
        assert!(demo.totals.len() <= demo.accounts.len());
    }
}
