# 0008. Two-step admin transfer, and a delay on every change that loosens protection

Status: accepted, 2026-12-14

## Context

The threat model's one remaining open risk with a direct fix was row 12: the admin key. The admin was fixed at construction, so a lost or exposed key could never be rotated. Every admin change also took effect in the same ledger it was signed in. Whoever held the key could repoint an asset's sources, loosen its policy or re-seed its anchor, and a pool reading the oracle got no warning before its protection was gone.

## Decision

### Admin transfer

`propose_admin(new)` (the current admin) records a proposed address. `accept_admin()` (that address) makes it the admin. A newer proposal replaces an older one. Nothing changes until the proposed address signs, so a mistyped address cannot lock the oracle. Events `admin_proposed` and `admin_changed` record both steps.

### What waits, and what does not

A change that can only make quotes more cautious applies at once. Anything else is queued, announced with the exact value it will set, and can only be applied once the delay has passed. The delay is 24 hours by default and at most 30 days.

| Change | Applies at once when | Otherwise |
| --- | --- | --- |
| `set_sources` | the asset has no sources yet | queued |
| `set_policy` | the asset has no policy yet, or the new one is no looser (below) | queued |
| `set_gate` | the asset has no gate yet, or the new one is no looser (below) | queued |
| `seed_anchor` | the asset has no anchor yet | queued, with the median at queue time as the announced price |
| `set_delay` | the new delay is at least the current one | queued behind the current delay |
| `set_keeper` | always | — |

A policy is **no looser** when each bounded direction is at most as fast, each free (`UNBOUNDED`) direction is still free, and the window is at most as long. That is the rule the cost gate already follows ([0004](0004-cost-gate-tightens-never-loosens.md)). Binding a free direction is deliberately not counted as tightening, even though it narrows the band. A collateral policy leaves drops free so that a real crash reaches liquidations ([0002](0002-asymmetric-anchor-clamp.md)), so bounding them is as dangerous to a pool as loosening a rise.

A gate is **no looser** when its tight rates are at most as fast, its required cost ratio at least as high, and its evidence life at most as long. Each of those can only make the gate fall back to its tight rate more often, or to a slower one, and the gate never bounds a free direction, so none of them can block a real move.

A queued change is applied by `apply_change(change)` (admin, from its `eta`) and dropped by `cancel_change(change)` (admin). `pending_change(change)` shows it. Queueing the same change again replaces the value and restarts the delay. `change_queued` (with the value and `eta`), `change_applied` and `change_cancelled` are emitted, and the applied change's own event (`policy_set`, ...) follows `change_applied`, so an indexer sees the same events whether a change waited or not.

A queued re-seed sets exactly the price announced when it was queued, not the median at apply time. A pool watching the queue sees the number it will get. An attacker who pumps the market at the moment the change is applied gains nothing.

`set_keeper` stays immediate. The keeper can only poke at the policy's rate and publish evidence the gate uses only to tighten, so no choice of keeper loosens anything ([0003](0003-keeper-only-anchor-updates.md), [0004](0004-cost-gate-tightens-never-loosens.md)).

The constructor is unchanged, so existing deploy commands and the dashboard's operator page work as before. Setting up a new asset (first sources, policy, gate and anchor) is never delayed.

## What the delay does and does not protect

The delay turns a compromised admin key from an instant loss into a public warning. Every loosening change is visible on-chain, with its exact value and the time it can take effect, for at least the delay. During that time a keeper or indexer can alert, and a pool's own admin can pause borrowing against the asset or switch oracles. Shortening the delay is itself delayed, so the warning period cannot be shortcut.

It does not stop a determined key holder. Someone holding the admin key can cancel the legitimate admin's cancellations, or transfer the admin role away, since `accept_admin` applies at once. The transfer is immediate on purpose. A new admin inherits the queue and its timers and has no way to skip them, so a transfer does not shorten any warning. Making transfer itself wait would also delay rotating away from a lost or exposed key, which is the reason transfer exists. Preventing misuse of the key outright needs a multisig or a governance contract as the admin. The two-step transfer makes it possible to hand the role to one.

The admin can still tighten at once. That is the intended asymmetry, but tightening is not free: a policy rate of 0 on collateral freezes the quote's upside at the anchor, which undervalues borrowers' collateral until it is relaxed, and relaxing it then waits out the delay. That cost falls on borrowers, never on the pool's solvency.

## Consequences

- Threat model row 12 moves from open to reduced. Row 7 (seeding during a manipulation) is now open only for an asset's first anchor.
- Operators lose instant reconfiguration. Re-fitting a rate upward, as [0005](0005-rates-fitted-to-real-data.md) did, now takes a day by default. An operator who wants the old behaviour can set the delay to 0, which is itself queued behind the current delay and recorded on-chain.
- The keeper should watch the queue. damper-backend is the place to alert on `change_queued`.
- Eight new functions and six new events. The wasm grows from 27,327 to 37,616 bytes. No existing function changes its arguments.
