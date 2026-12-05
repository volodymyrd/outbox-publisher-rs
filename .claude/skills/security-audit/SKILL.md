---
name: security-audit
description: Security checklist for outbox-publisher-rs — HMAC webhook verification (raw bytes, constant time, timestamp tolerance), the axum extractor (body limits, verify-before-parse, rejection detail), secret hygiene, error-message leakage and CI supply chain. Used by the review-security agent inside the /review loop; can also be invoked directly.
---

# Security audit checklist — outbox-publisher-rs

**Owns:** webhook verification, the axum extractor's trust boundary, secrets, info leakage, supply chain.
**Defers:** generic idioms → `rust-review` · SQL/transactions → `db-review` · missing tests →
`coverage-analysis` · byte-level parity with the dispatcher's signer → the integration pass.

Be aggressive on Critical/High. Never propose weakening verification as a "fix".
Finding format, severity scale and categories: `.claude/review/FINDING_FORMAT.md` (category `Security`).

## 1. Signature verification (`crates/outbox-publisher/src/webhook/signing.rs`)

- [ ] HMAC is fed the **raw body bytes** via `mac.update(body)` — never `String::from_utf8_lossy(body)` (mutates non-UTF-8 with U+FFFD) or `format!("{ts}.{body}")` (allocates the full payload). Stream `format!("{ts}.")`, then `body`
- [ ] Comparison is `Mac::verify_slice` or `subtle::ConstantTimeEq` on **decoded** digests — never `==` on hex strings
- [ ] Header parsing is strict: requires `t=` and `v1=`, rejects garbage hex / wrong digest length, does not panic on any input (no slicing by unchecked index)
- [ ] Multiple `v1=` values (key rotation) are each checked; one valid value is enough, none is a failure
- [ ] Timestamp tolerance defaults to 5 minutes (TDD 04 §6.2); `with_tolerance` is the only override; both past and future skew are bounded; `i64`/`u64` conversions cannot overflow into acceptance

## 2. Verifier & envelope (`crates/outbox-publisher/src/webhook/mod.rs`)

- [ ] Signature is verified **before** the body is deserialized or any field is trusted
- [ ] `VerifyError` variants distinguish: missing header, malformed header, expired timestamp, invalid signature, body parse failure — and none of them echoes the secret or the expected digest
- [ ] Empty secret is rejected at construction (or documented as a programmer error), never accepted as "verification disabled"

## 3. Axum extractor (`axum` feature)

- [ ] Body is read with a size cap (axum `DefaultBodyLimit` respected or an explicit limit) — no unbounded buffering
- [ ] Rejections return 401/400 without leaking which check failed in a way that helps forging (status + generic message; details only in `tracing` at `warn`)
- [ ] The verifier/secret comes from application state, not from request data

## 4. Secrets

- [ ] No `#[derive(Debug)]` on types holding the secret (`WebhookVerifier`) — custom `Debug` masks it
- [ ] Secrets never in `tracing` fields, error `Display`, panic messages
- [ ] Examples load secrets from env; README snippets use placeholders

## 5. Supply chain (`.github/workflows/*`)

- [ ] No `pull_request_target` that checks out PR head with secrets in scope
- [ ] Actions pinned; `permissions:` least-privilege; crates.io token scoped to the publish job only

## Severity guide

| Severity | Examples |
|:--|:--|
| Critical | Forged/tampered/expired payload accepted; non-constant-time compare; secret in `Debug`/logs |
| High | Panic on malformed header; body parsed before verify; unbounded body read; empty secret accepted |
| Medium | Over-detailed rejection messages; unpinned action |
| Low | Hardening, defense in depth |

## Scope discipline

- A finding needs a concrete attacker capability and outcome.
- Do not duplicate findings owned by `rust-review` / `db-review`.

Interactive use (no `output_path`): findings in the shared format, then a severity table and the top 3 fixes.
