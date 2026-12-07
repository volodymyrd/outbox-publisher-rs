/// Errors that can occur when publishing events to the outbox.
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    /// The caller-supplied `event_id` already exists in the outbox.
    #[error("duplicate event id")]
    DuplicateEventId,
    /// `EventContext::callbacks` was empty; the schema requires at least one entry.
    #[error("event context has no callbacks")]
    MissingCallbacks,
    /// A database-level error occurred while inserting the outbox row.
    #[error("database error")]
    Database(#[source] Box<dyn std::error::Error + Send + Sync>),
    /// The event payload could not be serialized to JSON.
    #[error("payload serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// A [`crate::CallbackSpec`] violates a rule the dispatcher enforces on callbacks.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CallbackError {
    /// No `name` was set.
    #[error("callback name is required")]
    MissingName,
    /// The name does not match `^[a-z][a-z0-9_]{2,63}$`.
    #[error("invalid callback name {0:?}: must match ^[a-z][a-z0-9_]{{2,63}}$")]
    InvalidName(String),
    /// A callback with this name was already added to the event.
    #[error("duplicate callback name {0:?}: names must be unique within an event")]
    DuplicateName(String),
    /// The URL is not a well-formed `http://` / `https://` URL without userinfo.
    ///
    /// The rejected URL is deliberately not carried: it may contain credentials.
    #[error("invalid callback url: must be a well-formed http(s) URL (valid host and port, no whitespace or control characters) without userinfo")]
    InvalidUrl,
    /// `max_attempts` is outside `1..=`[`MAX_ATTEMPTS_LIMIT`](crate::callback::MAX_ATTEMPTS_LIMIT).
    #[error(
        "max_attempts must be between 1 and {max}; got {0}",
        max = crate::callback::MAX_ATTEMPTS_LIMIT
    )]
    MaxAttemptsOutOfRange(u32),
    /// `backoff_seconds` was set but empty.
    #[error("backoff_seconds must not be empty")]
    BackoffEmpty,
    /// A `backoff_seconds` element is outside `1..=`[`MAX_BACKOFF_ELEMENT_SECONDS`](crate::callback::MAX_BACKOFF_ELEMENT_SECONDS).
    #[error(
        "backoff_seconds elements must be between 1 and {max}; got {0}",
        max = crate::callback::MAX_BACKOFF_ELEMENT_SECONDS
    )]
    BackoffElementOutOfRange(u64),
    /// `timeout_seconds` is outside `1..=`[`MAX_TIMEOUT_SECONDS`](crate::callback::MAX_TIMEOUT_SECONDS).
    #[error(
        "timeout_seconds must be between 1 and {max}; got {0}",
        max = crate::callback::MAX_TIMEOUT_SECONDS
    )]
    TimeoutOutOfRange(u64),
    /// `external_completion_timeout_seconds` is outside `1..=`[`MAX_BACKOFF_ELEMENT_SECONDS`](crate::callback::MAX_BACKOFF_ELEMENT_SECONDS).
    #[error(
        "external completion timeout must be between 1 and {max} seconds; got {0}",
        max = crate::callback::MAX_BACKOFF_ELEMENT_SECONDS
    )]
    ExternalTimeoutOutOfRange(u64),
    /// `max_completion_cycles` is outside `1..=`[`MAX_COMPLETION_CYCLES_LIMIT`](crate::callback::MAX_COMPLETION_CYCLES_LIMIT).
    #[error(
        "max_completion_cycles must be between 1 and {max}; got {0}",
        max = crate::callback::MAX_COMPLETION_CYCLES_LIMIT
    )]
    MaxCompletionCyclesOutOfRange(u32),
    /// A custom header name or value is invalid, reserved, or duplicated.
    #[error("callback header {name:?} rejected: {reason}")]
    InvalidHeader {
        /// The offending header name (the value is never echoed).
        name: String,
        /// Which rule was violated: one of `"invalid name"`, `"reserved name"`,
        /// `"invalid value"` or `"duplicate name"`.
        reason: &'static str,
    },
}

