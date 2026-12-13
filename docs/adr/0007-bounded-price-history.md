# 0007. A bounded price history, written by the keeper's pokes

Status: accepted, 2026-12-13

## Context

SEP-40 defines `price(asset, timestamp)` and `prices(asset, records)` for historical reads. Damper returned `None` for both, which was enough for Blend (it only calls `lastprice` and `decimals`) but meant no consumer could get a time-weighted price from Damper itself, and a monitor could not look back at what the oracle quoted without replaying `poked` events.

Any history has to be written by something. A write on every `lastprice` call is not an option: `lastprice` is a read that pools make inside their own transactions, and making it write would add cost and failure modes to every borrow. That leaves `poke`, which already writes the anchor, is keeper-only, and is rate-limited by `MIN_POKE_SECS`, so the number of writes is bounded by design.

## Decision

Each successful `poke` (one that moves the anchor) appends the quote it moved the anchor to, stamped with the ledger time of the poke, to a per-asset history of at most `HISTORY_LEN = 64` records, dropping the oldest once full.

- `prices(asset, records)` returns up to `records` of them, newest first, capped at `HISTORY_LEN`. `None` when nothing is recorded or `records` is 0.
- `price(asset, timestamp)` returns the newest record not after `timestamp`: the quote that was in force then. `None` before the first poke, and before the oldest record still kept, rather than misreporting a later one.
- The history is one persistent entry (`History(asset)`), extended by `keep_alive` with everything else a lookup reads.
- `lastprice` does not read it. The call pools make costs exactly what it did before.

What is recorded is the clamped quote, not the raw median. A consumer averaging Damper's history inherits the same protection as one reading `lastprice`: a pump enters the history no faster than the policy allows. A stolen keeper key can add records only at the rate it can already move the anchor.

Records are stamped with the ledger time of the poke, not the oldest upstream timestamp that `lastprice` reports. The ledger time strictly increases between pokes (they are at least `MIN_POKE_SECS` apart), so the history is strictly ordered and a lookup by time is unambiguous.

## Why 64, and what it costs

Measured with the contract's own test (`cargo test history_cost -- --nocapture`), in soroban-sdk's test environment:

| | Bytes written | Instructions | Write-bytes fee |
| --- | --- | --- | --- |
| `poke`, first record | 548 | 324,476 | 469 stroops |
| `poke`, 64 records (full, and every poke after) | 5,588 | 593,259 | 4,775 stroops |
| `lastprice` | 0 | 126,583 | none |

Each record adds about 80 bytes, because the whole entry is rewritten on every poke. 64 records keep that rewrite near 5 KB and the extra instructions well under 1% of a transaction's limit. The fee figures come from the test environment's default fee schedule, so read them as the relative size of the change, not as a live-network price. Once the history is full, its size stops changing, so further pokes pay no additional rent beyond the TTL extension `poke` already did.

How much time 64 records cover depends on the keeper's cadence, because one is written per poke: about 5.3 hours at one poke every 5 minutes, and about three weeks at the roughly eight-hour cadence the GitHub Actions schedule actually delivers today. A consumer wanting a longer window than that should read `poked` events off-chain instead.

## Alternatives considered

- **One storage entry per slot, with a head index.** Each poke would write one small entry instead of rewriting 5 KB. But every slot would need its TTL extended to keep lookups working, so `keep_alive` would touch 64 entries per poke instead of one, which costs more than it saves.
- **Temporary storage.** An archived history entry would not break `lastprice`, since that call does not read it. But it would silently empty `price`/`prices` after a quiet period, and persistent storage is what every other entry uses.
- **Records at a fixed `resolution` spacing.** SEP-40 describes `resolution` as the feed's tick period, and Reflector stores one record per tick. Damper has no tick: it only writes when the keeper pokes. Inventing ticks would mean interpolating quotes that were never in force. Instead, the history is honest about its spacing: records are irregular, and a time-weighted average over them must weight each record by the gap until the next.

## Consequences

- `price` and `prices` now answer, within the bounds above. `lastprice` is unchanged.
- `poke` writes one more entry and costs more to run: the keeper pays roughly 5 KB of writes per poke once the history is full.
- The deep-fuzz workflow gains a model-based property test (`history_is_ordered_bounded_and_matches_a_model`) with its own case count, since each case wraps the history up to twice, and the stateful test checks ordering and the bound after every step.
