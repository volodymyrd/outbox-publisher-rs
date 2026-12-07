//! Integration tests for `SqlxPublisher`.
//!
//! Each test spins up a fresh Postgres container via `testcontainers`, applies
//! the schema fixture, and exercises the publisher end-to-end against a real
//! database. Docker must be running locally.

use std::time::Duration;

use outbox_publisher::{
    event::{EventContext, EventId},
    publisher::Publisher,
};
use outbox_publisher_sqlx::SqlxPublisher;
use serde::Serialize;
use serde_json::json;
use sqlx::{postgres::PgPoolOptions, PgPool, Row};
use testcontainers::{runners::AsyncRunner, ImageExt};
use testcontainers_modules::postgres::Postgres;
use uuid::Uuid;

// ── Shared test helpers ───────────────────────────────────────────────────────

const SCHEMA_SQL: &str = include_str!("../../../tests/fixtures/0001_initial_schema.sql");
/// Single `CREATE INDEX CONCURRENTLY` statement (`-- no-transaction`): must not run inside a
/// transaction block, so it is sent as its own simple query, never wrapped in `pool.begin()`.
const SCHEMA_INDEX_SQL: &str =
    include_str!("../../../tests/fixtures/0002_events_created_at_index.sql");

/// Spin up a fresh Postgres container and return a connected pool.
async fn setup_db() -> (PgPool, testcontainers::ContainerAsync<Postgres>) {
    let container = Postgres::default()
        .with_tag("16-alpine")
        .start()
        .await
        .expect("failed to start Postgres container");

    let host = container.get_host().await.expect("get_host");
    let port = container.get_host_port_ipv4(5432).await.expect("get_port");
    let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");

    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(30))
        .connect(&url)
        .await
        .expect("connect to test Postgres");

    sqlx::raw_sql(SCHEMA_SQL)
        .execute(&pool)
        .await
        .expect("apply schema fixture");
    sqlx::raw_sql(SCHEMA_INDEX_SQL)
        .execute(&pool)
        .await
        .expect("apply index fixture");

    (pool, container)
}

/// A minimal test event.
#[derive(Debug, Serialize)]
struct UserRegistered {
    user_id: Uuid,
    email: String,
}

impl outbox_publisher::domain_event::DomainEvent for UserRegistered {
    fn kind() -> &'static str
    where
        Self: Sized,
    {
        "user.registered@v1"
    }

    fn aggregate_type() -> &'static str
    where
        Self: Sized,
    {
        "user"
    }

    fn aggregate_id(&self) -> Uuid {
        self.user_id
    }
}

/// Default callback used in tests.
fn test_callback() -> serde_json::Value {
    json!({"name": "notify", "url": "https://example.com/hook"})
}

/// Default `EventContext` with one callback.
fn test_ctx() -> EventContext {
    EventContext::default().with_callbacks(vec![test_callback()])
}

// ── Step 2.3 — append (single row) ───────────────────────────────────────────

/// `append` inserts a row with all columns correctly populated.
#[tokio::test]
async fn append_inserts_all_columns() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let actor_id = Uuid::new_v4();
    let correlation_id = Uuid::new_v4();
    let causation_id = Uuid::new_v4();
    let cb = test_callback();

    let ctx = EventContext::default()
        .for_actor(actor_id)
        .with_correlation(correlation_id)
        .with_causation(causation_id)
        .with_callbacks(vec![cb.clone()]);

    let event = UserRegistered {
        user_id: Uuid::new_v4(),
        email: "alice@example.com".to_owned(),
    };

    let mut tx = pool.begin().await.expect("begin tx");
    let event_id = publisher
        .append(&mut tx, &event, &ctx)
        .await
        .expect("append");
    tx.commit().await.expect("commit");

    let row = sqlx::query(
        "SELECT event_id, kind, aggregate_type, aggregate_id,
                payload, metadata, callbacks,
                actor_id, correlation_id, causation_id
         FROM outbox_events
         WHERE event_id = $1",
    )
    .bind(Uuid::from(event_id))
    .fetch_one(&pool)
    .await
    .expect("fetch row");

    assert_eq!(row.get::<Uuid, _>("event_id"), Uuid::from(event_id));
    assert_eq!(row.get::<String, _>("kind"), "user.registered@v1");
    assert_eq!(row.get::<String, _>("aggregate_type"), "user");
    assert_eq!(row.get::<Uuid, _>("aggregate_id"), event.user_id);

    let payload: serde_json::Value = row.get("payload");
    assert_eq!(payload["email"], "alice@example.com");

    let metadata: serde_json::Value = row.get("metadata");
    assert_eq!(metadata, json!({}));

    let callbacks: serde_json::Value = row.get("callbacks");
    assert_eq!(callbacks, json!([cb]));

    assert_eq!(row.get::<Option<Uuid>, _>("actor_id"), Some(actor_id));
    assert_eq!(
        row.get::<Option<Uuid>, _>("correlation_id"),
        Some(correlation_id)
    );
    assert_eq!(
        row.get::<Option<Uuid>, _>("causation_id"),
        Some(causation_id)
    );
}

