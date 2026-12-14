# Architecture

Damper is one Soroban contract, `damper-guarded-oracle`, plus a test-only mock feed. A lending pool uses it as its oracle: the pool calls `lastprice(asset)` and `decimals()` and nothing else.

```
 pool ──lastprice(asset)──▶ ┌────────────────────── guarded oracle ──────────────────────┐
                            │ 1  read each upstream feed (SEP-40), skip bad ones          │
                            │ 2  drop stale, future-dated, non-positive prices            │
                            │ 3  require min_sources fresh prices, take the median        │
                            │ 4  if the asset has a policy: bound the median around the   │
                            │    stored anchor (needs a seeded anchor, else no price),    │
                            │    at a rate the cost gate may tighten                      │
                            └──────────────┬───────────────────────────▲──────────────────┘
                                           │ reads                      │ poke(asset)
                       upstream feeds ◀────┘          keeper: poke + market evidence
```

## Contract surface

| Function | Caller | What it does |
| --- | --- | --- |
| `__constructor(admin, base, decimals, resolution, max_age, min_sources)` | deployer | Fixes the quote asset, price precision, freshness window and quorum |
| `set_sources(asset, [(upstream, upstream_asset)])` | admin | Sets an asset's upstream feeds (at most 7, at least `min_sources`); reads and stores each feed's decimals. Replacing existing feeds waits out the delay |
| `set_policy(asset, policy)` | admin | Sets how fast the quote may move away from the anchor. A change that is not strictly tighter waits out the delay |
| `seed_anchor(asset)` | admin | Sets the anchor to the current unclamped median. Re-seeding waits out the delay, announcing its price |
| `set_keeper(address)` | admin | Chooses who may call `poke` and `publish_evidence` |
| `set_gate(asset, gate)` | admin | Ties the asset's clamp rate to the keeper's market evidence. A change that is not strictly tighter waits out the delay |
| `propose_admin(new)`, `accept_admin()` | admin, then `new` | Two-step admin transfer |
| `set_delay(secs)` | admin | How long loosening changes wait (default 24 h, at most 30 days); shortening it waits too |
| `apply_change(change)`, `cancel_change(change)` | admin | Apply a queued change once its delay has passed, or drop it |
| `publish_evidence(asset, up_cost, up_exposure, down_cost, down_exposure)` | keeper | Reports what it costs to move the price and what that would unlock |
| `poke(asset)` | keeper | Moves the anchor to the current quote and records it in the history; no-op within 300 s of the last move |
| `lastprice`, `decimals`, `base`, `assets`, `resolution` | anyone | SEP-40 reads |
| `raw_price`, `policy`, `effective_policy`, `gate`, `evidence`, `anchor`, `keeper`, `sources`, `config`, `pending_admin`, `delay`, `pending_change` | anyone | Monitoring views; `effective_policy` is the policy after the gate, `pending_change` a queued change and when it can apply |
| `price(asset, timestamp)`, `prices(asset, records)` | anyone | Historical SEP-40 reads over the last 64 poked quotes: the quote in force at a time, or the newest `records`, newest first ([ADR 0007](adr/0007-bounded-price-history.md)) |

## Events

Every state change emits one event, with the asset as a topic so a listener can follow a single asset. Data is a map of named fields.

| Event | Emitted by | Data |
| --- | --- | --- |
| `sources_set` | `set_sources` | `count` |
| `policy_set` | `set_policy` | `up_bps_per_hour`, `down_bps_per_hour`, `window_secs` |
| `gate_set` | `set_gate` | `tight_up_bps_per_hour`, `tight_down_bps_per_hour`, `min_cost_ratio_bps`, `max_evidence_age` |
| `anchor_seeded` | `seed_anchor` | `price` |
| `poked` | `poke`, only when the anchor moved | `from`, `to`, `after_secs` |
| `evidence_published` | `publish_evidence` | `up_cost`, `up_exposure`, `down_cost`, `down_exposure` |
| `keeper_set` | `set_keeper` (no asset topic) | `keeper` |
| `admin_proposed` | `propose_admin` (no asset topic) | `current`, `proposed` |
| `admin_changed` | `accept_admin` (no asset topic) | `from`, `to` |
| `delay_set` | `set_delay`, or applying a queued delay (no asset topic) | `secs` |
| `change_queued` | a change that has to wait (the change as topic) | `value`, `eta` |
| `change_applied` | `apply_change`, followed by the change's own event | — |
| `change_cancelled` | `cancel_change` | — |

