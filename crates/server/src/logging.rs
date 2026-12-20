//! Structured JSON logging with correlation IDs and a redaction filter.

use std::io::{self, Write};
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;

struct RedactionRule {
    pattern: Regex,
    replacement: &'static str,
}

static RULES: LazyLock<Vec<RedactionRule>> = LazyLock::new(|| {
    let rule = |pattern: &str, replacement: &'static str| RedactionRule {
        pattern: Regex::new(pattern).expect("built-in redaction regex must compile"),
        replacement,
    };

    vec![
        // Bearer tokens contain a space after the scheme. Redact the whole
        // token first so a later key=value rule cannot leave the tail behind.
        rule(r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]+", "${1}[REDACTED]"),
        // key=value and "key":"value" forms for common secret names
        rule(
            r#"(?i)((?:api[_-]?key|password|passwd|secret|token|authorization|cookie|set-cookie|master[_-]?key)["']?\s*[:=]\s*["']?)([^"'\s,;}]+)"#,
            "${1}[REDACTED]",
        ),
        rule(r"\bsk-[A-Za-z0-9_-]{8,}\b", "[REDACTED]"),
        rule(
            r"(?i)((?:postgres|postgresql|mysql|redis|rediss|mongodb)://[^:/\s@]+:)[^@\s/]+@",
            "${1}[REDACTED]@",
        ),
    ]
});

/// Redact secret-like values from a log line or message.
pub fn redact(input: &str) -> String {
    let mut output = input.to_owned();
    for rule in RULES.iter() {
        output = rule
            .pattern
            .replace_all(&output, rule.replacement)
            .into_owned();
    }
    output
}

/// A `MakeWriter` that redacts each log event before it reaches stdout.
#[derive(Clone, Copy, Default)]
pub struct RedactingMakeWriter;

impl<'a> MakeWriter<'a> for RedactingMakeWriter {
    type Writer = RedactingWriter<io::Stdout>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: io::stdout(),
        }
    }
}

pub struct RedactingWriter<W> {
    inner: W,
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buffer);
        self.inner.write_all(redact(&text).as_bytes())?;
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Install the process-wide JSON logger.
pub fn init(filter: &str) -> Result<()> {
    let filter = EnvFilter::try_new(filter)
        .map_err(|error| anyhow::anyhow!("invalid AGENT_OS_LOG filter: {error}"))?;
    tracing_subscriber::fmt()
        .json()
        .flatten_event(true)
        .with_current_span(true)
        .with_span_list(false)
        .with_env_filter(filter)
        .with_writer(RedactingMakeWriter)
        .try_init()
        .map_err(|error| anyhow::anyhow!("failed to install the tracing subscriber: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_bearer_tokens_and_key_values() {
        let line =
            r#"{"message":"Authorization: Bearer tok.abc.def api_key=abc123 password=hunter2"}"#;
        let clean = redact(line);
        assert!(!clean.contains("tok.abc.def"));
        assert!(!clean.contains("abc123"));
        assert!(!clean.contains("hunter2"));
        assert!(clean.contains("[REDACTED]"));
    }

    #[test]
    fn redacts_json_secret_fields_and_sk_keys() {
        let line = r#"{"api_key":"super-secret","note":"sk-1234567890abcdef"}"#;
        let clean = redact(line);
        assert!(!clean.contains("super-secret"));
        assert!(!clean.contains("sk-1234567890abcdef"));
        assert!(clean.contains("[REDACTED]"));
    }

    #[test]
    fn redacts_database_url_passwords_but_keeps_user_and_host() {
        let clean = redact("postgres://owner:hunter2@db.internal/agent_os");
        assert_eq!(clean, "postgres://owner:[REDACTED]@db.internal/agent_os");
    }

    #[test]
    fn redacts_each_plain_writer_event() {
        let mut sink = Vec::new();
        {
            let mut writer = RedactingWriter { inner: &mut sink };
            writer
                .write_all(b"password=hunter2 request completed")
                .unwrap();
        }
        let line = String::from_utf8(sink).unwrap();
        assert!(!line.contains("hunter2"));
        assert!(line.contains("password=[REDACTED]"));
        assert!(line.contains("request completed"));
    }

    #[test]
    fn leaves_ordinary_request_fields_alone() {
        let line = r#"{"request_id":"6f6f","method":"GET","path":"/api/v1/meta","status":200}"#;
        assert_eq!(redact(line), line);
    }
}
