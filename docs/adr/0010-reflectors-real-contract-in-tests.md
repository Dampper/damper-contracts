# 0010. Test against Reflector's real contract, not only a mock

Status: accepted, 2026-12-29

## Context

Issue #15: every test's upstream is `crate::test::MockFeed`, a one-call, 7-decimal stand-in written for this crate's own convenience. The real upstream the whole design is about is Reflector — the YieldBlox incident this contract exists to stop a repeat of was a manipulated Reflector feed, and the README's own threat model treats Reflector-shaped feeds (DEX, CEX, AMM-TWAP) as the normal case. Nothing in the test suite had ever run against Reflector's actual logic. A mismatch in decimals, in what counts as a fresh timestamp, or in how a price update is shaped would not show up until a real deployment hit it.

## Decision

Fetch Reflector's real, deployed contract bytecode and run it inside the test `Env` with `soroban_sdk::contractimport!`, rather than writing a second, more elaborate mock of our own guesses about how Reflector behaves. A hand-written "more faithful" mock would still only be faithful to what we believe Reflector does; importing the real wasm removes that belief entirely; wrong is nothing. `contracts/guarded-oracle/testdata/reflector_pulse_v7.1.0.wasm`, provenance and license in [`testdata/README.md`](../../contracts/guarded-oracle/testdata/README.md), is Reflector's pulse oracle contract fetched read-only from a live testnet deployment (`stellar contract fetch`), not built from source — simpler, and it is exactly the bytecode a pool would actually call, not a local rebuild that could drift from it.

[`reflector_test.rs`](../../contracts/guarded-oracle/src/reflector_test.rs) registers that wasm in the test `Env`, calls its own `config` the way an operator's deploy tooling would, and drives it with its own `set_price`. Damper's contract calls it exactly the way it calls any upstream: through `UpstreamClient`, generated from the `Upstream` trait in `lib.rs`. No code in `lib.rs` changed or needed to; this is purely a new way of exercising what was already there.

## What it found

Reflector's `set_price(updates, timestamp)` takes `timestamp` in milliseconds. `lastprice`, `price` and `prices` return `PriceData.timestamp` in seconds. The first version of this test set a price with the ledger's own (seconds) timestamp and found Reflector reporting a price a thousand times further in the past than expected, old enough that `median_price`'s own freshness check, already correct, discarded it as stale. That is a real unit boundary with nothing documenting it, caught only because the test drove the real admin interface rather than one shaped to match this crate's own assumptions.

It cost this contract nothing to fix, because there was nothing to fix in it: `lib.rs` only ever reads `lastprice`'s output, in seconds, which is exactly what `MockFeed` already returns and what every other test already assumes. The mismatch lives entirely on the write side, which this contract never touches — it would only matter to a tool that calls `set_price` on a real Reflector contract, which nothing here does or needs to.

## Consequences

- Decimals normalisation (`aggregate::normalize`) and freshness handling (`median_price`'s staleness check) are now each confirmed against Reflector's real, deployed logic, numerically, not just type-checked against a mock shaped to agree with them.
- The fixture is a binary blob checked into the repository: 20,417 bytes, MIT licensed, with its exact source contract, network, fetch date and SHA-256 recorded in `testdata/README.md` so it can be re-fetched or verified later. It is `#[cfg(test)]`-only; nothing in the shipped contract imports or depends on it.
- It is one fixed snapshot of Reflector's logic (`version()` 7, protocol 28), not a live dependency: a future Reflector release could change behaviour this test would not see unless the fixture is refreshed. That trade degrades gracefully — the fixture still proves today's assumptions hold against a real release, which a hand-written mock could never do at all.
- This does not replace the stateful fuzz test's `MockFeed`-based upstream, which exists to explore sequences and edge cases a single real contract's current state cannot exercise on demand (a feed that reverts, one that returns a non-positive price, one that goes stale mid-sequence). The two are complementary: realism from one, coverage from the other.