/// `append` returns a unique `EventId` on each call.
#[tokio::test]
async fn append_returns_unique_event_ids() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let event1 = UserRegistered {
        user_id: Uuid::new_v4(),
        email: "a@example.com".to_owned(),
    };
    let event2 = UserRegistered {
        user_id: Uuid::new_v4(),
        email: "b@example.com".to_owned(),
    };
    let ctx = test_ctx();

    let mut tx = pool.begin().await.expect("begin tx");
    let id1 = publisher
        .append(&mut tx, &event1, &ctx)
        .await
        .expect("append 1");
    let id2 = publisher
        .append(&mut tx, &event2, &ctx)
        .await
        .expect("append 2");
    tx.commit().await.expect("commit");

    assert_ne!(id1, id2);
}

/// `append` rollback leaves no row in the table.
#[tokio::test]
async fn append_rollback_leaves_no_row() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let event = UserRegistered {
        user_id: Uuid::new_v4(),
        email: "rollback@example.com".to_owned(),
    };
    let ctx = test_ctx();

    let mut tx = pool.begin().await.expect("begin tx");
    let event_id = publisher
        .append(&mut tx, &event, &ctx)
        .await
        .expect("append");
    tx.rollback().await.expect("rollback");

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events WHERE event_id = $1")
        .bind(Uuid::from(event_id))
        .fetch_one(&pool)
        .await
        .expect("count");

    assert_eq!(count, 0);
}

// ── Step 2.4 — append_with_id ─────────────────────────────────────────────────

/// `append_with_id` inserts a row with the caller-supplied UUID.
#[tokio::test]
async fn append_with_id_uses_caller_uuid() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let deterministic_id = Uuid::new_v4();
    let event_id = EventId::from(deterministic_id);
    let event = UserRegistered {
        user_id: Uuid::new_v4(),
        email: "idempotent@example.com".to_owned(),
    };
    let ctx = test_ctx();

    let mut tx = pool.begin().await.expect("begin tx");
    let returned = publisher
        .append_with_id(&mut tx, event_id, &event, &ctx)
        .await
        .expect("append_with_id");
    tx.commit().await.expect("commit");

    assert_eq!(Uuid::from(returned), deterministic_id);

    let stored: Uuid = sqlx::query_scalar("SELECT event_id FROM outbox_events WHERE event_id = $1")
        .bind(deterministic_id)
        .fetch_one(&pool)
        .await
        .expect("fetch");

    assert_eq!(stored, deterministic_id);
}

