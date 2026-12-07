use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Map, Value};

use crate::error::CallbackError;

/// Dispatcher ceiling for per-callback `max_attempts`.
pub const MAX_ATTEMPTS_LIMIT: u32 = 50;
/// Dispatcher ceiling for per-callback `timeout_seconds`.
pub const MAX_TIMEOUT_SECONDS: u64 = 300;
/// Dispatcher ceiling for each `backoff_seconds` element and for `external_completion_timeout_seconds`.
pub const MAX_BACKOFF_ELEMENT_SECONDS: u64 = 7 * 86_400;
/// Dispatcher ceiling for per-callback `max_completion_cycles`.
pub const MAX_COMPLETION_CYCLES_LIMIT: u32 = 1_000;

const RESERVED_HEADERS: &[&str] = &[
    "authorization",
    "cookie",
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "upgrade",
    "expect",
    "te",
    "trailer",
    "proxy-authorization",
];

/// Typed builder for one dispatcher callback (webhook target).
///
/// [`CallbackSpec::build`] validates the spec against the structural rules the
/// outbox-dispatcher applies at schedule time (name pattern, http/https URL,
/// numeric bounds, header rules) and returns the JSON object stored in the
/// `callbacks` column. Rules that depend on the dispatcher's configuration
/// (HTTPS-only, private-address targets, required signing key, defaults) are
/// not checked here.
///
/// # Example
///
/// ```
/// use outbox_publisher::CallbackSpec;
///
/// let callback = CallbackSpec::http("https://app.example.com/hooks/notify")
///     .name("notify")
///     .signing_key("notify-v1")
///     .max_attempts(6)
///     .backoff_seconds(vec![30, 120, 600])
///     .build()?;
///
/// assert_eq!(callback["name"], "notify");
/// assert_eq!(callback["signing_key_id"], "notify-v1");
/// # Ok::<(), outbox_publisher::CallbackError>(())
/// ```
#[derive(Debug, Clone)]
pub struct CallbackSpec {
    name: Option<String>,
    url: String,
    signing_key_id: Option<String>,
    headers: BTreeMap<String, String>,
    max_attempts: Option<u32>,
    backoff_seconds: Option<Vec<u64>>,
    timeout_seconds: Option<u64>,
    external_completion_timeout_seconds: Option<u64>,
    max_completion_cycles: Option<u32>,
}

impl CallbackSpec {
    /// Start a spec for an HTTP(S) webhook target.
    pub fn http(url: impl Into<String>) -> Self {
        Self {
            name: None,
            url: url.into(),
            signing_key_id: None,
            headers: BTreeMap::new(),
            max_attempts: None,
            backoff_seconds: None,
            timeout_seconds: None,
            external_completion_timeout_seconds: None,
            max_completion_cycles: None,
        }
    }

    /// Callback name; required. Must match `^[a-z][a-z0-9_]{2,63}$` and be unique within an event.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Id of the dispatcher signing key (`signing_key_id`) used to sign deliveries.
    pub fn signing_key(mut self, key_id: impl Into<String>) -> Self {
        self.signing_key_id = Some(key_id.into());
        self
    }

