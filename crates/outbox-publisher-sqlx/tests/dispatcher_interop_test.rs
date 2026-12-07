//! Publisher -> released dispatcher image -> receiver, end to end.
//!
//! Slow (pulls `ghcr.io/volodymyrd/outbox-dispatcher`), so `#[ignore]`d. Run with:
//!
//! ```text
//! cargo test -p outbox-publisher-sqlx --test dispatcher_interop_test -- --ignored
//! ```
//!
//! Postgres and the dispatcher share a Docker network. The application owns the schema
//! (`schema_mode = "external"`) and applies the fixtures in `tests/fixtures/`, so the test
//! also proves the fixtures are a complete schema for the dispatcher. The receiver runs
//! on the host and the dispatcher reaches it through `host.docker.internal`.

use std::time::Duration;

use axum::{extract::FromRef, http::StatusCode, routing::post, Router};
use outbox_publisher::{
    domain_event::DomainEvent, CallbackSpec, EventContext, EventId, OutboxWebhook, Publisher,
    WebhookVerifier,
};
use outbox_publisher_sqlx::SqlxPublisher;
use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgPoolOptions, PgPool};
use testcontainers::{
    core::{Host, WaitFor},
    runners::AsyncRunner,
    ContainerAsync, GenericImage, ImageExt,
};
use testcontainers_modules::postgres::Postgres;
use tokio::{net::TcpListener, sync::mpsc, time::Instant};
use uuid::Uuid;

const DISPATCHER_IMAGE: &str = "ghcr.io/volodymyrd/outbox-dispatcher";
const DISPATCHER_TAG: &str = "1.1.0";
const DEADLINE: Duration = Duration::from_secs(90);
/// Logged on stdout by the dispatcher (1.1.0) right before its poll loop starts.
const DISPATCHER_READY_LINE: &str = "starting scheduler";

/// Raw HMAC secret. The dispatcher reads it base64-encoded from an env var.
const SECRET: &[u8] = b"0123456789abcdef0123456789abcdef";
const SECRET_B64: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";

const SCHEMA_SQL: &str = include_str!("../../../tests/fixtures/0001_initial_schema.sql");
const SCHEMA_INDEX_SQL: &str =
    include_str!("../../../tests/fixtures/0002_events_created_at_index.sql");

const DISPATCHER_CONFIG: &str = r#"
[signing_keys]
"notify-v1" = { secret_env = "NOTIFY_HMAC_SECRET" }
"#;

#[derive(Debug, Serialize, Deserialize)]
struct Ping {
    id: Uuid,
    note: String,
}

impl DomainEvent for Ping {
    fn kind() -> &'static str
    where
        Self: Sized,
    {
        "ping.sent@v1"
    }
    fn aggregate_type() -> &'static str
    where
        Self: Sized,
    {
        "ping"
    }
    fn aggregate_id(&self) -> Uuid {
        self.id
    }
}

#[derive(Debug)]
struct Delivered {
    event_id: Uuid,
    callback_name: String,
    kind: String,
    attempt: i32,
    payload: Ping,
}

#[derive(Clone)]
struct ReceiverState {
    verifier: WebhookVerifier,
    tx: mpsc::UnboundedSender<Delivered>,
}

impl FromRef<ReceiverState> for WebhookVerifier {
    fn from_ref(state: &ReceiverState) -> Self {
        state.verifier.clone()
    }
}

async fn hook(
    axum::extract::State(state): axum::extract::State<ReceiverState>,
    OutboxWebhook(env): OutboxWebhook<Ping>,
) -> StatusCode {
    let _ = state.tx.send(Delivered {
        event_id: env.event_id,
        callback_name: env.callback_name,
        kind: env.kind,
        attempt: env.attempt,
        payload: env.payload,
    });
    StatusCode::OK
}

/// Start the receiver on an ephemeral host port; returns the port and the delivery channel.
async fn start_receiver() -> (u16, mpsc::UnboundedReceiver<Delivered>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let state = ReceiverState {
        verifier: WebhookVerifier::new(SECRET),
        tx,
    };
    let app = Router::new().route("/hook", post(hook)).with_state(state);
    let listener = TcpListener::bind("0.0.0.0:0").await.expect("bind receiver");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve receiver");
    });
    (port, rx)
}

struct Stack {
    pool: PgPool,
    dispatcher: ContainerAsync<GenericImage>,
    _postgres: ContainerAsync<Postgres>,
}

async fn start_stack() -> Stack {
    let network = format!("outbox-interop-{}", Uuid::new_v4().simple());
    let pg_name = format!("pg-{}", Uuid::new_v4().simple());

    let postgres = Postgres::default()
        .with_tag("16-alpine")
        .with_network(network.clone())
        .with_container_name(pg_name.clone())
        .start()
        .await
        .expect("start Postgres");
    let host = postgres.get_host().await.expect("host");
    let port = postgres.get_host_port_ipv4(5432).await.expect("port");
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(30))
        .connect(&format!(
            "postgres://postgres:postgres@{host}:{port}/postgres"
        ))
        .await
        .expect("connect");
    sqlx::raw_sql(SCHEMA_SQL)
        .execute(&pool)
        .await
        .expect("0001");
    sqlx::raw_sql(SCHEMA_INDEX_SQL)
        .execute(&pool)
        .await
        .expect("0002");

    let dispatcher = GenericImage::new(DISPATCHER_IMAGE, DISPATCHER_TAG)
        .with_wait_for(WaitFor::message_on_stdout(DISPATCHER_READY_LINE))
        .with_network(network)
        .with_host("host.docker.internal", Host::HostGateway)
        .with_env_var("APP_ENV", "prod")
        .with_env_var(
            "DATABASE_URL",
            format!("postgres://postgres:postgres@{pg_name}:5432/postgres"),
        )
        .with_env_var("ADMIN_TOKEN", "interop-admin-token")
        .with_env_var("NOTIFY_HMAC_SECRET", SECRET_B64)
        .with_env_var("APP__DATABASE__SCHEMA_MODE", "external")
        .with_env_var("APP__DISPATCH__ALLOW_INSECURE_URLS", "true")
        .with_env_var("APP__DISPATCH__ALLOW_PRIVATE_IP_TARGETS", "true")
        .with_env_var("APP__DISPATCH__POLL_INTERVAL_SECS", "1")
        .with_env_var("APP__DATABASE__MAX_CONNECTIONS", "20")
        .with_copy_to(
            "/app/envs/app_config_prod.toml",
            DISPATCHER_CONFIG.as_bytes().to_vec(),
        )
        .with_startup_timeout(Duration::from_secs(120))
        .start()
        .await
        .expect("start dispatcher");

    Stack {
        pool,
        dispatcher,
        _postgres: postgres,
    }
}

