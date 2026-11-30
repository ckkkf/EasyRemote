//! Logging bootstrap and secret redaction.
//!
//! Rules enforced here:
//! * logs are structured (key/value) so they can be shipped to the server,
//! * secrets are never logged in clear text; use [redact] before formatting,
//! * identifiers are logged in their prefixed form (never raw bytes).

use crate::error::{EasyRemoteError, ErrorCode, Result};
use std::sync::Once;
use tracing_subscriber::filter::EnvFilter;

static INIT: Once = Once::new();

/// Initialise the global subscriber exactly once.
pub fn init(level: &str, json: bool) -> Result<()> {
    let mut failed = None;
    INIT.call_once(|| {
        let filter = EnvFilter::try_from_default_env()
            .or_else(|_| EnvFilter::try_new(level))
            .unwrap_or_else(|_| EnvFilter::new("info"));
        let builder = tracing_subscriber::fmt().with_env_filter(filter);
        let result = if json {
            builder
                .json()
                .with_current_span(false)
                .with_span_list(false)
                .try_init()
        } else {
            builder.try_init()
        };
        if let Err(err) = result {
            failed = Some(err.to_string());
        }
    });
    match failed {
        Some(detail) => Err(EasyRemoteError::new(
            ErrorCode::InternalError,
            "logging already initialised",
        )
        .with_detail(detail)),
        None => Ok(()),
    }
}

/// Initialise with an explicit writer; used by tests to capture output.
pub fn init_for_tests() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new("er=debug"))
        .with_test_writer()
        .try_init();
}

/// Redact a secret for logs: keeps a short prefix so operators can correlate
/// entries without exposing the value.
pub fn redact(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    match chars.len() {
        0 => "<empty>".to_string(),
        1..=8 => "***".to_string(),
        n => {
            let head: String = chars[..2].iter().collect();
            let tail: String = chars[n - 2..].iter().collect();
            format!("{head}***{tail}(len={n})")
        }
    }
}

/// Redact an optional secret.
pub fn redact_opt(secret: Option<&str>) -> String {
    match secret {
        Some(v) => redact(v),
        None => "<none>".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_hides_body() {
        assert_eq!(redact(""), "<empty>");
        assert_eq!(redact("short"), "***");
        let token = "eyJhbGciOiJIUzI1NiJ9.payload.signature";
        let out = redact(token);
        assert!(out.starts_with("ey"));
        assert!(out.contains("***"));
        assert!(out.ends_with("(len=38)"));
        assert!(!out.contains("payload"));
    }

    #[test]
    fn optional_redaction() {
        assert_eq!(redact_opt(None), "<none>");
        assert_eq!(redact_opt(Some("1234567890")), "12***90(len=10)");
    }
}
