---
name: coverage-analysis
description: Test-coverage gap analysis for outbox-publisher-rs. Maps every public function and branch in the target to existing tests and flags untested paths — verification failure modes, proptest byte flips, derive-macro negative cases (trybuild), transaction-contract and unique-violation paths — prioritized by risk. Used by the review-coverage agent inside the /review loop.
---

# Coverage analysis — outbox-publisher-rs

Output is a set of "missing test" findings concrete enough for the implementator to write the test
without further design. Static analysis only — do not run `cargo`.

Finding format, severity scale and categories: `.claude/review/FINDING_FORMAT.md` (category `Testing`).

## Test conventions in this repo

- `Publisher` is mocked with **hand-rolled** mocks — `mockall`'s `#[automock]` cannot handle the
  `type Tx<'a>` GAT. Reference pattern: `crates/outbox-publisher/tests/publisher_mock_test.rs`.
- Derive macro: positive cases in `crates/outbox-publisher/tests/derive_happy_path.rs`; negative cases
  are `trybuild` compile-fail files in `crates/outbox-publisher/tests/ui/NN_name.rs` + `.stderr`,
  driven by `tests/derive_errors.rs`.
- SQLx adapter: `crates/outbox-publisher-sqlx/tests/integration_test.rs`, testcontainers
  `postgres:16-alpine` with the schema fixture applied.
- Property tests with `proptest` (e.g. single-byte flips must fail verification).
- Test names follow `<function>_<scenario>`. Target > 90 % per module, happy path and every error branch.

## Procedure

1. Enumerate testable units in the target: every `pub fn`, trait impl method with logic, `From`/`TryFrom`
   impl, `thiserror` variant, `match` arm, early `return Err(..)`, and macro error path.
2. For each, `Grep` the target's `mod tests`, the crate's `tests/` and `tests/ui/` for a test that
   exercises it. A happy-path test does not cover the error arms.
3. Always check, when the target owns the code:
   - verify: valid; tampered body; single-byte flip in digest (proptest); wrong secret; missing header;
     no `t=`; no `v1=`; non-hex `v1`; wrong digest length; expired; future-skewed; non-UTF-8 body;
     multiple `v1=` with one valid
   - envelope: deserialization failure after a valid signature → `VerifyError` body-parse variant
   - axum extractor: 401/400 rejections, oversized body
   - derive: one `ui/` case per documented negative (missing `kind`, missing `aggregate`, no / multiple
     `aggregate_id`, non-`Uuid` `aggregate_id`, enum, union), generics forwarded
   - sqlx: append commits only with the caller's commit (rollback ⇒ no row); `append_with_id` duplicate
     → unique-violation variant; `append_batch` empty, one, many (column alignment)
4. Prioritize: verification and transaction-contract gaps first, then macro diagnostics, then error
   propagation, then remaining happy paths.

## Finding specifics

- `**Location:**` is the untested function's signature line; `**Context:**` the signature plus the
  untested branch.
- `**Fix:**` is a complete test (or a `ui/NN_*.rs` file plus a note that its `.stderr` must be
  generated with `TRYBUILD=overwrite` and reviewed).

Severity: `High` — untested verification or transaction-contract branch · `Medium` — untested business,
macro-diagnostic or error-propagation branch · `Low` — happy path covered only transitively.

## Scope discipline

- Missing coverage only — never the quality of existing tests.
- No invented edge cases for headcount. Only functions/branches **defined in the target**.
