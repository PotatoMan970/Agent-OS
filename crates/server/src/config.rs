//! Environment-based configuration with fail-fast validation.

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use base64::Engine as _;
use thiserror::Error;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Environment {
    Development,
    Production,
    Test,
}

impl Environment {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::Production => "production",
            Self::Test => "test",
        }
    }

    fn parse(value: &str) -> Result<Self, ConfigError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "development" | "dev" => Ok(Self::Development),
            "production" | "prod" => Ok(Self::Production),
            "test" => Ok(Self::Test),
            other => Err(ConfigError::Invalid {
                name: "AGENT_OS_ENV",
                reason: format!("expected development or production, got {other:?}"),
            }),
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("missing required setting: {0}")]
    Missing(&'static str),
    #[error("invalid {name}: {reason}")]
    Invalid { name: &'static str, reason: String },
}

#[derive(Clone)]
pub struct Config {
    pub environment: Environment,
    pub bind: SocketAddr,
    pub data_dir: PathBuf,
    pub database_path: PathBuf,
    pub web_dir: PathBuf,
    pub allowed_hosts: Vec<String>,
    pub log_filter: String,
    pub master_key: [u8; 32],
    pub chromium_path: Option<PathBuf>,
    /// Agent OS source tree used by owner-marked self-improvement tasks.
    pub self_edit_root: PathBuf,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("environment", &self.environment)
            .field("bind", &self.bind)
            .field("data_dir", &self.data_dir)
            .field("database_path", &self.database_path)
            .field("web_dir", &self.web_dir)
            .field("allowed_hosts", &self.allowed_hosts)
            .field("log_filter", &self.log_filter)
            .field("master_key", &"[REDACTED]")
            .field("self_edit_root", &self.self_edit_root)
            .finish()
    }
}

impl Config {
    /// Read configuration from process environment variables.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Read configuration through an injected lookup. Tests use this to avoid
    /// mutating process-wide environment variables.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, ConfigError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |key: &str| lookup(key).map(|value| value.trim().to_owned());

        let environment = match get("AGENT_OS_ENV").filter(|value| !value.is_empty()) {
            Some(value) => Environment::parse(&value)?,
            None => Environment::Development,
        };

        let bind_value = get("AGENT_OS_BIND")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "127.0.0.1:8787".to_owned());
        let bind: SocketAddr = bind_value.parse().map_err(|_| ConfigError::Invalid {
            name: "AGENT_OS_BIND",
            reason: "expected an IP address and port, for example 127.0.0.1:8787".to_owned(),
        })?;

        let data_dir = non_empty_path(
            get("AGENT_OS_DATA_DIR").filter(|value| !value.is_empty()),
            "./data",
            "AGENT_OS_DATA_DIR",
        )?;
        let database_path = data_dir.join("agent-os.db");

        let web_dir = non_empty_path(
            get("AGENT_OS_WEB_DIR").filter(|value| !value.is_empty()),
            "./apps/web/dist",
            "AGENT_OS_WEB_DIR",
        )?;

        let hosts_value = get("AGENT_OS_ALLOWED_HOSTS").filter(|value| !value.is_empty());
        let allowed_hosts = match hosts_value {
            Some(value) => parse_allowed_hosts(&value)?,
            None if environment == Environment::Production => {
                return Err(ConfigError::Missing("AGENT_OS_ALLOWED_HOSTS"));
            }
            None if !bind.ip().is_loopback() => {
                return Err(ConfigError::Invalid {
                    name: "AGENT_OS_BIND",
                    reason: "a non-loopback bind requires AGENT_OS_ALLOWED_HOSTS".to_owned(),
                });
            }
            None => ["localhost", "127.0.0.1", "[::1]"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        };

        let log_filter = get("AGENT_OS_LOG")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "agent_os_server=info".to_owned());
        EnvFilter::try_new(&log_filter).map_err(|_| ConfigError::Invalid {
            name: "AGENT_OS_LOG",
            reason: "expected a tracing-subscriber filter directive".to_owned(),
        })?;

        let master_key = parse_master_key(get("AGENT_OS_MASTER_KEY"))?;
        let chromium_path = get("AGENT_OS_CHROMIUM_PATH")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let self_edit_root = non_empty_path(
            get("AGENT_OS_SELF_EDIT_ROOT").filter(|value| !value.is_empty()),
            ".",
            "AGENT_OS_SELF_EDIT_ROOT",
        )?;

        Ok(Self {
            environment,
            bind,
            data_dir,
            database_path,
            web_dir,
            allowed_hosts,
            log_filter,
            master_key,
            chromium_path,
            self_edit_root,
        })
    }
}

fn non_empty_path(
    value: Option<String>,
    default: &str,
    name: &'static str,
) -> Result<PathBuf, ConfigError> {
    let path = PathBuf::from(value.unwrap_or_else(|| default.to_owned()));
    if path.as_os_str().is_empty() {
        return Err(ConfigError::Invalid {
            name,
            reason: "path must not be empty".to_owned(),
        });
    }
    Ok(path)
}

fn parse_allowed_hosts(value: &str) -> Result<Vec<String>, ConfigError> {
    let hosts: Vec<String> = value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(normalize_host)
        .collect();

    if hosts.is_empty() {
        return Err(ConfigError::Invalid {
            name: "AGENT_OS_ALLOWED_HOSTS",
            reason: "expected at least one host name".to_owned(),
        });
    }

    if hosts.iter().any(|host| invalid_host(host)) {
        return Err(ConfigError::Invalid {
            name: "AGENT_OS_ALLOWED_HOSTS",
            reason:
                "host names may contain only letters, digits, dots, hyphens, brackets, and colons"
                    .to_owned(),
        });
    }

    Ok(hosts)
}

