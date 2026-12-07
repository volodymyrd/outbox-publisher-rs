use uuid::Uuid;

use crate::{callback::CallbackSpec, error::CallbackError};

/// Opaque identifier for a published outbox event.
///
/// Returned by [`crate::publisher::Publisher::append`] and useful for logging
/// or chaining `causation_id` on downstream events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EventId(Uuid);

impl EventId {
    /// Return the inner [`Uuid`].
    pub fn into_uuid(self) -> Uuid {
        self.0
    }
}

impl From<Uuid> for EventId {
    fn from(id: Uuid) -> Self {
        Self(id)
    }
}

impl From<EventId> for Uuid {
    fn from(id: EventId) -> Self {
        id.0
    }
}

impl std::fmt::Display for EventId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Request-level metadata carried into the outbox row alongside the event payload.
///
/// Build with the fluent builder methods; `EventContext::default()` produces an
/// instance with all optional fields set to `None`, `metadata` set to `{}`, and
/// `callbacks` set to an empty array.
///
/// **Note:** at least one callback is required. Publishers (including
/// `SqlxPublisher`) return [`crate::error::PublishError::MissingCallbacks`]
/// up front if `callbacks` is empty — the call never reaches the database.
/// Add callbacks with [`EventContext::with_callback`] (validated via
/// [`CallbackSpec`]) before passing the context to a publisher;
/// [`EventContext::with_callbacks`] is the unvalidated raw-JSON escape hatch
/// and **replaces** every callback added so far, so call it before any
/// `with_callback`.
///
/// # Example
///
/// ```
/// use outbox_publisher::{CallbackSpec, EventContext};
/// use serde_json::Map;
/// use uuid::Uuid;
///
/// let mut metadata = Map::new();
/// metadata.insert("source".into(), "signup-form".into());
///
/// let ctx = EventContext::default()
///     .for_actor(Uuid::new_v4())
///     .with_correlation(Uuid::new_v4())
///     .with_metadata(metadata)
///     .with_callback(CallbackSpec::http("https://example.com/hook").name("welcome_email"))?;
/// assert!(ctx.actor_id().is_some());
/// assert!(ctx.correlation_id().is_some());
/// assert!(ctx.causation_id().is_none());
/// assert_eq!(ctx.metadata().get("source").and_then(|v| v.as_str()), Some("signup-form"));
/// assert_eq!(ctx.callbacks().len(), 1);
/// # Ok::<(), outbox_publisher::CallbackError>(())
/// ```
#[derive(Debug, Clone, Default)]
pub struct EventContext {
    /// The authenticated user or service that triggered the event.
    actor_id: Option<Uuid>,
    /// Groups related events that belong to the same logical request / saga.
    correlation_id: Option<Uuid>,
    /// The event or command that directly caused this event.
    causation_id: Option<Uuid>,
    /// Arbitrary structured metadata forwarded verbatim into the outbox row.
    metadata: serde_json::Map<String, serde_json::Value>,
    /// Delivery targets for this event (e.g. webhook URLs). At least one entry
    /// is required; publishers return [`crate::error::PublishError::MissingCallbacks`]
    /// if this is empty.
    callbacks: Vec<serde_json::Value>,
}

impl EventContext {
    /// The authenticated user or service that triggered the event.
    pub fn actor_id(&self) -> Option<Uuid> {
        self.actor_id
    }

    /// Groups related events that belong to the same logical request / saga.
    pub fn correlation_id(&self) -> Option<Uuid> {
        self.correlation_id
    }

    /// The event or command that directly caused this event.
    pub fn causation_id(&self) -> Option<Uuid> {
        self.causation_id
    }

    /// Arbitrary structured metadata forwarded verbatim into the outbox row.
    ///
    /// Always a JSON object — `Default` produces `{}` and `with_metadata` only
    /// accepts a `Map`, so callers can rely on this without re-checking.
    pub fn metadata(&self) -> &serde_json::Map<String, serde_json::Value> {
        &self.metadata
    }

