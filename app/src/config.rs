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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderBackend {
    Papercraft,
    Blender,
}
impl RenderBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Papercraft => "papercraft",
            Self::Blender => "blender",
        }
    }
}

/// Default OpenAI-compatible base endpoint.
pub const DEFAULT_PROVIDER_ENDPOINT: &str = "https://api.openai.com/v1";
/// Default model ID when `SLATE_PROVIDER_MODEL` is unset.
pub const DEFAULT_PROVIDER_MODEL: &str = "gpt-4.1-mini";
/// Default HTTP request timeout in seconds.
pub const DEFAULT_PROVIDER_TIMEOUT_SECS: u64 = 120;

/// Resolved Slate configuration. The provider key field is private and is
/// redacted in `Debug`.
pub struct Config {
    pub run_mode: RunMode,
    pub storage_dir: PathBuf,
    pub database_path: PathBuf,
    pub artifacts_dir: PathBuf,
    pub render_backend: RenderBackend,
    pub provider_endpoint: String,
    pub provider_model: String,
    pub designer_model: Option<String>,
    pub critic_model: Option<String>,
    pub scene_model: Option<String>,
    pub character_model: Option<String>,
    pub facial_model: Option<String>,
    pub choreography_model: Option<String>,
    pub image_model: Option<String>,
    pub web_host: String,
    pub web_port: u16,
    pub provider_timeout_secs: u64,
    provider_api_key: Option<String>,
}
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("run_mode", &self.run_mode)
            .field("storage_dir", &self.storage_dir)
            .field("database_path", &self.database_path)
            .field("artifacts_dir", &self.artifacts_dir)
            .field("render_backend", &self.render_backend)
            .field("provider_endpoint", &self.provider_endpoint)
            .field("provider_model", &self.provider_model)
            .field("designer_model", &self.designer_model)
            .field("critic_model", &self.critic_model)
            .field("scene_model", &self.scene_model)
            .field("character_model", &self.character_model)
            .field("facial_model", &self.facial_model)
            .field("choreography_model", &self.choreography_model)
            .field("image_model", &self.image_model)
            .field("web_host", &self.web_host)
            .field("web_port", &self.web_port)
            .field("provider_timeout_secs", &self.provider_timeout_secs)
            .field("provider_api_key", &"<redacted>")
            .finish()
    }
}
impl Config {
    /// Whether a live provider credential was supplied (value never exposed).
    pub fn has_provider_api_key(&self) -> bool {
        self.provider_api_key.is_some()
    }

    /// Internal-only accessor for wiring the OpenAI-compatible HTTP client.
    pub(crate) fn provider_api_key(&self) -> Option<&str> {
        self.provider_api_key.as_deref()
    }

    /// True when the configured endpoint targets a local loopback server
    /// (`http://localhost`, `http://127.0.0.1`, or `http://[::1]`).
    pub fn is_loopback_endpoint(&self) -> bool {
        is_loopback_http_endpoint(&self.provider_endpoint)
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

        let render_backend = match present("SLATE_RENDER_BACKEND") {
            None => RenderBackend::Papercraft,
            Some(v) if v.eq_ignore_ascii_case("papercraft") => RenderBackend::Papercraft,
            Some(v) if v.eq_ignore_ascii_case("blender") => RenderBackend::Blender,
            Some(_) => {
                return Err(ConfigError::invalid(
                    "SLATE_RENDER_BACKEND",
                    "papercraft or blender",
                ));
            }
        };

        let provider_endpoint = present("SLATE_PROVIDER_ENDPOINT")
            .unwrap_or_else(|| DEFAULT_PROVIDER_ENDPOINT.to_string());
        let provider_model =
            present("SLATE_PROVIDER_MODEL").unwrap_or_else(|| DEFAULT_PROVIDER_MODEL.to_string());
        let designer_model = present("SLATE_SUBAGENT_DESIGNER_MODEL");
        let critic_model = present("SLATE_SUBAGENT_CRITIC_MODEL");
        let scene_model = present("SLATE_SUBAGENT_SCENE_MODEL");
        let character_model = present("SLATE_SUBAGENT_CHARACTER_MODEL");
        let facial_model = present("SLATE_SUBAGENT_FACIAL_MODEL");
        let choreography_model = present("SLATE_SUBAGENT_CHOREOGRAPHY_MODEL");
        let image_model = present("SLATE_IMAGE_MODEL");
        let web_host = present("SLATE_WEB_HOST").unwrap_or_else(|| "0.0.0.0".to_string());
        let web_port = match present("SLATE_WEB_PORT") {
            None => 8795,
            Some(raw) => match raw.parse::<u16>() {
                Ok(p) if p > 0 => p,
                _ => {
                    return Err(ConfigError::invalid("SLATE_WEB_PORT", "port in 1..=65535"));
                }
            },
        };
        let provider_timeout_secs = match present("SLATE_PROVIDER_TIMEOUT_SECS") {
            None => DEFAULT_PROVIDER_TIMEOUT_SECS,
            Some(raw) => match raw.parse::<u64>() {
                Ok(secs) if (1..=900).contains(&secs) => secs,
                _ => {
                    return Err(ConfigError::invalid(
                        "SLATE_PROVIDER_TIMEOUT_SECS",
                        "integer in 1..=900",
                    ));
                }
            },
        };

        // The live credential is checked ONLY in live-capped mode. In
        // offline mode it is not even read, so a rehearsal never depends
        // on (or leaks) a provider secret. Local loopback servers
        // (Ollama/vLLM/LM Studio) may omit the API key.
        let provider_api_key = match run_mode {
            RunMode::Offline => None,
            RunMode::LiveCapped => match present("SLATE_PROVIDER_API_KEY") {
                Some(key) => Some(key),
                None if is_loopback_http_endpoint(&provider_endpoint) => None,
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
            render_backend,
            provider_endpoint,
            provider_model,
            designer_model,
            critic_model,
            scene_model,
            character_model,
            facial_model,
            choreography_model,
            image_model,
            web_host,
            web_port,
            provider_timeout_secs,
            provider_api_key,
        })
    }

    /// Load from an owned map (convenience for tests and embedders).
    #[allow(dead_code)]
    pub fn from_map(map: HashMap<String, String>) -> Result<Self, ConfigError> {
        Self::load_with(|name| map.get(name).cloned())
    }
}

fn is_loopback_http_endpoint(endpoint: &str) -> bool {
    let Some(rest) = endpoint.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        match after_open.find(']') {
            Some(close) => format!("[{}]", &after_open[..close]),
            None => return false,
        }
    } else if let Some((h, _)) = authority.rsplit_once(':') {
        h.to_string()
    } else {
        authority.to_string()
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]"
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
