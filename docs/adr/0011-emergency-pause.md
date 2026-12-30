# 0011. Emergency pause: freeze an asset's upside at the anchor, on demand

Status: accepted, 2026-12-30

## Context

Issue #20: if an upstream is found compromised mid-incident, the admin's realistic options today are both poor fits for an emergency. Repointing sources is itself queued behind the delay once an asset already has sources (ADR 0008), so it cannot help during the incident it would be a response to. The alternative — do nothing and wait for the clamp to run its course — leaves the window ADR 0002's clamp always leaves open: an hour or more of room before the band catches up, which is the entire reason the cost gate (ADR 0004) and quorum grace (ADR 0009) both exist for their own failure modes. Nothing existed for "I know right now, not after measuring anything, that this asset's upstream should not be trusted."

A close read of ADR 0008 shows this is *technically* already possible: "the admin can set a policy rate of 0 and freeze a collateral asset's upside at the anchor." Doing it that way has three problems. It overwrites the policy's real rate, so restoring it later means remembering (or recording elsewhere) what it was. It looks, on-chain, exactly like a routine policy change — a keeper or dashboard watching for "this asset is under emergency pause" has nothing distinct to watch for. And it is semantically load-bearing: `set_policy`'s own no-looser rule has to reason about *this* rate change in particular, conflating "an operator decided to run this asset slower" with "an admin hit an emergency stop."

## Decision

A dedicated `set_paused(asset, paused: bool)`. While paused, `lastprice` never quotes above the anchor, whatever the policy and the gate would otherwise allow — the upward band is frozen at zero on top of their result, not instead of it. The downward direction is completely unaffected: a real drop reaches the quote exactly as it would unpaused, so liquidations keep working, the one invariant every mechanism in this contract preserves.

Implementation is almost free, because of that framing: `apply_pause` runs after `apply_gate`, in both `effective_policy` and `lastprice`, and does nothing but `Policy { up_bps_per_hour: 0, ..policy }` when paused. No new arithmetic, nothing added to `aggregate::clamp` — pausing is simply another stage that can only tighten the upward rate, the same shape the gate already has. Capping only the upward direction, even for an asset whose policy already left it `UNBOUNDED`, is deliberate: every policy in this codebase treats the upward direction as the attack an inflated collateral price enables, and a pause that left a policy's free direction free would do nothing for exactly the asset role (collateral) this project exists to protect.

Pausing applies at once — it can only make quotes more cautious, and an emergency response that itself waited a day would defeat the purpose. Lifting a pause is a loosening and is queued behind the delay like any other (`aggregate::pause_no_looser`), so a compromised admin key cannot instantly undo a real admin's incident response.

`PauseSet { asset, paused }` is emitted whenever it takes effect (immediately when pausing, or when a queued unpause is applied), giving a keeper or dashboard the dedicated signal ADR's own policy-rate-0 trick never could.

## Consequences

- The admin now has an immediate, reversible, auditable response to "this upstream should not be trusted right now" that does not touch — and does not require remembering — the asset's actual policy or gate configuration.
- One new admin function, one new view, one new event, one new `Change`/`ChangeValue` variant.
- Pausing an asset whose policy already leaves the upward direction free (a debt-side asset) still freezes it. That is a real behaviour change for that role, not a no-op: the pause is "stop trusting this upstream's rises," which applies whether or not the policy already left that direction free for other reasons. An admin pausing a debt-side asset should know it now also loses the headroom that direction's own policy intentionally left it.
- Threat model row 19 is new: an upstream found compromised mid-incident now has an immediate response, where before the only queued option (repointing sources) could not help during the incident itself. Row 12b's account of "tighten to grief" now names `set_paused` as the dedicated tool, alongside the policy-rate-0 trick it already documented. Row 12's list of what a compromised admin key can still queue (but not skip the delay on) gains lifting a pause. See [docs/THREAT_MODEL.md](../THREAT_MODEL.md).
