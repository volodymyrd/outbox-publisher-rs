---
name: db-review
description: Database checklist for outbox-publisher-rs — the caller-owned transaction contract, sqlx macros and the per-crate .sqlx cache, single-round-trip batch inserts, column/fixture conformance with the dispatcher schema, and unique-violation mapping. Used by the review-db agent inside the /review loop; can also be invoked directly.
---

# DB review checklist — outbox-publisher-rs

Apply when the target is `crates/outbox-publisher-sqlx/**`, the schema fixture, or any code that uses
`sqlx`. Schema truth is `tests/fixtures/0001_initial_schema.sql` (a byte-identical copy of the
dispatcher's migration) — read it, don't guess column types or constraints.

**Owns:** transaction contract, SQL correctness, `.sqlx` cache, batch inserts, error mapping, fixture.
**Defers:** generic idioms → `rust-review` · secrets → `security-audit` · missing tests → `coverage-analysis`.

Finding format, severity scale and categories: `.claude/review/FINDING_FORMAT.md` (category
`Correctness`, `Performance` or `Schema`).

## Transaction contract (load-bearing)

- [ ] `append`, `append_with_id`, `append_batch` execute on the caller's `&mut Transaction<'_, Postgres>` — never open their own transaction, never `.commit()` / `.rollback()`, never fall back to a pool
- [ ] Nothing is executed on a different connection than the caller's transaction (no hidden `pool.acquire()`)
- [ ] An error leaves the caller's transaction usable for the caller to roll back — the library does not swallow it

## SQL

- [ ] Compile-time macros (`query!`, `query_scalar!`) only — no raw string queries, no interpolation
- [ ] Only the columns the dispatcher contract expects are written; `id` and `created_at` are left to the database (TDD 05 §2.1)
- [ ] JSON columns bound as `serde_json::Value`/`Json<T>`, UUIDs as `Uuid`, timestamps as `DateTime<Utc>` — never stringified
- [ ] `append_batch` is one round trip via `UNNEST` — no per-row `INSERT` loop; an empty batch is a no-op without a query
- [ ] `UNNEST` arrays all have the same length and element order (one misaligned array silently mixes events)
- [ ] Any query change implies `crates/outbox-publisher-sqlx/.sqlx/` regeneration — `Out-of-scope` note if the target changes a macro

## Error mapping

- [ ] A UNIQUE violation on a caller-provided `event_id` surfaces as a distinguishable `PublishError` variant (SQLSTATE `23505` on the `event_id` constraint), not a generic database error
- [ ] Other database errors keep their source (`#[source]`) for diagnosis

## Schema fixture (`tests/fixtures/0001_initial_schema.sql`)

- [ ] Byte-identical to `../outbox-dispatcher/migrations/0001_initial_schema.sql` — no local edits (check with `cmp` when the sibling exists)
- [ ] No `CREATE` / `ALTER` / `DROP` issued from publisher source code — the dispatcher owns DDL
- [ ] A dispatcher schema bump is re-synced here and mentioned in the PR

## Scope discipline

- If the target has no DB code, produce zero findings — do not invent scope.

Interactive use (no `output_path`): findings in the shared format, then a severity table and the top 3 fixes.
