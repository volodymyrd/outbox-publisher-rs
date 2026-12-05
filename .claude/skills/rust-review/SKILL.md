---
name: rust-review
description: Rust idioms, correctness, async, public-API/semver hygiene, the Publisher GAT trait, feature flags, the #[derive(DomainEvent)] proc-macro, examples and build/CI hygiene checklist for outbox-publisher-rs. Used by the review-rust agent inside the /review loop; can also be invoked directly to review one file.
---

# Rust review checklist — outbox-publisher-rs

**Owns:** idioms, logic correctness, concurrency, public API surface, feature flags, proc-macro
hygiene and diagnostics, examples, build/CI files.
**Defers:** webhook verification, secrets → `security-audit` · SQL, transaction contract, schema
fixture, `.sqlx` → `db-review` · missing tests → `coverage-analysis` · envelope/signature parity with
the dispatcher → the integration pass.

Finding format, severity scale and categories: `.claude/review/FINDING_FORMAT.md`.

## Rust idioms

- [ ] No `unwrap()` / `expect()` in library crates — only in examples, tests, or where an invariant is documented inline (e.g. `HmacSha256::new_from_slice` accepts any key length)
- [ ] No `clone()` a borrow or `Arc` would avoid; no cloning event payloads per append
- [ ] `?` over manual `match`; `if let` / `let … else` for single-arm matches; iterators over `for` + `push`; no `collect()` immediately re-iterated
- [ ] Library errors use `thiserror`; examples may use `anyhow` with `.with_context(|| …)`
- [ ] `From`/`Into` over ad-hoc conversion functions
- [ ] Integer casts that can truncate or wrap are guarded (`try_from`)
- [ ] Comments only for non-obvious logic (CLAUDE.md) — do not ask for more comments

## Async

- [ ] No blocking calls in `async fn`; no lock held across `.await`
- [ ] `std::sync::Mutex` only for purely synchronous critical sections (CLAUDE.md allows it); `tokio::sync` otherwise
- [ ] Returned futures are `Send` where callers in axum/tokio handlers need them to be

## Public API (crates published to crates.io)

- [ ] Every public item has rustdoc (`#![deny(missing_docs)]` is on in all three crates — new public items must comply)
- [ ] No driver-specific type (`sqlx::*`) leaks through the umbrella crate `outbox-publisher`
- [ ] `Publisher` keeps its associated `type Tx<'a>` GAT design; methods take the caller's transaction, never a pool
- [ ] `append_with_id` stays alongside the UUID-v4 default `append` (TDD §10 Q2)
- [ ] Public enums that may grow are `#[non_exhaustive]`; public structs built by users have constructors/builders rather than public fields that freeze the layout
- [ ] Re-exports in `lib.rs` match their feature gates (`derive`, `axum`); items behind a feature carry `#[cfg(feature = "…")]` and, if used, `#[cfg_attr(docsrs, doc(cfg(...)))]`
- [ ] A breaking change to a public signature is called out (`Out-of-scope:` note on `Cargo.toml` version / CHANGELOG)

## Proc-macro hygiene (`crates/outbox-publisher-derive`)

- [ ] Errors use `syn::Error::new_spanned` on the offending token — never `panic!` or a span on the `#[derive]` line
- [ ] Every documented negative case is rejected with a useful message: missing `kind`, missing `aggregate`, no `aggregate_id` field, multiple `aggregate_id` fields, non-`Uuid` `aggregate_id`, derive on enum or union
- [ ] Exactly one `impl DomainEvent` is emitted — no extra impls, no `pub use`, no shadowed imports
- [ ] Generated code uses absolute paths (`::outbox_publisher::…`, `::core::…`) and `__outbox_*` names for internals — nothing leaks into user scope
- [ ] Generics and where-clauses of the input type are forwarded (`split_for_impl`)
- [ ] Attribute parsing rejects unknown keys and duplicates instead of silently ignoring them

## Examples (`examples/`)

- [ ] Compile against the current public API and show the intended pattern (append inside the caller's transaction, verify before deserializing)
- [ ] No secrets hardcoded beyond obvious placeholders

## Build / CI (`Cargo.toml`, `.github/workflows/*.yml`)

- [ ] Members use `dep.workspace = true`; internal deps carry both `path` and `version`; sorted (`cargo sort`)
- [ ] Features minimal and additive; optional deps gated with `dep:`
- [ ] Toolchain consistent with `rust-toolchain.toml` (lockstep with the dispatcher)
- [ ] Publish order follows the dependency graph: `outbox-publisher-derive` → `outbox-publisher` → `outbox-publisher-sqlx`
- [ ] CI builds with `SQLX_OFFLINE=true`, runs `fmt --check`, `clippy --all-targets -D warnings`, tests

## Scope discipline

- Read the target fully before flagging — partial reads produce false positives.
- Do not flag style that matches established conventions (CLAUDE.md wins).
- Smallest fix that resolves the finding — no drive-by refactors.

Interactive use (no `output_path`): print findings in the shared format and end with a severity table.