/// `append_with_id` returns `PublishError::DuplicateEventId` on a conflict.
#[tokio::test]
async fn append_with_id_duplicate_returns_error() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let deterministic_id = Uuid::new_v4();
    let event_id = EventId::from(deterministic_id);
    let ctx = test_ctx();

    // First insert succeeds.
    let event1 = UserRegistered {
        user_id: Uuid::new_v4(),
        email: "first@example.com".to_owned(),
    };
    let mut tx = pool.begin().await.expect("begin tx");
    publisher
        .append_with_id(&mut tx, event_id, &event1, &ctx)
        .await
        .expect("first insert");
    tx.commit().await.expect("commit");

    // Second insert with the same event_id must fail.
    let event2 = UserRegistered {
        user_id: Uuid::new_v4(),
        email: "second@example.com".to_owned(),
    };
    let mut tx2 = pool.begin().await.expect("begin tx2");
    let err = publisher
        .append_with_id(&mut tx2, event_id, &event2, &ctx)
        .await
        .expect_err("expected duplicate error");
    tx2.rollback().await.expect("rollback");

    assert!(
        matches!(err, outbox_publisher::error::PublishError::DuplicateEventId),
        "expected DuplicateEventId, got {err:?}",
    );
}

// ── append_with_id_if_absent ─────────────────────────────────────────────────

fn registered(email: &str) -> UserRegistered {
    UserRegistered {
        user_id: Uuid::new_v4(),
        email: email.to_owned(),
    }
}

async fn outbox_count(pool: &PgPool, event_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events WHERE event_id = $1")
        .bind(event_id)
        .fetch_one(pool)
        .await
        .expect("count")
}

/// First call inserts (`true`), a duplicate in the same transaction returns `false`,
/// and the transaction stays usable and commits the original row.
#[tokio::test]
async fn append_with_id_if_absent_same_transaction_duplicate() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();
    let id = Uuid::new_v4();
    let ctx = test_ctx();

    let mut tx = pool.begin().await.expect("begin tx");
    let first = publisher
        .append_with_id_if_absent(
            &mut tx,
            EventId::from(id),
            &registered("first@example.com"),
            &ctx,
        )
        .await
        .expect("first");
    let second = publisher
        .append_with_id_if_absent(
            &mut tx,
            EventId::from(id),
            &registered("second@example.com"),
            &ctx,
        )
        .await
        .expect("duplicate must not error");
    assert!(first);
    assert!(!second);

    let in_tx: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events")
        .fetch_one(&mut *tx)
        .await
        .expect("transaction must still be usable after a duplicate");
    assert_eq!(in_tx, 1);
    tx.commit().await.expect("commit");

    assert_eq!(outbox_count(&pool, id).await, 1);
    let email: String =
        sqlx::query_scalar("SELECT payload->>'email' FROM outbox_events WHERE event_id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("payload");
    assert_eq!(email, "first@example.com");
}

/// A duplicate across two transactions returns `false`; the second transaction can
/// run further statements (including a fresh insert) and commits.
#[tokio::test]
async fn append_with_id_if_absent_cross_transaction_duplicate() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();
    let ctx = test_ctx();

    let mut tx1 = pool.begin().await.expect("begin tx1");
    assert!(publisher
        .append_with_id_if_absent(
            &mut tx1,
            EventId::from(id),
            &registered("a@example.com"),
            &ctx
        )
        .await
        .expect("first"));
    tx1.commit().await.expect("commit tx1");

    let mut tx2 = pool.begin().await.expect("begin tx2");
    let inserted = publisher
        .append_with_id_if_absent(
            &mut tx2,
            EventId::from(id),
            &registered("b@example.com"),
            &ctx,
        )
        .await
        .expect("duplicate must not error");
    assert!(!inserted);

    let still_works = publisher
        .append_with_id_if_absent(
            &mut tx2,
            EventId::from(other),
            &registered("c@example.com"),
            &ctx,
        )
        .await
        .expect("statement after duplicate");
    assert!(still_works);
    tx2.commit().await.expect("commit tx2");

    assert_eq!(outbox_count(&pool, id).await, 1);
    assert_eq!(outbox_count(&pool, other).await, 1);
}

/// Missing callbacks is still rejected before touching the database.
#[tokio::test]
async fn append_with_id_if_absent_requires_callbacks() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let mut tx = pool.begin().await.expect("begin tx");
    let err = publisher
        .append_with_id_if_absent(
            &mut tx,
            EventId::from(Uuid::new_v4()),
            &registered("x@example.com"),
            &EventContext::default(),
        )
        .await
        .expect_err("expected MissingCallbacks");
    assert!(
        matches!(err, outbox_publisher::error::PublishError::MissingCallbacks),
        "expected MissingCallbacks, got {err:?}",
    );
}

