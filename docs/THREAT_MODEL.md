# Threat model

What each party can and cannot do, and which risks are still open. Damper is unaudited and runs on testnet only.

## What it defends against

A lending pool that reads one price feed lends against whatever that feed says. The reference incident: on 2026-02-22 USTRY was pushed from about $1.06 to $106.74 on a market with almost no volume, the feed Blend's YieldBlox pool used followed it, and the pool lent about $10.2M against collateral worth about 1% of that. Damper's goal is that a price a pool reads cannot rise further or faster than a policy allows, without hiding real drops.

## Parties

| Party | Trust | Can | Cannot |
| --- | --- | --- | --- |
| Admin | trusted | choose sources and policies, seed anchors, set the keeper, hand the role to another address | move a quote past what the policy allows between pokes; call `poke` unless it is also the keeper; loosen an asset's protection, re-seed its anchor or shorten the delay without announcing it on-chain and waiting out the delay first |
| Keeper | trusted to be live, not to be honest | call `poke`, which moves an anchor at most at the policy's rate; publish market evidence | change sources, policies or the keeper; move the anchor faster by poking more often (pokes within 300 s do nothing); make a quote looser than the policy allows by publishing evidence |
| Upstream feeds | untrusted individually, trusted as a majority | report prices | single-handedly set the median while at least three report |
| Pool | consumer | read prices | write anything |
| Anyone | untrusted | read | call any state-changing function |

## Risks and how they are handled