    /// Set the actor (caller identity) for this event.
    pub fn for_actor(mut self, actor_id: Uuid) -> Self {
        self.actor_id = Some(actor_id);
        self
    }

    /// Set the correlation identifier.
    pub fn with_correlation(mut self, correlation_id: Uuid) -> Self {
        self.correlation_id = Some(correlation_id);
        self
    }

    /// Set the causation identifier.
    pub fn with_causation(mut self, causation_id: Uuid) -> Self {
        self.causation_id = Some(causation_id);
        self
    }

    /// Replace the metadata with a JSON object.
    ///
    /// The `metadata` column in `outbox_events` is `JSONB`. Accepting only an
    /// object map (rather than an arbitrary `serde_json::Value`) ensures the
    /// stored value is always a JSON object, which is what the dispatcher's
    /// webhook envelope expects.
    pub fn with_metadata(mut self, metadata: serde_json::Map<String, serde_json::Value>) -> Self {
        self.metadata = metadata;
        self
    }

    /// Delivery targets for this event.
    ///
    /// Each entry is a JSON object describing a webhook target (at minimum
    /// `"name"` and `"url"` fields). Publishers require at least one entry
    /// and return [`crate::error::PublishError::MissingCallbacks`] otherwise.
    pub fn callbacks(&self) -> &[serde_json::Value] {
        &self.callbacks
    }

    /// Set the delivery targets for this event.
    pub fn with_callbacks(mut self, callbacks: Vec<serde_json::Value>) -> Self {
        self.callbacks = callbacks;
        self
    }

