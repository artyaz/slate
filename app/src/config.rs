//! Environment configuration loading.
//!
//! Security rule: when a required setting is missing or invalid, the error
//! names the exact setting and **never** includes any secret value. The
//! provider API key is read only in `live-capped` mode, is never logged,
//! and is redacted from `Debug` output.

use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunMode {
    Offline,
    LiveCapped,
}
impl RunMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::LiveCapped => "live-capped",
        }
    }
}

/// Configuration error. Messages name the setting; they never carry values
/// that could be secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    message: String,
}
impl ConfigError {
    fn missing(setting: &str) -> Self {
        Self {
            message: format!("missing required setting: {setting}"),
        }
    }
    fn missing_for_live(setting: &str) -> Self {
        Self {
            message: format!("missing required setting for live-capped mode: {setting}"),
        }
    }
    fn invalid(setting: &str, expected: &str) -> Self {
        Self {
            message: format!("invalid value for setting: {setting} (expected {expected})"),
        }
    }
}
impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ConfigError {}

/// Resolved Slate configuration. The provider key field is private and is
/// redacted in `Debug`.
pub struct Config {
    pub run_mode: RunMode,
    pub storage_dir: PathBuf,
    pub database_path: PathBuf,
    pub artifacts_dir: PathBuf,
    provider_api_key: Option<String>,
}
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("run_mode", &self.run_mode)
            .field("storage_dir", &self.storage_dir)
            .field("database_path", &self.database_path)
            .field("artifacts_dir", &self.artifacts_dir)
            .field("provider_api_key", &"<redacted>")
            .finish()
    }
}
impl Config {
    /// Whether a live provider credential was supplied (value never exposed).
    pub fn has_provider_api_key(&self) -> bool {
        self.provider_api_key.is_some()
    }

    /// Load from the process environment, after loading a local `.env`
    /// file if one exists (unset keys only; see `load_dotenv`).
    pub fn from_env() -> Result<Self, ConfigError> {
        load_dotenv();
        Self::load_with(|name| std::env::var(name).ok())
    }

