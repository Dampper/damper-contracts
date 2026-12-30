# Changelog

All notable changes to this repository are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Nothing has been released yet.

## [Unreleased]

### Added

- Guarded SEP-40 oracle: median over up to seven upstream feeds per asset, skipping stale, future-dated, reverting and non-positive prices, with a minimum quorum.
- Per-asset anchor clamp with a policy in basis points per hour and a window cap. Policies fail closed until the anchor is seeded.
- Keeper role: only the keeper (the admin until `set_keeper`) can call `poke`, which is a no-op within 300 seconds of the last move.
- Manipulation-cost gate: `set_gate`, `publish_evidence` (keeper only), `effective_policy`. A bounded direction keeps its policy rate only while fresh evidence says an attack is uneconomic, otherwise it uses a tight rate. It can only tighten and never bounds a free direction.
- Property tests and a stateful fuzz test (`proptest`): the clamp, the gate, the median and the decimals are checked for every input, and the deployed contract's invariants are checked after every step of random operation sequences. A weekly workflow runs a deeper search.
- `cargo-fuzz` targets for the clamp, the gate and `effective_policy`: coverage-guided fuzzing of the same functions, alongside the property tests' random sampling, run weekly. The reference arithmetic the property tests check against moved to `src/reference.rs` so both use the one copy (ADR 0006).
- Historical SEP-40 lookups: `price(asset, timestamp)` returns the quote in force at a time and `prices(asset, records)` the newest records, from a history of the last 64 quotes each `poke` records. `lastprice` does not read it (ADR 0007).
- Two-step admin transfer: `propose_admin(new)`, then `accept_admin()` signed by `new`, with `admin_proposed` and `admin_changed` events.
- A delay on every change that would loosen an asset's protection: replacing sources, a policy or gate change that is not strictly tighter (binding a free direction counts as loosening), re-seeding an anchor, and shortening the delay are queued with their exact value, announced in a `change_queued` event, and applied with `apply_change` no sooner than the delay (24 hours by default, at most 30 days). `cancel_change` drops a queued change; `pending_change` shows it. Setting up a new asset and tightening apply at once, so the constructor and the operator page's setup are unchanged (ADR 0008).
- `set_quorum_grace(asset, secs)`: once an asset loses quorum, `lastprice` may keep serving its last known quote (the anchor) for up to this many seconds before falling back to failing closed, as every asset does by default (0). Raising it is a loosening and is queued behind the delay like any other (ADR 0009).
- Integration test against Reflector's real contract, fetched from a live testnet deployment and run inside the test `Env` with `soroban_sdk::contractimport!` instead of only our own mock feed. Found that Reflector's `set_price` takes its timestamp in milliseconds while `lastprice` returns seconds; this contract was already unaffected, since it only ever reads the latter (ADR 0010).
- `set_paused(asset, paused)`: freezes `lastprice`'s upward band at the anchor immediately, whatever the policy or gate allow, leaving the downward direction untouched so liquidations keep working. Lifting a pause is a loosening and is queued behind the delay like any other (ADR 0011).

### Changed

- soroban-sdk 30 (Protocol 30), built with stellar-cli 30.0.1, which SDK 30 requires. No contract code changed: none of the SDK's breaking changes (integer `#[contracttype]` enums in `panic_with_error!`, `#[contract]` types with fields, duplicate spec names) apply here.

### Fixed

- `clamp` returned a quote far outside `[price, anchor]` for a non-positive anchor, and could return a non-positive quote for a non-positive price when both directions were `UNBOUNDED`. Neither is reachable from a valid contract state (`normalize`/`median` only ever produce positive prices); found by `cargo-fuzz`'s first run, fixed in `aggregate::clamp` (ADR 0006).
- `uneconomic` read a free (non-positive-cost) attack against real exposure as safe when `min_cost_ratio_bps` was 0, already rejected by `set_gate` and so also unreachable; found the same way, fixed in `aggregate::uneconomic`.
- Events for every state change (`sources_set`, `policy_set`, `gate_set`, `anchor_seeded`, `poked`, `evidence_published`, `keeper_set`), so anchor moves and configuration changes can be followed without reading storage. `lastprice` stays silent.
- `poke` extends the expiry of every entry a price lookup reads.
- Replay of the February 2026 YieldBlox exploit against a minimal lending pool, with controls and mutation checks.
- `damper-mock-feed`: admin-settable SEP-40 feed for testnet demos.
- Testnet demo deployment, documented in the README.
- The testnet demo's clamp rate, tight rate and cost ratio, previously placeholders, fitted to 180 days of real XLM/USDC trade history and the backend scanner's own risk tiers (ADR 0005).