/// A row inserted by `append_with_id_if_absent` is discarded by the caller's rollback,
/// and the same id is insertable again afterwards.
#[tokio::test]
async fn append_with_id_if_absent_rollback_leaves_no_row() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();
    let id = Uuid::new_v4();
    let ctx = test_ctx();

    let mut tx = pool.begin().await.expect("begin tx");
    let inserted = publisher
        .append_with_id_if_absent(
            &mut tx,
            EventId::from(id),
            &registered("rolled-back@example.com"),
            &ctx,
        )
        .await
        .expect("append_with_id_if_absent");
    assert!(inserted);
    tx.rollback().await.expect("rollback");

    assert_eq!(outbox_count(&pool, id).await, 0);

    let mut tx2 = pool.begin().await.expect("begin tx2");
    let reinserted = publisher
        .append_with_id_if_absent(
            &mut tx2,
            EventId::from(id),
            &registered("retry@example.com"),
            &ctx,
        )
        .await
        .expect("retry after rollback");
    assert!(reinserted, "rolled-back row must not count as a duplicate");
    tx2.commit().await.expect("commit");

    assert_eq!(outbox_count(&pool, id).await, 1);
}

/// `append_with_id_if_absent` populates every column exactly like `append`.
#[tokio::test]
async fn append_with_id_if_absent_inserts_all_columns() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let id = Uuid::new_v4();
    let actor_id = Uuid::new_v4();
    let correlation_id = Uuid::new_v4();
    let causation_id = Uuid::new_v4();
    let cb = test_callback();
    let mut metadata = serde_json::Map::new();
    metadata.insert("source".to_owned(), json!("cron"));

    let ctx = EventContext::default()
        .for_actor(actor_id)
        .with_correlation(correlation_id)
        .with_causation(causation_id)
        .with_metadata(metadata)
        .with_callbacks(vec![cb.clone()]);
    let event = registered("columns@example.com");

    let mut tx = pool.begin().await.expect("begin tx");
    assert!(publisher
        .append_with_id_if_absent(&mut tx, EventId::from(id), &event, &ctx)
        .await
        .expect("append_with_id_if_absent"));
    tx.commit().await.expect("commit");

    let row = sqlx::query(
        "SELECT event_id, kind, aggregate_type, aggregate_id,
                payload, metadata, callbacks,
                actor_id, correlation_id, causation_id
         FROM outbox_events
         WHERE event_id = $1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .expect("fetch row");

    assert_eq!(row.get::<Uuid, _>("event_id"), id);
    assert_eq!(row.get::<String, _>("kind"), "user.registered@v1");
    assert_eq!(row.get::<String, _>("aggregate_type"), "user");
    assert_eq!(row.get::<Uuid, _>("aggregate_id"), event.user_id);

    let payload: serde_json::Value = row.get("payload");
    assert_eq!(payload["email"], "columns@example.com");
    let stored_metadata: serde_json::Value = row.get("metadata");
    assert_eq!(stored_metadata, json!({"source": "cron"}));
    let callbacks: serde_json::Value = row.get("callbacks");
    assert_eq!(callbacks, json!([cb]));

    assert_eq!(row.get::<Option<Uuid>, _>("actor_id"), Some(actor_id));
    assert_eq!(
        row.get::<Option<Uuid>, _>("correlation_id"),
        Some(correlation_id)
    );
    assert_eq!(
        row.get::<Option<Uuid>, _>("causation_id"),
        Some(causation_id)
    );
}