    /// Load from a lookup function (tests inject a map; no process env needed).
    pub fn load_with<F: Fn(&str) -> Option<String>>(get: F) -> Result<Self, ConfigError> {
        let present = |name: &str| -> Option<String> { get(name).filter(|v| !v.trim().is_empty()) };

        let run_mode = match present("SLATE_RUN_MODE") {
            None => RunMode::Offline,
            Some(v) if v == "offline" => RunMode::Offline,
            Some(v) if v == "live-capped" => RunMode::LiveCapped,
            Some(_) => {
                return Err(ConfigError::invalid(
                    "SLATE_RUN_MODE",
                    "offline or live-capped",
                ));
            }
        };

        let storage_dir = match present("SLATE_STORAGE_DIR") {
            Some(v) => PathBuf::from(v),
            None => return Err(ConfigError::missing("SLATE_STORAGE_DIR")),
        };
        let database_path = present("SLATE_DATABASE_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| storage_dir.join("slate.db"));
        let artifacts_dir = present("SLATE_ARTIFACTS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| storage_dir.join("artifacts"));

        // The live credential is checked ONLY in live-capped mode. In
        // offline mode it is not even read, so a rehearsal never depends
        // on (or leaks) a provider secret.
        let provider_api_key = match run_mode {
            RunMode::Offline => None,
            RunMode::LiveCapped => match present("SLATE_PROVIDER_API_KEY") {
                Some(key) => Some(key),
                None => {
                    return Err(ConfigError::missing_for_live("SLATE_PROVIDER_API_KEY"));
                }
            },
        };

        Ok(Self {
            run_mode,
            storage_dir,
            database_path,
            artifacts_dir,
            provider_api_key,
        })
    }

    /// Load from an owned map (convenience for tests and embedders).
    #[allow(dead_code)]
    pub fn from_map(map: HashMap<String, String>) -> Result<Self, ConfigError> {
        Self::load_with(|name| map.get(name).cloned())
    }
}

/// Load `.env` from the working directory if present. Only keys not
/// already set in the process environment are set, so explicit
/// environment variables always win. Values are never logged.
fn load_dotenv() {
    load_dotenv_from(&PathBuf::from(".env"));
}

fn load_dotenv_from(path: &std::path::Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for (key, value) in parse_dotenv(&text) {
        if std::env::var_os(&key).is_none() {
            std::env::set_var(key, value);
        }
    }
}

/// Parse dotenv text: `KEY=value` lines, `#` comments and blank lines
/// ignored, optional surrounding single/double quotes stripped.
fn parse_dotenv(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let mut value = value.trim();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
        }
        out.push((key.to_string(), value.to_string()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    const SENTINEL: &str = "SENTINEL_SECRET_DO_NOT_LEAK_9f27";

    #[test]
    fn offline_defaults_need_no_credential() {
        let cfg = Config::from_map(map(&[
            ("SLATE_RUN_MODE", "offline"),
            ("SLATE_STORAGE_DIR", "/tmp/slate-test"),
        ]))
        .unwrap();
        assert_eq!(cfg.run_mode, RunMode::Offline);
        assert_eq!(cfg.database_path, PathBuf::from("/tmp/slate-test/slate.db"));
        assert_eq!(
            cfg.artifacts_dir,
            PathBuf::from("/tmp/slate-test/artifacts")
        );
        assert!(!cfg.has_provider_api_key());
    }

    #[test]
    fn missing_storage_dir_names_the_setting() {
        let err = Config::from_map(map(&[("SLATE_RUN_MODE", "offline")])).unwrap_err();
        assert_eq!(err.message, "missing required setting: SLATE_STORAGE_DIR");
    }

    #[test]
    fn live_capped_without_key_names_the_setting() {
        let err = Config::from_map(map(&[
            ("SLATE_RUN_MODE", "live-capped"),
            ("SLATE_STORAGE_DIR", "/tmp/slate-test"),
        ]))
        .unwrap_err();
        assert_eq!(
            err.message,
            "missing required setting for live-capped mode: SLATE_PROVIDER_API_KEY"
        );
    }

    #[test]
    fn secret_value_is_never_in_errors_or_debug() {
        // Key present, but another required setting is missing: the error
        // must name SLATE_STORAGE_DIR and must not echo the secret.
        let err = Config::from_map(map(&[
            ("SLATE_RUN_MODE", "live-capped"),
            ("SLATE_PROVIDER_API_KEY", SENTINEL),
        ]))
        .unwrap_err();
        assert_eq!(err.message, "missing required setting: SLATE_STORAGE_DIR");
        assert!(!err.message.contains(SENTINEL));
        assert!(!format!("{err:?}").contains(SENTINEL));

        // Invalid run mode with a key present in the environment map: the
        // key is never read in this path and never echoed.
        let err2 = Config::from_map(map(&[
            ("SLATE_RUN_MODE", "bogus-mode"),
            ("SLATE_STORAGE_DIR", "/tmp/slate-test"),
            ("SLATE_PROVIDER_API_KEY", SENTINEL),
        ]))
        .unwrap_err();
        assert!(err2.message.contains("SLATE_RUN_MODE"));
        assert!(!err2.message.contains(SENTINEL));

        // A successfully loaded live config redacts the key in Debug.
        let cfg = Config::from_map(map(&[
            ("SLATE_RUN_MODE", "live-capped"),
            ("SLATE_STORAGE_DIR", "/tmp/slate-test"),
            ("SLATE_PROVIDER_API_KEY", SENTINEL),
        ]))
        .unwrap();
        assert!(cfg.has_provider_api_key());
        assert!(!format!("{cfg:?}").contains(SENTINEL));
        assert!(format!("{cfg:?}").contains("<redacted>"));
    }

    #[test]
    fn dotenv_parsing_and_no_overwrite_of_explicit_env() {
        assert_eq!(
            parse_dotenv("# comment\n\nA=1\nB=\"two\"\nC='three'\nBADLINE\nD = spaced \n"),
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "two".to_string()),
                ("C".to_string(), "three".to_string()),
                ("D".to_string(), "spaced".to_string()),
            ]
        );
        let key = "SLATE_TEST_DOTENV_NO_OVERWRITE_X";
        std::env::remove_var(key);
        let path = std::env::temp_dir().join("slate-dotenv-test.env");
        std::fs::write(&path, format!("{key}=from-file\n")).unwrap();
        load_dotenv_from(&path);
        assert_eq!(std::env::var(key).unwrap(), "from-file");
        // Explicit environment wins over the file on a second load.
        std::env::set_var(key, "explicit");
        load_dotenv_from(&path);
        assert_eq!(std::env::var(key).unwrap(), "explicit");
        std::env::remove_var(key);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn empty_values_count_as_missing() {
        let err = Config::from_map(map(&[
            ("SLATE_RUN_MODE", "live-capped"),
            ("SLATE_STORAGE_DIR", "/tmp/slate-test"),
            ("SLATE_PROVIDER_API_KEY", "   "),
        ]))
        .unwrap_err();
        assert!(err.message.contains("SLATE_PROVIDER_API_KEY"));
    }
}