`lastprice` emits nothing. Pools call it on every action, and an event there would add to every user's fee. A call that fails emits nothing, because the whole call is rolled back.

## Pricing

[`lastprice`](contracts/guarded-oracle/src/lib.rs) works in two steps.

**Median** (`median_price`). Each upstream is called with `try_lastprice`, so one that reverts or returns garbage is skipped rather than taking the feed down. A price is kept if it is not in the future, is no older than `max_age`, and is still positive after rescaling from the upstream's decimals to the oracle's. With fewer than `min_sources` survivors the answer is `None`. Otherwise it is the median (the mean of the two middle values for an even count), and the timestamp is the **oldest** price used, so a pool's own staleness check stays conservative.

**Clamp** (`aggregate::clamp`). With a policy, the median is bounded to

```
anchor × (1 + up_rate × min(elapsed, window) / 1h)    upper bound, if up_rate is bounded
anchor × (1 − down_rate × min(elapsed, window) / 1h)  lower bound, if down_rate is bounded, never below 1
```

The rates are the policy's, cut by the **cost gate** when the asset has one. Per direction, a bounded rate stays as set only while fresh evidence says moving the price costs at least `min_cost_ratio_bps / 10_000` times what it unlocks; otherwise it becomes `min(policy rate, tight rate)`. A direction the policy leaves unbounded is never touched. See [ADR 0004](adr/0004-cost-gate-tightens-never-loosens.md).

Here `elapsed` is the time since the anchor last moved and rates are in basis points per hour. The band is computed in one division so short intervals do not round to zero, and saturates instead of overflowing. A policy without a seeded anchor returns `None`.

## Storage

| Key | Storage | Written by |
| --- | --- | --- |
| `Config`, `Assets`, `Keeper`, `PendingAdmin`, `Delay` | instance | constructor, `set_sources`, `set_keeper`, `propose_admin`/`accept_admin`, `set_delay` |
| `Sources(asset)` | persistent | `set_sources` |
| `Policy(asset)` | persistent | `set_policy` |
| `Anchor(asset)` | persistent | `seed_anchor`, `poke` |
| `Gate(asset)` | persistent | `set_gate` |
| `Evidence(asset)` | persistent | `publish_evidence` |
| `History(asset)` | persistent | `poke` (at most 64 records, oldest dropped first) |
| `Pending(change)` | persistent | a change that has to wait; removed when applied or cancelled |

Soroban archives entries whose time-to-live runs out, and a price lookup that touches an archived entry fails. Writes extend the entry they touch, and `poke` extends everything a lookup reads (`keep_alive`), so a running keeper carries the expiry forward. An oracle with no keeper and no admin activity for about 60 days would stop quoting until its entries are restored.

## Roles

- **Admin** chooses sources, policies and the keeper, and seeds anchors. Anything that would loosen an asset's protection is announced and waits out a delay first; the role is handed over in two steps ([ADR 0008](adr/0008-admin-transfer-and-delayed-loosening.md)). Trusted: see the [threat model](THREAT_MODEL.md).
- **Keeper** calls `poke` and `publish_evidence`. Evidence can only tighten the clamp, so a stolen keeper key can move an anchor at the policy's rate and nothing more.
- **Pools and everyone else** only read.

## Decisions

The reasoning behind the main choices is in [`docs/adr`](adr/README.md).