/// A failing INSERT (here: the caller's transaction is already aborted) surfaces as
/// `PublishError::Database`, not as `Ok(false)` or `DuplicateEventId`.
#[tokio::test]
async fn append_with_id_if_absent_database_error_propagates() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();
    let id = Uuid::new_v4();

    let mut tx = pool.begin().await.expect("begin tx");
    sqlx::query("SELECT 1 / 0")
        .execute(&mut *tx)
        .await
        .expect_err("division by zero aborts the transaction");

    let err = publisher
        .append_with_id_if_absent(
            &mut tx,
            EventId::from(id),
            &registered("aborted@example.com"),
            &test_ctx(),
        )
        .await
        .expect_err("insert into an aborted transaction must fail");
    tx.rollback().await.expect("rollback");

    let outbox_publisher::error::PublishError::Database(source) = &err else {
        panic!("expected Database, got {err:?}");
    };
    let code = source
        .downcast_ref::<sqlx::Error>()
        .and_then(|e| e.as_database_error())
        .and_then(|db| db.code())
        .map(|c| c.into_owned());
    assert_eq!(
        code.as_deref(),
        Some("25P02"),
        "expected in_failed_sql_transaction as the preserved source, got {err:?}",
    );
    assert_eq!(outbox_count(&pool, id).await, 0);
}

/// A `CallbackSpec`-built callback is stored verbatim as the row's `callbacks` JSON.
#[tokio::test]
async fn callback_spec_output_is_stored_in_callbacks_column() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let ctx = EventContext::default()
        .with_callback(
            outbox_publisher::CallbackSpec::http("https://example.com/hook")
                .name("notify")
                .signing_key("notify-v1")
                .max_attempts(6)
                .backoff_seconds(vec![30, 120]),
        )
        .expect("valid spec");

    let mut tx = pool.begin().await.expect("begin tx");
    let id = publisher
        .append(&mut tx, &registered("spec@example.com"), &ctx)
        .await
        .expect("append");
    tx.commit().await.expect("commit");

    let stored: serde_json::Value =
        sqlx::query_scalar("SELECT callbacks FROM outbox_events WHERE event_id = $1")
            .bind(id.into_uuid())
            .fetch_one(&pool)
            .await
            .expect("callbacks");
    assert_eq!(
        stored,
        json!([{
            "name": "notify",
            "url": "https://example.com/hook",
            "signing_key_id": "notify-v1",
            "max_attempts": 6,
            "backoff_seconds": [30, 120],
        }])
    );
}

// ── Step 2.5 — append_batch ───────────────────────────────────────────────────

/// `append_batch` on an empty slice returns an empty vec without touching the DB.
#[tokio::test]
async fn append_batch_empty_is_noop() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let mut tx = pool.begin().await.expect("begin tx");
    let ids = publisher
        .append_batch::<UserRegistered>(&mut tx, &[])
        .await
        .expect("batch empty");
    tx.commit().await.expect("commit");

    assert!(ids.is_empty());

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(count, 0);
}

/// `append_batch` inserts N rows and returns N distinct IDs.
#[tokio::test]
async fn append_batch_inserts_all_rows() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let ctx = test_ctx();
    let events: Vec<(UserRegistered, EventContext)> = (0..5)
        .map(|i| {
            (
                UserRegistered {
                    user_id: Uuid::new_v4(),
                    email: format!("user{i}@example.com"),
                },
                ctx.clone(),
            )
        })
        .collect();

    let mut tx = pool.begin().await.expect("begin tx");
    let ids = publisher
        .append_batch(&mut tx, &events)
        .await
        .expect("batch");
    tx.commit().await.expect("commit");

    assert_eq!(ids.len(), 5);

    // All IDs must be distinct.
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), 5);

    // All rows must be present in the DB.
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(count, 5);
}

// ── Rollback behaviour ───────────────────────────────────────────────────────

/// `append_with_id` rollback leaves no row in the table.
#[tokio::test]
async fn append_with_id_rollback_leaves_no_row() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let event_id = EventId::from(Uuid::new_v4());
    let event = UserRegistered {
        user_id: Uuid::new_v4(),
        email: "rollback-with-id@example.com".to_owned(),
    };
    let ctx = test_ctx();

    let mut tx = pool.begin().await.expect("begin tx");
    publisher
        .append_with_id(&mut tx, event_id, &event, &ctx)
        .await
        .expect("append_with_id");
    tx.rollback().await.expect("rollback");

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events WHERE event_id = $1")
        .bind(Uuid::from(event_id))
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(count, 0);
}

// ── Optional field handling ──────────────────────────────────────────────────