fn invalid_host(host: &str) -> bool {
    if host == "*" {
        return false;
    }
    host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'[' | b']' | b':'))
}

/// Lowercase a Host header value and remove its port. IPv6 literals keep their
/// brackets. The model can never edit this mapping; it comes only from config.
pub fn normalize_host(value: &str) -> String {
    let value = value.trim();
    if let Some(end) = value.find(']') {
        return value[..=end].to_ascii_lowercase();
    }
    value
        .split(':')
        .next()
        .unwrap_or(value)
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn parse_master_key(value: Option<String>) -> Result<[u8; 32], ConfigError> {
    let raw = value
        .filter(|value| !value.is_empty())
        .ok_or(ConfigError::Missing("AGENT_OS_MASTER_KEY"))?;

    let decoded = base64::engine::general_purpose::STANDARD
        .decode(raw.as_bytes())
        .map_err(|_| ConfigError::Invalid {
            name: "AGENT_OS_MASTER_KEY",
            reason: "expected 32 random bytes encoded as standard base64".to_owned(),
        })?;

    if decoded.len() != 32 {
        return Err(ConfigError::Invalid {
            name: "AGENT_OS_MASTER_KEY",
            reason: "decoded key must be exactly 32 bytes".to_owned(),
        });
    }

    let mut key = [0u8; 32];
    key.copy_from_slice(&decoded);
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;

    const KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY="; // 32 ASCII bytes

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn development_defaults_are_loopback_only() {
        let config = Config::from_lookup(lookup(&[("AGENT_OS_MASTER_KEY", KEY)])).unwrap();
        assert_eq!(config.environment, Environment::Development);
        assert_eq!(config.bind.to_string(), "127.0.0.1:8787");
        assert_eq!(config.database_path, PathBuf::from("./data/agent-os.db"));
        assert_eq!(
            config.allowed_hosts,
            vec!["localhost", "127.0.0.1", "[::1]"]
        );
        assert!(!format!("{config:?}").contains(KEY));
        assert!(format!("{config:?}").contains("[REDACTED]"));
    }

    #[test]
    fn missing_master_key_is_rejected() {
        let error = Config::from_lookup(lookup(&[])).unwrap_err();
        assert_eq!(error, ConfigError::Missing("AGENT_OS_MASTER_KEY"));
    }

    #[test]
    fn placeholder_master_key_is_not_valid_base64_key() {
        let error = Config::from_lookup(lookup(&[(
            "AGENT_OS_MASTER_KEY",
            "replace-with-output-of-openssl-rand-base64-32",
        )]))
        .unwrap_err();
        assert!(matches!(
            error,
            ConfigError::Invalid {
                name: "AGENT_OS_MASTER_KEY",
                ..
            }
        ));
    }

    #[test]
    fn master_key_must_decode_to_32_bytes() {
        let short = STANDARD.encode([7u8; 16]);
        let error =
            Config::from_lookup(lookup(&[("AGENT_OS_MASTER_KEY", short.as_str())])).unwrap_err();
        assert!(matches!(
            error,
            ConfigError::Invalid {
                name: "AGENT_OS_MASTER_KEY",
                ..
            }
        ));
    }

    #[test]
    fn production_requires_explicit_allowed_hosts() {
        let error = Config::from_lookup(lookup(&[
            ("AGENT_OS_ENV", "production"),
            ("AGENT_OS_MASTER_KEY", KEY),
        ]))
        .unwrap_err();
        assert_eq!(error, ConfigError::Missing("AGENT_OS_ALLOWED_HOSTS"));

        let config = Config::from_lookup(lookup(&[
            ("AGENT_OS_ENV", "production"),
            ("AGENT_OS_ALLOWED_HOSTS", "Agent.Example.com, localhost:443"),
            ("AGENT_OS_MASTER_KEY", KEY),
        ]))
        .unwrap();
        assert_eq!(config.environment, Environment::Production);
        assert_eq!(config.allowed_hosts, vec!["agent.example.com", "localhost"]);
    }

    #[test]
    fn non_loopback_bind_requires_explicit_hosts() {
        let error = Config::from_lookup(lookup(&[
            ("AGENT_OS_BIND", "0.0.0.0:8787"),
            ("AGENT_OS_MASTER_KEY", KEY),
        ]))
        .unwrap_err();
        assert!(matches!(
            error,
            ConfigError::Invalid {
                name: "AGENT_OS_BIND",
                ..
            }
        ));
    }

    #[test]
    fn host_normalization_handles_ports_and_ipv6() {
        assert_eq!(normalize_host("LocalHost:8787"), "localhost");
        assert_eq!(normalize_host("[::1]:8787"), "[::1]");
        assert_eq!(normalize_host("example.com."), "example.com");
    }

    #[test]
    fn invalid_host_entries_are_rejected() {
        let error = Config::from_lookup(lookup(&[
            ("AGENT_OS_MASTER_KEY", KEY),
            ("AGENT_OS_ALLOWED_HOSTS", "good.example.com,bad host"),
        ]))
        .unwrap_err();
        assert!(matches!(
            error,
            ConfigError::Invalid {
                name: "AGENT_OS_ALLOWED_HOSTS",
                ..
            }
        ));
    }

    #[test]
    fn bad_log_filter_is_rejected() {
        let error = Config::from_lookup(lookup(&[
            ("AGENT_OS_MASTER_KEY", KEY),
            ("AGENT_OS_LOG", "agent_os_server=not-a-level"),
        ]))
        .unwrap_err();
        assert!(matches!(
            error,
            ConfigError::Invalid {
                name: "AGENT_OS_LOG",
                ..
            }
        ));
    }
}