async fn dispatcher_logs(stack: &Stack) -> String {
    let out = stack.dispatcher.stdout_to_vec().await.unwrap_or_default();
    let err = stack.dispatcher.stderr_to_vec().await.unwrap_or_default();
    format!(
        "{}{}",
        String::from_utf8_lossy(&out),
        String::from_utf8_lossy(&err)
    )
}

/// Wait for the next delivery or fail with the dispatcher logs once `deadline` passes.
async fn next_delivery(
    rx: &mut mpsc::UnboundedReceiver<Delivered>,
    deadline: Instant,
    stack: &Stack,
) -> Delivered {
    match tokio::time::timeout_at(deadline, rx.recv()).await {
        Ok(Some(d)) => d,
        _ => panic!(
            "no delivery before the deadline; dispatcher logs:\n{}",
            dispatcher_logs(stack).await
        ),
    }
}

fn ctx_for(port: u16) -> EventContext {
    EventContext::default()
        .with_callback(
            CallbackSpec::http(format!("http://host.docker.internal:{port}/hook"))
                .name("notify")
                .signing_key("notify-v1")
                .max_attempts(3)
                .backoff_seconds(vec![1, 2]),
        )
        .expect("valid callback")
}

#[tokio::test]
#[ignore = "pulls the dispatcher image and starts Postgres + dispatcher containers"]
async fn dispatcher_delivers_signed_events_and_dedups_if_absent() {
    let (port, mut rx) = start_receiver().await;
    let stack = start_stack().await;
    let publisher = SqlxPublisher::new();
    let ctx = ctx_for(port);
    let deadline = Instant::now() + DEADLINE;

    // 1. Plain append: delivered with a valid signature and the exact payload.
    let first = Ping {
        id: Uuid::new_v4(),
        note: "first".into(),
    };
    let mut tx = stack.pool.begin().await.expect("begin");
    let first_id = publisher
        .append(&mut tx, &first, &ctx)
        .await
        .expect("append");
    tx.commit().await.expect("commit");

    let d = next_delivery(&mut rx, deadline, &stack).await;
    assert_eq!(d.event_id, first_id.into_uuid());
    assert_eq!(d.callback_name, "notify");
    assert_eq!(d.kind, "ping.sent@v1");
    assert_eq!(d.attempt, 1);
    assert_eq!(d.payload.id, first.id);
    assert_eq!(d.payload.note, "first");

    // 2. The same deterministic id twice (two transactions): one row, one delivery.
    let dup_id = EventId::from(Uuid::new_v4());
    let dup = Ping {
        id: Uuid::new_v4(),
        note: "dup".into(),
    };
    for expected in [true, false] {
        let mut tx = stack.pool.begin().await.expect("begin");
        let inserted = publisher
            .append_with_id_if_absent(&mut tx, dup_id, &dup, &ctx)
            .await
            .expect("append_with_id_if_absent");
        tx.commit().await.expect("commit");
        assert_eq!(inserted, expected);
    }

    // A sentinel event marks "the dispatcher has caught up"; after both the duplicate's single
    // delivery and the sentinel arrived, drain for a short grace period to catch a second one.
    let sentinel = Ping {
        id: Uuid::new_v4(),
        note: "sentinel".into(),
    };
    let mut tx = stack.pool.begin().await.expect("begin");
    let sentinel_id = publisher
        .append(&mut tx, &sentinel, &ctx)
        .await
        .expect("append sentinel");
    tx.commit().await.expect("commit");

    let (mut dup_deliveries, mut sentinel_seen) = (0, false);
    while dup_deliveries == 0 || !sentinel_seen {
        let d = next_delivery(&mut rx, deadline, &stack).await;
        if d.event_id == sentinel_id.into_uuid() {
            sentinel_seen = true;
        } else {
            assert_eq!(d.event_id, dup_id.into_uuid());
            assert_eq!(d.payload.note, "dup");
            dup_deliveries += 1;
        }
    }
    let grace = Instant::now() + Duration::from_secs(3);
    while let Ok(Some(d)) = tokio::time::timeout_at(grace, rx.recv()).await {
        assert_ne!(d.event_id, dup_id.into_uuid(), "duplicate delivered twice");
    }
    assert_eq!(
        dup_deliveries, 1,
        "duplicate id must produce exactly one delivery"
    );

    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events WHERE event_id = $1")
        .bind(dup_id.into_uuid())
        .fetch_one(&stack.pool)
        .await
        .expect("count");
    assert_eq!(rows, 1);
}