/// Errors that can occur when verifying a dispatcher-signed webhook.
#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    /// The `X-Outbox-Signature` header was absent.
    #[error("missing signature header")]
    MissingHeader,
    /// The header value could not be parsed (missing `t=`, `v1=`, or non-hex digest).
    #[error("malformed signature header")]
    MalformedHeader,
    /// The signed timestamp is outside the configured tolerance window.
    #[error("timestamp outside tolerance")]
    TimestampOutOfTolerance,
    /// The computed HMAC digest does not match the header value.
    #[error("invalid signature")]
    InvalidSignature,
    /// The webhook body could not be deserialized into the expected type.
    #[error("body parse failed: {0}")]
    BodyParse(#[from] serde_json::Error),
    /// The request body could not be read from the underlying transport.
    #[error("request body read failed: {0}")]
    BodyRead(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_error_duplicate_event_id_display() {
        assert_eq!(
            PublishError::DuplicateEventId.to_string(),
            "duplicate event id"
        );
    }

    #[test]
    fn publish_error_missing_callbacks_display() {
        assert_eq!(
            PublishError::MissingCallbacks.to_string(),
            "event context has no callbacks"
        );
    }

    #[test]
    fn publish_error_database_carries_source() {
        use std::error::Error;
        let cause: Box<dyn std::error::Error + Send + Sync> =
            Box::new(std::io::Error::other("connection refused"));
        let err = PublishError::Database(cause);
        assert_eq!(err.to_string(), "database error");
        assert_eq!(err.source().unwrap().to_string(), "connection refused",);
    }

    #[test]
    fn publish_error_serialization_display() {
        let json_err = serde_json::from_str::<serde_json::Value>("bad").unwrap_err();
        let err = PublishError::Serialization(json_err);
        assert!(err.to_string().starts_with("payload serialization failed:"));
    }

    #[test]
    fn callback_error_display_variants() {
        assert_eq!(
            CallbackError::MissingName.to_string(),
            "callback name is required"
        );
        assert_eq!(
            CallbackError::InvalidName("Bad".to_owned()).to_string(),
            "invalid callback name \"Bad\": must match ^[a-z][a-z0-9_]{2,63}$"
        );
        assert_eq!(
            CallbackError::InvalidUrl.to_string(),
            "invalid callback url: must be a well-formed http(s) URL (valid host and port, no whitespace or control characters) without userinfo"
        );
        assert_eq!(
            CallbackError::DuplicateName("notify".to_owned()).to_string(),
            "duplicate callback name \"notify\": names must be unique within an event"
        );
        assert_eq!(
            CallbackError::MaxAttemptsOutOfRange(51).to_string(),
            "max_attempts must be between 1 and 50; got 51"
        );
        assert_eq!(
            CallbackError::BackoffEmpty.to_string(),
            "backoff_seconds must not be empty"
        );
        assert_eq!(
            CallbackError::BackoffElementOutOfRange(0).to_string(),
            "backoff_seconds elements must be between 1 and 604800; got 0"
        );
        assert_eq!(
            CallbackError::TimeoutOutOfRange(301).to_string(),
            "timeout_seconds must be between 1 and 300; got 301"
        );
        assert_eq!(
            CallbackError::ExternalTimeoutOutOfRange(604_801).to_string(),
            "external completion timeout must be between 1 and 604800 seconds; got 604801"
        );
        assert_eq!(
            CallbackError::MaxCompletionCyclesOutOfRange(1001).to_string(),
            "max_completion_cycles must be between 1 and 1000; got 1001"
        );
        assert_eq!(
            CallbackError::InvalidHeader {
                name: "X-Outbox-Signature".to_owned(),
                reason: "reserved name"
            }
            .to_string(),
            "callback header \"X-Outbox-Signature\" rejected: reserved name"
        );
    }

    #[test]
    fn verify_error_display_variants() {
        assert_eq!(
            VerifyError::MissingHeader.to_string(),
            "missing signature header"
        );
        assert_eq!(
            VerifyError::MalformedHeader.to_string(),
            "malformed signature header"
        );
        assert_eq!(
            VerifyError::TimestampOutOfTolerance.to_string(),
            "timestamp outside tolerance"
        );
        assert_eq!(
            VerifyError::InvalidSignature.to_string(),
            "invalid signature"
        );
    }

    #[test]
    fn verify_error_body_parse_display() {
        let json_err = serde_json::from_str::<serde_json::Value>("bad").unwrap_err();
        let err = VerifyError::BodyParse(json_err);
        assert!(err.to_string().starts_with("body parse failed:"));
    }

    #[test]
    fn verify_error_body_read_display() {
        let err = VerifyError::BodyRead("connection reset".to_owned());
        assert_eq!(
            err.to_string(),
            "request body read failed: connection reset"
        );
    }
}