/// `append_batch` correctly handles a mix of populated and absent optional fields.
#[tokio::test]
async fn append_batch_handles_mixed_null_optional_fields() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let cb = test_callback();
    let actor = Uuid::new_v4();
    let corr = Uuid::new_v4();

    let events: Vec<(UserRegistered, EventContext)> = vec![
        (
            UserRegistered {
                user_id: Uuid::new_v4(),
                email: "all@example.com".into(),
            },
            EventContext::default()
                .for_actor(actor)
                .with_correlation(corr)
                .with_causation(Uuid::new_v4())
                .with_callbacks(vec![cb.clone()]),
        ),
        (
            UserRegistered {
                user_id: Uuid::new_v4(),
                email: "none@example.com".into(),
            },
            EventContext::default().with_callbacks(vec![cb.clone()]),
        ),
        (
            UserRegistered {
                user_id: Uuid::new_v4(),
                email: "partial@example.com".into(),
            },
            EventContext::default()
                .for_actor(actor)
                .with_callbacks(vec![cb.clone()]),
        ),
    ];

    let mut tx = pool.begin().await.expect("begin");
    let ids = publisher
        .append_batch(&mut tx, &events)
        .await
        .expect("batch");
    tx.commit().await.expect("commit");

    let id_uuids: Vec<Uuid> = ids.iter().copied().map(Uuid::from).collect();
    let rows = sqlx::query(
        "SELECT actor_id, correlation_id, causation_id
         FROM outbox_events WHERE event_id = ANY($1) ORDER BY id",
    )
    .bind(&id_uuids)
    .fetch_all(&pool)
    .await
    .expect("fetch");

    assert_eq!(rows.len(), 3);

    // Row 0: all fields set.
    assert_eq!(rows[0].get::<Option<Uuid>, _>("actor_id"), Some(actor));
    assert_eq!(rows[0].get::<Option<Uuid>, _>("correlation_id"), Some(corr));
    assert!(rows[0].get::<Option<Uuid>, _>("causation_id").is_some());

    // Row 1: none set.
    assert_eq!(rows[1].get::<Option<Uuid>, _>("actor_id"), None);
    assert_eq!(rows[1].get::<Option<Uuid>, _>("correlation_id"), None);
    assert_eq!(rows[1].get::<Option<Uuid>, _>("causation_id"), None);

    // Row 2: only actor set.
    assert_eq!(rows[2].get::<Option<Uuid>, _>("actor_id"), Some(actor));
    assert_eq!(rows[2].get::<Option<Uuid>, _>("correlation_id"), None);
    assert_eq!(rows[2].get::<Option<Uuid>, _>("causation_id"), None);
}

// ── Batch / individual equivalence ───────────────────────────────────────────