    /// Append a validated [`CallbackSpec`] to the delivery targets.
    ///
    /// # Errors
    ///
    /// Returns the [`CallbackError`] from [`CallbackSpec::build`] if the spec is invalid,
    /// or [`CallbackError::DuplicateName`] if a callback with the same name was already added.
    ///
    /// ```
    /// use outbox_publisher::{CallbackSpec, EventContext};
    ///
    /// let ctx = EventContext::default().with_callback(
    ///     CallbackSpec::http("https://app.example.com/hook").name("notify").signing_key("notify-v1"),
    /// )?;
    /// assert_eq!(ctx.callbacks().len(), 1);
    /// # Ok::<(), outbox_publisher::CallbackError>(())
    /// ```
    pub fn with_callback(mut self, spec: CallbackSpec) -> Result<Self, CallbackError> {
        let callback = spec.build()?;
        fn name_of(v: &serde_json::Value) -> Option<&str> {
            v.get("name").and_then(serde_json::Value::as_str)
        }
        if let Some(name) = name_of(&callback) {
            if self.callbacks.iter().any(|c| name_of(c) == Some(name)) {
                return Err(CallbackError::DuplicateName(name.to_owned()));
            }
        }
        self.callbacks.push(callback);
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn event_id_round_trips_uuid() {
        let id = Uuid::new_v4();
        let event_id = EventId::from(id);
        assert_eq!(event_id.into_uuid(), id);
    }

    #[test]
    fn event_id_display_matches_uuid() {
        let id = Uuid::new_v4();
        let event_id = EventId::from(id);
        assert_eq!(event_id.to_string(), id.to_string());
    }

    #[test]
    fn event_context_default_has_empty_metadata() {
        let ctx = EventContext::default();
        assert!(ctx.actor_id().is_none());
        assert!(ctx.correlation_id().is_none());
        assert!(ctx.causation_id().is_none());
        assert_eq!(ctx.metadata(), &serde_json::Map::new());
    }

    #[test]
    fn event_context_for_actor() {
        let actor = Uuid::new_v4();
        let ctx = EventContext::default().for_actor(actor);
        assert_eq!(ctx.actor_id(), Some(actor));
    }

    #[test]
    fn event_context_with_correlation() {
        let corr = Uuid::new_v4();
        let ctx = EventContext::default().with_correlation(corr);
        assert_eq!(ctx.correlation_id(), Some(corr));
    }

    #[test]
    fn event_context_with_causation() {
        let cause = Uuid::new_v4();
        let ctx = EventContext::default().with_causation(cause);
        assert_eq!(ctx.causation_id(), Some(cause));
    }

    #[test]
    fn event_context_with_metadata() {
        let map = json!({"key": "value"}).as_object().unwrap().clone();
        let ctx = EventContext::default().with_metadata(map.clone());
        assert_eq!(ctx.metadata(), &map);
    }

    #[test]
    fn event_context_default_has_empty_callbacks() {
        let ctx = EventContext::default();
        assert!(ctx.callbacks().is_empty());
    }

    #[test]
    fn event_context_with_callbacks() {
        let cb = json!({"name": "notify", "url": "https://example.com/hook"});
        let ctx = EventContext::default().with_callbacks(vec![cb.clone()]);
        assert_eq!(ctx.callbacks(), &[cb]);
    }

    #[test]
    fn event_context_builder_chain() {
        let actor = Uuid::new_v4();
        let corr = Uuid::new_v4();
        let cause = Uuid::new_v4();
        let map = json!({"source": "test"}).as_object().unwrap().clone();
        let cb = json!({"name": "notify", "url": "https://example.com/hook"});

        let ctx = EventContext::default()
            .for_actor(actor)
            .with_correlation(corr)
            .with_causation(cause)
            .with_metadata(map.clone())
            .with_callbacks(vec![cb.clone()]);

        assert_eq!(ctx.actor_id(), Some(actor));
        assert_eq!(ctx.correlation_id(), Some(corr));
        assert_eq!(ctx.causation_id(), Some(cause));
        assert_eq!(ctx.metadata(), &map);
        assert_eq!(ctx.callbacks(), &[cb]);
    }

    #[test]
    fn with_callback_missing_name_propagates_callback_error() {
        let err = EventContext::default()
            .with_callback(CallbackSpec::http("https://example.com/hook"))
            .expect_err("spec without a name must be rejected");
        assert!(matches!(err, CallbackError::MissingName), "got {err:?}");
    }

    #[test]
    fn with_callback_invalid_field_propagates_callback_error() {
        let err = EventContext::default()
            .with_callback(
                CallbackSpec::http("https://example.com/hook")
                    .name("notify")
                    .max_attempts(0),
            )
            .expect_err("max_attempts = 0 must be rejected");
        assert!(
            matches!(err, CallbackError::MaxAttemptsOutOfRange(0)),
            "got {err:?}"
        );
    }

    #[test]
    fn with_callback_rejects_duplicate_names() {
        let ctx = EventContext::default()
            .with_callback(CallbackSpec::http("https://example.com/a").name("notify"))
            .expect("valid spec");
        let err = ctx
            .with_callback(CallbackSpec::http("https://example.com/b").name("notify"))
            .unwrap_err();
        assert!(
            matches!(err, CallbackError::DuplicateName(ref n) if n == "notify"),
            "got {err:?}"
        );
    }

    #[test]
    fn with_callback_appends_after_existing_callbacks_in_order() {
        let raw = json!({"name": "audit", "url": "https://example.com/audit"});
        let ctx = EventContext::default()
            .with_callbacks(vec![raw.clone()])
            .with_callback(
                CallbackSpec::http("https://example.com/hook")
                    .name("notify")
                    .signing_key("notify-v1"),
            )
            .expect("valid spec")
            .with_callback(CallbackSpec::http("https://example.com/email").name("welcome_email"))
            .expect("valid spec");

        assert_eq!(
            ctx.callbacks(),
            &[
                raw,
                json!({
                    "name": "notify",
                    "url": "https://example.com/hook",
                    "signing_key_id": "notify-v1",
                }),
                json!({"name": "welcome_email", "url": "https://example.com/email"}),
            ]
        );
    }
}
