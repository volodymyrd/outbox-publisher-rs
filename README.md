# outbox-publisher-rs

Write domain events to a Postgres outbox table atomically with your business writes,
and verify HMAC-signed webhooks delivered by
[outbox-dispatcher](https://github.com/volodymyrd/outbox-dispatcher).

## Quick start

Add to `Cargo.toml`:

```toml
outbox-publisher = { version = "0.2", features = ["derive", "axum"] }
outbox-publisher-sqlx = { version = "0.2" }
```

### 1 — Define a typed event

```rust
use outbox_publisher::DomainEvent;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(DomainEvent, Serialize, Deserialize, Clone)]
#[event(kind = "user.registered@v1", aggregate = "user")]
pub struct UserRegistered {
    #[event(aggregate_id)]
    pub user_id: Uuid,
    pub email: String,
}
```

### 2 — Publish inside your transaction

```rust
use outbox_publisher::{CallbackSpec, EventContext, Publisher as _};
use outbox_publisher_sqlx::SqlxPublisher;

let publisher = SqlxPublisher::new();
let mut tx = pool.begin().await?;

let event = UserRegistered { user_id: Uuid::new_v4(), email: "alice@example.com".into() };
let ctx = EventContext::default()
    .for_actor(event.user_id)
    .with_callback(
        CallbackSpec::http("https://your-app.example.com/hooks/welcome-email")
            .name("welcome_email")
            .signing_key("welcome-v1"),
    )?;

publisher.append(&mut tx, &event, &ctx).await?;
tx.commit().await?;   // event and business writes commit together
```

#### Typed callbacks

`CallbackSpec` builds the callback JSON and checks it against the dispatcher's rules
(name pattern, http/https URL, attempt/backoff/timeout bounds, reserved headers, unique
names per event), so you never hand-write it:

```rust
use outbox_publisher::{CallbackSpec, EventContext};

let ctx = EventContext::default().with_callback(
    CallbackSpec::http("https://your-app.example.com/hooks/notify")
        .name("notify")
        .signing_key("notify-v1")
        .max_attempts(6)
        .backoff_seconds(vec![30, 120, 600, 3600, 21600, 86400]),
)?; // CallbackError on an invalid spec
```

#### Idempotent periodic events

`append_with_id_if_absent` takes a deterministic id and silently skips an existing one
(`ON CONFLICT (event_id) DO NOTHING`). It returns `true` when a row was inserted. Under
READ COMMITTED (the Postgres default) a duplicate never aborts your transaction; under
REPEATABLE READ / SERIALIZABLE a duplicate committed concurrently surfaces as a
serialization failure (`PublishError::Database`, SQLSTATE 40001): roll back and retry.

```rust
let id = EventId::from(Uuid::new_v5(&NAMESPACE, b"daily-digest:2026-12-06"));
let inserted = publisher.append_with_id_if_absent(&mut tx, id, &event, &ctx).await?;
```

### 3 — Receive the webhook (Axum)

```rust
use axum::{Router, http::StatusCode, routing::post};
use outbox_publisher::{WebhookVerifier, OutboxWebhook};

async fn handle(OutboxWebhook(env): OutboxWebhook<UserRegistered>) -> StatusCode {
    println!("welcome email for {}", env.payload.email);
    StatusCode::OK
}

let verifier = WebhookVerifier::new(std::env::var("WEBHOOK_SECRET").unwrap());
let app = Router::new()
    .route("/hooks/welcome-email", post(handle))
    .with_state(/* AppState containing verifier */);
```

## Examples

Runnable examples are in the [`examples/`](examples/) directory:

| Example | Description |
|---|---|
| `axum-handler` | Register endpoint that publishes a `UserRegistered` event |
| `webhook-receiver` | Axum server that verifies and handles incoming webhooks |
| `batch-emit` | Publish multiple events in a single round-trip with `append_batch` |

Run with:

```bash
DATABASE_URL=postgres://outbox:outbox@localhost:5434/outbox_dispatcher \
  cargo run --example axum-handler -p outbox-publisher-examples
```

## Features

| Feature | Enables |
|---|---|
| `derive` | `#[derive(DomainEvent)]` proc-macro |
| `axum` | `OutboxWebhook<E>` extractor and `WebhookRejection` |

## Contract

The publisher writes to `outbox_events` but never owns the schema. The
[dispatcher migration][migration] is the single source of truth for the table
shape and the HMAC webhook envelope; this crate ports the signing format
verbatim. See the dispatcher repository for the full design document.

[migration]: https://github.com/volodymyrd/outbox-dispatcher/blob/main/migrations/0001_initial_schema.sql

## License

Licensed under either of [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT) at your option.
