# 0009. Quorum grace: a bounded fallback when an asset loses quorum

Status: accepted, 2026-12-29

## Context

Threat model row 8: when too few upstreams answer, `lastprice` returns `None`. Blend unwraps it, so every pool action on that asset reverts, liquidations included. The row was marked open and deliberate — refusing to quote is safer than quoting a price built from one feed — but it was never compared against the alternative, and it is the single open design question the contracts README has led with since the YieldBlox replay was written.

A momentary quorum loss is not hypothetical: a feed's RPC node restarting, or one upstream falling behind during a protocol upgrade, can drop below `min_sources` for a few minutes without anything being manipulated. Failing every pool action closed for that whole window, including a liquidation that would otherwise keep the pool solvent, is a real cost the asymmetric clamp was built specifically to avoid on the price side.

## Decision

Compared two options:

- **Fail closed, as today.** No change. Simple, and the conservative default: with no upstreams answering, there is no basis to quote anything, and a stale price loosely defended is worse than no price at all if the staleness is actually sustained manipulation.
- **Serve the last known quote for a bounded window, then fail closed.** Once the window passes without quorum returning, the asset reverts to today's behaviour. The "last known quote" is the stored anchor, which is already exactly that: every `poke` sets the anchor to the clamped quote it just computed, and `seed_anchor` sets it to the one moment the clamp trusts the upstreams outright. Serving it back out is not inventing a number; it is repeating the last one the oracle already vouched for.

Chose the second, but **off by default**. `set_quorum_grace(asset, secs)` sets how long, in seconds, `lastprice` may keep serving the anchor after quorum is lost, before failing closed exactly as before. Zero — unchanged from today, and what every asset has until an operator opts in — fails closed at once. The setting only has an effect once the asset has a seeded anchor; without one there is still no "last known quote" to fall back to, and the asset behaves exactly as it does today.

It follows the same no-looser rule as everything else in [0008](0008-admin-transfer-and-delayed-loosening.md): a first setting, or one that is not longer than the current one, applies at once; a longer grace is a loosening and is queued behind the delay (`aggregate::quorum_grace_no_looser`). Capped at the same `MAX_WINDOW_SECS` (7 days) the clamp's own window is, so a mistaken or hostile value cannot turn a quorum outage into an indefinite stale quote.

## Why the anchor, and not something looser

An alternative would hold the last *raw* median, before any clamp, and serve that back. Rejected: the raw median is exactly the number the clamp exists to not trust outright between pokes, and reusing it during an outage would let a pump that happens to coincide with a quorum loss (a manipulated feed staying up while honest ones drop out) through at full strength, which is the opposite of what the rest of this contract is for. The anchor is already clamp-tested; the fallback inherits that for free.

## Consequences

- Threat model row 8 moves from open to reduced, in the same shape as the other rows this design favours: the oracle still cannot invent a price nobody sent, it can only choose how long to keep repeating the last one it already trusted, for a bounded time, under the same delay that guards every other loosening.
- A pool that depends on quorum grace during a real, sustained outage is trusting a price that is, by construction, increasingly old. The keeper should alert while an asset is inside its grace window (`no-quote` already fires once it expires); extending that alert to cover "serving on quorum grace" is tracked as backend follow-up.
- The stateful property fuzz test (`fuzz.rs`) does not yet exercise `set_quorum_grace` as an operation of its own; it only keeps the match over `ChangeValue` exhaustive. Fuzzing the setting itself, and the fallback path through `lastprice`, is left for a follow-up rather than bundled into an already-large change.
- One new admin function, one new view, one new event. `Change`/`ChangeValue` grow a variant each, which is why the stateful fuzz harness needed the (unreachable, for now) match arm above.