| # | Risk | Status |
| --- | --- | --- |
| 1 | **One feed is manipulated.** | Mitigated while at least three feeds answer: the median ignores a single outlier. If only two answer, the median is their average and one manipulated feed moves it by half; with one, it is that feed. Set `min_sources` to 3 to make the guarantee unconditional, at the price of refusing to quote when a feed drops out. |
| 2 | **Several feeds read the same thin market.** A median follows them. | Mitigated by the anchor clamp: a replay shows the same attack refused. Not eliminated, see 3. Not only hypothetical either: pulling 180 days of real XLM/USDC trade history for [ADR 0005](adr/0005-rates-fitted-to-real-data.md) turned up a recurring resting offer at exactly 1.0 XLM/USDC, nowhere near the real ~0.17–0.18 price, getting hit for a few dollars often enough to print as an hourly bucket's high — a genuine, unmanipulated instance of a thin print that any feed reading raw trade data rather than a volume-weighted price could mistake for the market. |
| 3 | **A pump held for hours.** The clamp slows the quote, and a keeper that keeps poking walks the anchor up at the policy rate. | Reduced. In the replay a 24-hour held pump on a thin market borrows about $122k with the cost gate, against about $350k without it and about $10.8M in the incident. Still open: the gate acts on an estimate, and a market that is deep today can be thinned. The keeper's `hold` rule also applies. |
| 4 | **Anyone pokes to compound the anchor.** Poked every five minutes the anchor reaches 3.3x in a day under a held 5%/hour pump, against 2.2x unpoked. | Closed: `poke` is keeper-only ([ADR 0003](adr/0003-keeper-only-anchor-updates.md)). |
| 5 | **Keeper stops.** | Accepted: the anchor stops moving and quotes get more cautious, never less. |
| 6 | **Keeper key stolen.** | Bounded: the attacker can only poke, at the policy's rate, and can be replaced with `set_keeper`. |
| 7 | **Seeding during a manipulation.** `seed_anchor` takes the unclamped median. | Re-seeding: reduced. A re-seed is queued with the median at queue time and sets exactly that price after the delay, so it is visible in advance and pumping the market when it is applied changes nothing ([ADR 0008](adr/0008-admin-transfer-and-delayed-loosening.md)). An asset's first anchor: open, operational. Seed when the market is calm and check `raw_price` first. |
| 8 | **Quorum lost or all feeds stale.** `lastprice` returns `None`, and a pool that unwraps it reverts every action on that asset, including liquidations. | Reduced: `set_quorum_grace(asset, secs)` lets `lastprice` keep serving the asset's last known quote (the anchor) for up to a bounded, admin-set window after quorum is lost, before falling back to today's fail-closed behaviour. Off by default (0), queued behind the delay like any other loosening, and only has an effect once the asset has a seeded anchor. See [ADR 0009](adr/0009-quorum-grace.md). The keeper still reports `no-quote` as critical once the grace window itself expires. |
| 9 | **A legitimate rally is rate-limited.** Collateral is undervalued for a while. | Accepted: the conservative direction for the pool; the cost falls on borrowers. |
| 10 | **A real crash.** | Handled: collateral policies leave drops unbounded, so liquidations see the real price. |
| 11 | **Storage archived.** Lookups would fail. | Mitigated: `poke` extends every entry a lookup reads. Without a keeper the oracle stops quoting after about 60 days. |
| 12 | **Admin key compromised.** | Reduced. Repointing sources, loosening a policy or gate, binding a free direction, re-seeding an anchor and shortening the delay are all queued, announced with their exact value in a `change_queued` event, and applied no sooner than the delay (24 hours by default, at most 30 days); shortening the delay waits out the current one. That turns a stolen key into a public warning, not an instant loss. It does not prevent misuse: the holder can still apply the change once it is due, cancel the real admin's cancellations, or take the role with `propose_admin`/`accept_admin`, which inherits the queue but no shortcut through it. Preventing misuse needs a multisig or governance contract as the admin, which the two-step transfer makes possible. A pool should watch for `change_queued` (or rely on a keeper that does). See [ADR 0008](adr/0008-admin-transfer-and-delayed-loosening.md). |
| 12a | **Admin key lost.** | Handled while the key still exists in some form: `propose_admin`/`accept_admin` hand the role to a new address, and nothing changes until that address signs, so a mistyped one cannot lock the oracle. A key that is lost outright still cannot be recovered; that needs a multisig admin. |
| 12b | **An admin that tightens to grief.** Tightening applies at once, so the admin can set a policy rate of 0 and freeze a collateral asset's upside at the anchor. | Accepted: the conservative direction for the pool, the cost falls on borrowers, and relaxing it again waits out the delay. Binding a direction the policy leaves free is *not* treated as tightening, because for collateral it would block a real crash from reaching liquidations; that waits too. |
| 13 | **Rounding.** | Handled: the band is one division, saturating, and tested at short intervals and huge anchors. |
| 13a | **`clamp` given a price or anchor that is not positive.** `normalize`/`median` never produce one, so this should never be reached; coverage-guided fuzzing explored the full `i128` domain anyway (the property tests' generators, like real callers, only ever produce positive values) and found two ways a non-positive input made the result wrong: a negative anchor's sign broke the band arithmetic's overflow fallback, landing the quote far outside `[price, anchor]`; a non-positive price with both directions `UNBOUNDED` skipped the only branch that floors the result. | Handled: a non-positive anchor returns the floor of 1 outright, and the floor is now unconditional rather than only the down branch's. See [ADR 0006](adr/0006-coverage-guided-fuzzing.md). |
| 14 | **A malicious upstream that panics or returns a wrong type.** | Handled: `try_lastprice` skips it. |
| 15 | **The keeper publishes false evidence.** | Bounded: evidence can only tighten the clamp. The best a compromised keeper can publish returns the policy rate, which is where the oracle is with no gate. False evidence that looks bad only costs borrowers speed. |
| 16 | **Evidence is out of date.** | Handled: evidence older than `max_evidence_age`, or from the future, counts as missing, and missing evidence gets the tight rate. |
| 17 | **The cost model is wrong.** The keeper estimates cost from the asset's DEX order book and assumes every upstream reads it. | Accepted: if some upstreams read other venues the real cost is higher, so the gate is more cautious than needed. If it understates what an attacker can do (for example by ignoring AMM liquidity that can be pulled), the gate is looser than it should be. Documented in the backend's decision record. |
| 18 | **Absurd magnitudes in evidence.** An exposure large enough that `exposure × ratio` overflows 128 bits (above about 10^38 oracle units). | Handled towards caution: the gate counts the overflow as not uneconomic and uses the tight rate. A cost that large saturates correctly. Property-tested against exact 256-bit arithmetic. |
| 18a | **A zero cost ratio.** `set_gate` already rejects `min_cost_ratio_bps == 0`, so this should never be reached; coverage-guided fuzzing called `uneconomic` directly anyway and found that with a zero ratio, a free (non-positive) cost against real exposure read as *uneconomic* (safe) — a free, profitable attack classified as not worth doing. | Handled: `uneconomic` now treats a non-positive cost against positive exposure as economic unconditionally, independent of `set_gate`'s own validation. See [ADR 0006](adr/0006-coverage-guided-fuzzing.md). |

## Verification

The rules this model relies on are checked, not just argued: the clamp only moves a price towards the anchor, the gate never loosens a policy, a free direction is never bounded, and a failed call changes nothing. They are tested for every input and under random sequences of events; see [TESTING.md](TESTING.md). That is testing, not proof: nothing here has been audited or formally verified.

## Out of scope

Blend's own contracts and parameters, upstream oracle implementations, and the testnet mock feed.
