//! Axum handler example — publish an event atomically with a business write.
//!
//! Run against a local Postgres + dispatcher:
//!
//! ```text
//! DATABASE_URL=postgres://outbox:outbox@localhost:5434/outbox_dispatcher \
//!   cargo run --example axum-handler -p outbox-publisher-examples
//! ```
//!
//! Every callback is signed with `SIGNING_KEY_ID`, so the dispatcher always needs a
//! `[signing_keys] "welcome-v1" = { secret_env = "WELCOME_HMAC_SECRET" }` entry.
//! The dispatcher base64-decodes that variable (at least 32 bytes) while the receiver
//! uses `WEBHOOK_HMAC_SECRET` as raw bytes, so derive it with
//! `WELCOME_HMAC_SECRET=$(printf %s "$WEBHOOK_HMAC_SECRET" | base64)`.
//! To deliver to the default `http://localhost:4000/hooks/welcome-email` (served by the
//! `webhook-receiver` example) it also needs `allow_insecure_urls = true` and
//! `allow_private_ip_targets = true`; otherwise set `WEBHOOK_URL` to a public HTTPS endpoint.
//!
//! Then POST a registration request:
//!
//! ```text
//! curl -s -X POST http://localhost:3000/users/register \
//!   -H 'Content-Type: application/json' \
//!   -d '{"email":"alice@example.com"}'
//! ```

use anyhow::{Context, Result};
use axum::{extract::State, http::StatusCode, routing::post, Json, Router};
use outbox_publisher::{CallbackSpec, DomainEvent, EventContext};
use outbox_publisher_sqlx::SqlxPublisher;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

/// Must name a key in the dispatcher's `[signing_keys]`; with the default
/// `allow_unsigned_callbacks = false` an unsigned callback is never delivered.
const SIGNING_KEY_ID: &str = "welcome-v1";

// ── Event definition ──────────────────────────────────────────────────────────

#[derive(DomainEvent, Serialize, Clone)]
#[event(kind = "user.registered@v1", aggregate = "user")]
struct UserRegistered {
    #[event(aggregate_id)]
    user_id: Uuid,
    email: String,
}

// ── Application state ─────────────────────────────────────────────────────────

#[derive(Clone)]
struct AppState {
    pool: PgPool,
    publisher: SqlxPublisher,
    welcome_callback: serde_json::Value,
}

// ── Request / response types ──────────────────────────────────────────────────

#[derive(Deserialize)]
struct RegisterRequest {
    email: String,
}

#[derive(Serialize)]
struct RegisterResponse {
    user_id: Uuid,
}

// ── Handler ───────────────────────────────────────────────────────────────────

async fn register(
    State(state): State<AppState>,
    Json(req): Json<RegisterRequest>,
) -> Result<Json<RegisterResponse>, StatusCode> {
    use outbox_publisher::Publisher as _;

    let user_id = Uuid::new_v4();

    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let event = UserRegistered {
        user_id,
        email: req.email.clone(),
    };

    let ctx = EventContext::default()
        .for_actor(user_id)
        .with_callbacks(vec![state.welcome_callback.clone()]);

    state
        .publisher
        .append(&mut tx, &event, &ctx)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "failed to append event");
            StatusCode::INTERNAL_SERVER_ERROR
        })?;

    tx.commit()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    tracing::info!(user_id = %user_id, email = %req.email, "user registered");

    Ok(Json(RegisterResponse { user_id }))
}

// ── Main ──────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let database_url =
        std::env::var("DATABASE_URL").context("DATABASE_URL environment variable required")?;

    let webhook_url = std::env::var("WEBHOOK_URL")
        .unwrap_or_else(|_| "http://localhost:4000/hooks/welcome-email".to_owned());

    let pool = PgPool::connect(&database_url)
        .await
        .context("failed to connect to Postgres")?;

    let welcome_callback = CallbackSpec::http(webhook_url)
        .name("welcome_email")
        .signing_key(SIGNING_KEY_ID)
        .build()
        .context("WEBHOOK_URL does not form a valid dispatcher callback")?;

    let state = AppState {
        pool,
        publisher: SqlxPublisher::new(),
        welcome_callback,
    };

    let app = Router::new()
        .route("/users/register", post(register))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000")
        .await
        .context("failed to bind listener")?;

    tracing::info!("listening on http://0.0.0.0:3000");
    axum::serve(listener, app).await.context("server error")?;

    Ok(())
}