    /// Add a custom request header. Reserved headers (`Authorization`, `Content-Type`,
    /// `X-Outbox-*`, ...) are rejected by [`CallbackSpec::build`].
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    /// Maximum delivery attempts (1..=50).
    pub fn max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = Some(attempts);
        self
    }

    /// Wait (seconds) between successive retries. Must be non-empty; each element 1..=604800.
    pub fn backoff_seconds(mut self, backoff: Vec<u64>) -> Self {
        self.backoff_seconds = Some(backoff);
        self
    }

    /// Per-request HTTP timeout in seconds (1..=300).
    pub fn timeout_seconds(mut self, seconds: u64) -> Self {
        self.timeout_seconds = Some(seconds);
        self
    }

    /// Switch to `mode = "external"`: the receiver completes the delivery later and the
    /// dispatcher redelivers if that does not happen within `timeout_seconds` (1..=604800).
    pub fn external_completion(mut self, timeout_seconds: u64) -> Self {
        self.external_completion_timeout_seconds = Some(timeout_seconds);
        self
    }

    /// Maximum redeliveries in external mode (1..=1000).
    pub fn max_completion_cycles(mut self, cycles: u32) -> Self {
        self.max_completion_cycles = Some(cycles);
        self
    }

    /// Validate the spec and produce the callback JSON object.
    ///
    /// # Errors
    ///
    /// Returns a [`CallbackError`] naming the first rule that was violated.
    pub fn build(&self) -> Result<Value, CallbackError> {
        let name = self.name.as_deref().ok_or(CallbackError::MissingName)?;
        if !is_valid_name(name) {
            return Err(CallbackError::InvalidName(name.to_owned()));
        }
        validate_url(&self.url)?;

        let mut obj = Map::new();
        obj.insert("name".into(), json!(name));
        obj.insert("url".into(), json!(self.url));

        if let Some(key) = &self.signing_key_id {
            obj.insert("signing_key_id".into(), json!(key));
        }
        if let Some(n) = self.max_attempts {
            if !(1..=MAX_ATTEMPTS_LIMIT).contains(&n) {
                return Err(CallbackError::MaxAttemptsOutOfRange(n));
            }
            obj.insert("max_attempts".into(), json!(n));
        }
        if let Some(backoff) = &self.backoff_seconds {
            if backoff.is_empty() {
                return Err(CallbackError::BackoffEmpty);
            }
            if let Some(&bad) = backoff
                .iter()
                .find(|&&s| !(1..=MAX_BACKOFF_ELEMENT_SECONDS).contains(&s))
            {
                return Err(CallbackError::BackoffElementOutOfRange(bad));
            }
            obj.insert("backoff_seconds".into(), json!(backoff));
        }
        if let Some(s) = self.timeout_seconds {
            if !(1..=MAX_TIMEOUT_SECONDS).contains(&s) {
                return Err(CallbackError::TimeoutOutOfRange(s));
            }
            obj.insert("timeout_seconds".into(), json!(s));
        }
        if let Some(s) = self.external_completion_timeout_seconds {
            if !(1..=MAX_BACKOFF_ELEMENT_SECONDS).contains(&s) {
                return Err(CallbackError::ExternalTimeoutOutOfRange(s));
            }
            obj.insert("mode".into(), json!("external"));
            obj.insert("external_completion_timeout_seconds".into(), json!(s));
        }
        if let Some(n) = self.max_completion_cycles {
            if !(1..=MAX_COMPLETION_CYCLES_LIMIT).contains(&n) {
                return Err(CallbackError::MaxCompletionCyclesOutOfRange(n));
            }
            obj.insert("max_completion_cycles".into(), json!(n));
        }
        if !self.headers.is_empty() {
            let mut headers = Map::new();
            let mut seen = HashSet::new();
            for (k, v) in &self.headers {
                validate_header(k, v)?;
                if !seen.insert(k.to_ascii_lowercase()) {
                    return Err(CallbackError::InvalidHeader {
                        name: k.clone(),
                        reason: "duplicate name",
                    });
                }
                headers.insert(k.clone(), json!(v));
            }
            obj.insert("headers".into(), Value::Object(headers));
        }

        Ok(Value::Object(obj))
    }
}

fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    (3..=64).contains(&name.len())
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn validate_url(url: &str) -> Result<(), CallbackError> {
    let bad = || CallbackError::InvalidUrl;
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or_else(bad)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || authority.starts_with(':')
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(bad());
    }
    let parsed = url::Url::parse(url).map_err(|_| bad())?;
    if parsed.host().is_none() || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(bad());
    }
    Ok(())
}