/// `append_batch` writes the same column values as N successive `append` calls.
#[tokio::test]
async fn append_batch_writes_same_columns_as_individual_appends() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let ctx = test_ctx();
    let user_ids: Vec<Uuid> = (0..3).map(|_| Uuid::new_v4()).collect();

    // Individual path.
    let mut tx = pool.begin().await.expect("begin tx");
    let mut individual_ids = Vec::new();
    for uid in &user_ids {
        let event = UserRegistered {
            user_id: *uid,
            email: format!("{uid}@example.com"),
        };
        individual_ids.push(
            publisher
                .append(&mut tx, &event, &ctx)
                .await
                .expect("append"),
        );
    }
    tx.commit().await.expect("commit individual");

    // Batch path with identical events.
    let batch: Vec<(UserRegistered, EventContext)> = user_ids
        .iter()
        .map(|uid| {
            (
                UserRegistered {
                    user_id: *uid,
                    email: format!("{uid}@example.com"),
                },
                ctx.clone(),
            )
        })
        .collect();

    let mut tx2 = pool.begin().await.expect("begin tx2");
    let batch_ids = publisher
        .append_batch(&mut tx2, &batch)
        .await
        .expect("batch");
    tx2.commit().await.expect("commit batch");

    // Fetch the rows for each path, ordered by aggregate_id for stable comparison.
    let fetch_rows = |ids: Vec<EventId>| {
        let pool = pool.clone();
        async move {
            let id_uuids: Vec<Uuid> = ids.iter().copied().map(Uuid::from).collect();
            sqlx::query(
                "SELECT kind, aggregate_type, aggregate_id, payload, metadata, callbacks,
                        actor_id, correlation_id, causation_id
                 FROM outbox_events
                 WHERE event_id = ANY($1)
                 ORDER BY aggregate_id",
            )
            .bind(&id_uuids)
            .fetch_all(&pool)
            .await
            .expect("fetch")
        }
    };

    let individual_rows = fetch_rows(individual_ids).await;
    let batch_rows = fetch_rows(batch_ids).await;

    assert_eq!(individual_rows.len(), 3);
    assert_eq!(batch_rows.len(), 3);

    for (a, b) in individual_rows.iter().zip(batch_rows.iter()) {
        assert_eq!(
            a.get::<String, _>("kind"),
            b.get::<String, _>("kind"),
            "kind mismatch"
        );
        assert_eq!(
            a.get::<String, _>("aggregate_type"),
            b.get::<String, _>("aggregate_type"),
            "aggregate_type mismatch"
        );
        assert_eq!(
            a.get::<Uuid, _>("aggregate_id"),
            b.get::<Uuid, _>("aggregate_id"),
            "aggregate_id mismatch"
        );
        assert_eq!(
            a.get::<serde_json::Value, _>("payload"),
            b.get::<serde_json::Value, _>("payload"),
            "payload mismatch"
        );
        assert_eq!(
            a.get::<serde_json::Value, _>("metadata"),
            b.get::<serde_json::Value, _>("metadata"),
            "metadata mismatch"
        );
        assert_eq!(
            a.get::<serde_json::Value, _>("callbacks"),
            b.get::<serde_json::Value, _>("callbacks"),
            "callbacks mismatch"
        );
        assert_eq!(
            a.get::<Option<Uuid>, _>("actor_id"),
            b.get::<Option<Uuid>, _>("actor_id"),
            "actor_id mismatch"
        );
        assert_eq!(
            a.get::<Option<Uuid>, _>("correlation_id"),
            b.get::<Option<Uuid>, _>("correlation_id"),
            "correlation_id mismatch"
        );
        assert_eq!(
            a.get::<Option<Uuid>, _>("causation_id"),
            b.get::<Option<Uuid>, _>("causation_id"),
            "causation_id mismatch"
        );
    }
}

/// A batch where any row lacks callbacks is rejected before touching the database,
/// matching the single-row paths, and leaves the caller's transaction usable.
#[tokio::test]
async fn append_batch_rejects_row_without_callbacks() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let events = vec![
        (registered("ok@example.com"), test_ctx()),
        (registered("missing@example.com"), EventContext::default()),
    ];

    let mut tx = pool.begin().await.expect("begin tx");
    let err = publisher
        .append_batch(&mut tx, &events)
        .await
        .expect_err("expected MissingCallbacks");
    assert!(
        matches!(err, outbox_publisher::error::PublishError::MissingCallbacks),
        "expected MissingCallbacks, got {err:?}",
    );

    let id = publisher
        .append(&mut tx, &registered("after@example.com"), &test_ctx())
        .await
        .expect("tx still usable after validation error");
    tx.commit().await.expect("commit");

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(count, 1);
    assert_eq!(outbox_count(&pool, Uuid::from(id)).await, 1);
}

/// `append_batch` rollback leaves no rows.
#[tokio::test]
async fn append_batch_rollback_leaves_no_rows() {
    let (pool, _container) = setup_db().await;
    let publisher = SqlxPublisher::new();

    let ctx = test_ctx();
    let events: Vec<(UserRegistered, EventContext)> = (0..3)
        .map(|i| {
            (
                UserRegistered {
                    user_id: Uuid::new_v4(),
                    email: format!("rollback{i}@example.com"),
                },
                ctx.clone(),
            )
        })
        .collect();

    let mut tx = pool.begin().await.expect("begin tx");
    publisher
        .append_batch(&mut tx, &events)
        .await
        .expect("batch");
    tx.rollback().await.expect("rollback");

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox_events")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(count, 0);
}
