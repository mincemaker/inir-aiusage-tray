//! `~/.config/agent-tray/config.toml`: the accounts to show.

use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Codex,
    /// Antigravity CLI; it has no per-account home switch, so `config_dir` is unused.
    Agy,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub provider: Provider,
    pub label: String,
    #[serde(default)]
    pub plan: String,
    pub config_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub accounts: Vec<Account>,
}

impl Config {
    /// Parses `config.toml`, expanding a leading `~/` in `config_dir` against `home`.
    ///
    /// # Errors
    ///
    /// Returns an error when the TOML is malformed or a field is unknown or missing.
    pub fn parse(text: &str, home: &Path) -> anyhow::Result<Self> {
        let mut config: Self = toml::from_str(text)?;
        for a in &mut config.accounts {
            if let Ok(rest) = a.config_dir.strip_prefix("~") {
                a.config_dir = home.join(rest);
            }
        }
        Ok(config)
    }

    /// Used when no `config.toml` exists: the default Claude, Codex and Antigravity homes.
    pub fn fallback(home: &Path) -> Self {
        let account = |provider, label: &str, dir: &str| Account {
            provider,
            label: label.into(),
            plan: String::new(),
            config_dir: home.join(dir),
        };
        Config {
            accounts: vec![
                account(Provider::Claude, "Claude", ".claude"),
                account(Provider::Codex, "Codex", ".codex"),
                account(Provider::Agy, "Antigravity", ".gemini/antigravity-cli"),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/u";

    const SAMPLE: &str = r#"
[[accounts]]
provider = "claude"
label = "Main"
plan = "Max 20x"
config_dir = "~/.claude"

[[accounts]]
provider = "codex"
label = "Pro"
config_dir = "/srv/codex"

[[accounts]]
provider = "agy"
label = "Ultra"
config_dir = "~/.gemini/antigravity-cli"
"#;

    #[test]
    fn parses_accounts_and_expands_home() {
        let c = Config::parse(SAMPLE, Path::new(HOME)).unwrap();
        let got: Vec<_> = c
            .accounts
            .iter()
            .map(|a| (a.provider, a.config_dir.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (Provider::Claude, PathBuf::from("/home/u/.claude")),
                (Provider::Codex, PathBuf::from("/srv/codex")),
                (
                    Provider::Agy,
                    PathBuf::from("/home/u/.gemini/antigravity-cli")
                ),
            ]
        );
        assert_eq!(c.accounts[0].plan, "Max 20x");
    }

    #[test]
    fn unknown_field_is_error() {
        let bad = SAMPLE.replace("plan = \"Max 20x\"", "plna = \"Max 20x\"");
        assert!(Config::parse(&bad, Path::new(HOME)).is_err());
    }

    #[test]
    fn fallback_has_claude_codex_and_agy() {
        let c = Config::fallback(Path::new(HOME));
        let got: Vec<_> = c
            .accounts
            .iter()
            .map(|a| (a.provider, a.config_dir.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (Provider::Claude, PathBuf::from("/home/u/.claude")),
                (Provider::Codex, PathBuf::from("/home/u/.codex")),
                (
                    Provider::Agy,
                    PathBuf::from("/home/u/.gemini/antigravity-cli")
                ),
            ]
        );
    }
}