fn validate_header(name: &str, value: &str) -> Result<(), CallbackError> {
    let reject = |reason| CallbackError::InvalidHeader {
        name: name.to_owned(),
        reason,
    };
    let name_ok = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    if !name_ok {
        return Err(reject("invalid name"));
    }
    let lower = name.to_ascii_lowercase();
    if RESERVED_HEADERS.contains(&lower.as_str()) || lower.starts_with("x-outbox-") {
        return Err(reject("reserved name"));
    }
    if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b >= 0x7f) {
        return Err(reject("invalid value"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> CallbackSpec {
        CallbackSpec::http("https://app.example.com/hook").name("notify")
    }

    #[test]
    fn builds_minimal() {
        let v = spec().build().unwrap();
        assert_eq!(
            v,
            json!({"name": "notify", "url": "https://app.example.com/hook"})
        );
    }

    #[test]
    fn builds_full() {
        let v = spec()
            .signing_key("notify-v1")
            .max_attempts(6)
            .backoff_seconds(vec![30, 120])
            .timeout_seconds(20)
            .header("X-Tenant", "a")
            .build()
            .unwrap();
        assert_eq!(v["signing_key_id"], "notify-v1");
        assert_eq!(v["max_attempts"], 6);
        assert_eq!(v["backoff_seconds"], json!([30, 120]));
        assert_eq!(v["timeout_seconds"], 20);
        assert_eq!(v["headers"], json!({"X-Tenant": "a"}));
        assert!(v.get("mode").is_none());
    }

    #[test]
    fn external_mode() {
        let v = spec()
            .external_completion(3600)
            .max_completion_cycles(5)
            .build()
            .unwrap();
        assert_eq!(v["mode"], "external");
        assert_eq!(v["external_completion_timeout_seconds"], 3600);
        assert_eq!(v["max_completion_cycles"], 5);
    }

    #[test]
    fn http_scheme_is_accepted() {
        assert!(CallbackSpec::http("http://localhost:8080/h")
            .name("local")
            .build()
            .is_ok());
    }

    #[test]
    fn missing_and_invalid_name() {
        let e = CallbackSpec::http("https://a.example/h")
            .build()
            .unwrap_err();
        assert!(matches!(e, CallbackError::MissingName));
        for n in ["ab", "Notify", "1abc", "has-dash", &"a".repeat(65)] {
            let e = CallbackSpec::http("https://a.example/h")
                .name(n)
                .build()
                .unwrap_err();
            assert!(matches!(e, CallbackError::InvalidName(_)), "{n}");
        }
    }

    #[test]
    fn invalid_urls() {
        for u in [
            "ftp://a.example/h",
            "a.example/h",
            "https://",
            "https:///path",
            "https://user:pw@a.example/h",
            "https://a.example/h h",
            "https://a.example:99999/h",
            "https://a.example:abc/h",
            "https://256.1.1.1/h",
            "https://[::1/h",
            "https://a<b.example/h",
            "",
        ] {
            let e = CallbackSpec::http(u).name("notify").build().unwrap_err();
            assert!(matches!(e, CallbackError::InvalidUrl), "{u}");
        }
    }

    #[test]
    fn invalid_url_never_carries_the_input() {
        for (u, secret) in [
            ("https://svc:s3cr3t-token@hooks.example.com/x", "s3cr3t"),
            ("https://svc:abc/def+tok@hooks.example.com/x\n", "abc/def"),
            ("ftp://svc:abc/def@h", "abc/def"),
            ("https:/svc:tok@h/x", "tok"),
            ("svc:tok@h/x", "tok"),
            (
                "https:/svc:tok@hooks.example.com/x?next=https://app.example.com",
                "tok",
            ),
            ("svc:tok@h/cb?u=https://a@b", "tok"),
        ] {
            let e = CallbackSpec::http(u).name("notify").build().unwrap_err();
            assert!(matches!(e, CallbackError::InvalidUrl), "{u:?}");
            assert!(!e.to_string().contains(secret), "{u:?}: {e}");
            assert!(!format!("{e:?}").contains(secret), "{u:?}: {e:?}");
        }
    }

    #[test]
    fn validate_url_rejects_port_only_control_and_empty_authority() {
        for u in [
            "https://:8080/h",
            "http://:80",
            "https://a.example/h\u{7f}",
            "https://a.example/\u{0}h",
            "https://?q=1",
            "https://#frag",
        ] {
            let e = CallbackSpec::http(u).name("notify").build().unwrap_err();
            assert!(matches!(e, CallbackError::InvalidUrl), "{u:?}");
        }
    }

    #[test]
    fn validate_url_accepts_uppercase_scheme_port_and_query() {
        for u in [
            "HTTPS://App.Example.com/Hook",
            "Http://localhost:8080",
            "https://a.example:8443/h?x=1#f",
            "https://a.example?x=1",
        ] {
            let v = CallbackSpec::http(u)
                .name("notify")
                .build()
                .unwrap_or_else(|e| panic!("{u:?}: {e}"));
            assert_eq!(v["url"], u, "url must be stored verbatim");
        }
    }

    #[test]
    fn is_valid_name_accepts_boundaries_digits_and_underscore() {
        let max = format!("a{}", "b_9".repeat(21));
        assert_eq!(max.len(), 64);
        for n in ["abc", "a_1", "notify_v2", "a__", &"z".repeat(64), &max] {
            let v = CallbackSpec::http("https://a.example/h")
                .name(n)
                .build()
                .unwrap_or_else(|e| panic!("{n}: {e}"));
            assert_eq!(v["name"], n);
        }
    }

    #[test]
    fn is_valid_name_rejects_non_ascii_and_leading_underscore() {
        for n in ["_abc", "caf\u{e9}", "notif\u{fd}", "abc "] {
            let e = CallbackSpec::http("https://a.example/h")
                .name(n)
                .build()
                .unwrap_err();
            assert!(
                matches!(e, CallbackError::InvalidName(ref s) if s == n),
                "{n:?}"
            );
        }
    }

    #[test]
    fn max_attempts_bounds() {
        for n in [0, 51] {
            let e = spec().max_attempts(n).build().unwrap_err();
            assert!(matches!(e, CallbackError::MaxAttemptsOutOfRange(x) if x == n));
        }
        assert!(spec().max_attempts(1).build().is_ok());
        assert!(spec().max_attempts(50).build().is_ok());
    }

    #[test]
    fn backoff_rules() {
        let e = spec().backoff_seconds(vec![]).build().unwrap_err();
        assert!(matches!(e, CallbackError::BackoffEmpty));
        let e = spec().backoff_seconds(vec![5, 0]).build().unwrap_err();
        assert!(matches!(e, CallbackError::BackoffElementOutOfRange(0)));
        let e = spec()
            .backoff_seconds(vec![MAX_BACKOFF_ELEMENT_SECONDS + 1])
            .build()
            .unwrap_err();
        assert!(matches!(e, CallbackError::BackoffElementOutOfRange(_)));
    }

    #[test]
    fn timeout_and_cycles_bounds() {
        assert!(matches!(
            spec().timeout_seconds(0).build().unwrap_err(),
            CallbackError::TimeoutOutOfRange(0)
        ));
        assert!(matches!(
            spec().timeout_seconds(301).build().unwrap_err(),
            CallbackError::TimeoutOutOfRange(301)
        ));
        assert!(matches!(
            spec().external_completion(0).build().unwrap_err(),
            CallbackError::ExternalTimeoutOutOfRange(0)
        ));
        assert!(matches!(
            spec().max_completion_cycles(1001).build().unwrap_err(),
            CallbackError::MaxCompletionCyclesOutOfRange(1001)
        ));
    }

    #[test]
    fn build_rejects_external_timeout_above_max_and_zero_cycles() {
        let over = MAX_BACKOFF_ELEMENT_SECONDS + 1;
        assert!(matches!(
            spec().external_completion(over).build().unwrap_err(),
            CallbackError::ExternalTimeoutOutOfRange(s) if s == over
        ));
        assert!(matches!(
            spec().max_completion_cycles(0).build().unwrap_err(),
            CallbackError::MaxCompletionCyclesOutOfRange(0)
        ));
    }

    #[test]
    fn build_numeric_bounds_are_inclusive() {
        let v = spec()
            .timeout_seconds(MAX_TIMEOUT_SECONDS)
            .external_completion(MAX_BACKOFF_ELEMENT_SECONDS)
            .max_completion_cycles(MAX_COMPLETION_CYCLES_LIMIT)
            .backoff_seconds(vec![1, MAX_BACKOFF_ELEMENT_SECONDS])
            .build()
            .unwrap();
        assert_eq!(v["timeout_seconds"], MAX_TIMEOUT_SECONDS);
        assert_eq!(
            v["external_completion_timeout_seconds"],
            MAX_BACKOFF_ELEMENT_SECONDS
        );
        assert_eq!(v["max_completion_cycles"], MAX_COMPLETION_CYCLES_LIMIT);
        assert_eq!(
            v["backoff_seconds"],
            json!([1, MAX_BACKOFF_ELEMENT_SECONDS])
        );

        let v = spec()
            .timeout_seconds(1)
            .external_completion(1)
            .max_completion_cycles(1)
            .build()
            .unwrap();
        assert_eq!(v["timeout_seconds"], 1);
        assert_eq!(v["external_completion_timeout_seconds"], 1);
        assert_eq!(v["max_completion_cycles"], 1);
    }

    #[test]
    fn validate_header_rejects_del_and_non_ascii_values() {
        for v in ["a\u{7f}b", "caf\u{e9}", "\u{1F600}"] {
            let e = spec().header("X-Tenant", v).build().unwrap_err();
            assert!(
                matches!(
                    e,
                    CallbackError::InvalidHeader { ref name, reason: "invalid value" }
                        if name == "X-Tenant"
                ),
                "{v:?}"
            );
        }
    }

    #[test]
    fn validate_header_rejects_lowercase_reserved_and_non_ascii_names() {
        for (k, why) in [
            ("content-type", "reserved name"),
            ("HOST", "reserved name"),
            ("x-outbox-signature", "reserved name"),
            ("X-Ten\u{e4}nt", "invalid name"),
        ] {
            let e = spec().header(k, "x").build().unwrap_err();
            assert!(
                matches!(
                    e,
                    CallbackError::InvalidHeader { ref name, reason } if name == k && reason == why
                ),
                "{k:?}"
            );
        }
    }

    #[test]
    fn validate_header_accepts_tab_value_and_tchar_names() {
        let v = spec()
            .header("X-Tenant", "a\tb")
            .header("X-Trace_ID.v1~", "abc 123")
            .build()
            .unwrap();
        assert_eq!(
            v["headers"],
            json!({"X-Tenant": "a\tb", "X-Trace_ID.v1~": "abc 123"})
        );
    }

    #[test]
    fn header_rules() {
        for (k, v) in [
            ("Authorization", "x"),
            ("X-Outbox-Foo", "x"),
            ("bad name", "x"),
            ("", "x"),
            ("X-Ok", "line\r\nbreak"),
        ] {
            let e = spec().header(k, v).build().unwrap_err();
            assert!(matches!(e, CallbackError::InvalidHeader { .. }), "{k}");
        }
        let e = spec()
            .header("X-A", "1")
            .header("x-a", "2")
            .build()
            .unwrap_err();
        assert!(matches!(
            e,
            CallbackError::InvalidHeader {
                reason: "duplicate name",
                ..
            }
        ));
    }
}
