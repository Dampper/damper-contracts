//! Pure price math, kept free of storage so it can be unit- and fuzz-tested directly.

use crate::types::{Evidence, Gate, Policy, UNBOUNDED, UNLIMITED};
use soroban_sdk::Vec;

/// Rescale `price` from `from` decimals to `to` decimals.
/// Returns `None` on overflow or if the result would be non-positive.
pub fn normalize(price: i128, from: u32, to: u32) -> Option<i128> {
    let out = if to >= from {
        price.checked_mul(10i128.checked_pow(to - from)?)?
    } else {
        price / 10i128.checked_pow(from - to)?
    };
    (out > 0).then_some(out)
}

/// Median of a small set of prices. Even-length sets average the two middle values
/// (rounding down). Returns `None` for an empty set.
pub fn median(values: &Vec<i128>) -> Option<i128> {
    let n = values.len();
    if n == 0 {
        return None;
    }
    // Insertion sort: source sets are capped at MAX_SOURCES, so O(n^2) is fine
    // and avoids pulling an allocator-backed sort into the contract.
    let mut sorted = values.clone();
    for i in 1..n {
        let mut j = i;
        while j > 0 && sorted.get_unchecked(j - 1) > sorted.get_unchecked(j) {
            let a = sorted.get_unchecked(j - 1);
            let b = sorted.get_unchecked(j);
            sorted.set(j - 1, b);
            sorted.set(j, a);
            j -= 1;
        }
    }
    let mid = n / 2;
    if n % 2 == 1 {
        Some(sorted.get_unchecked(mid))
    } else {
        let lo = sorted.get_unchecked(mid - 1);
        let hi = sorted.get_unchecked(mid);
        // lo + (hi - lo) / 2 cannot overflow for positive sorted inputs
        Some(lo + (hi - lo) / 2)
    }
}

/// Bound `price` to the band the policy allows around `anchor`.
///
/// `elapsed` is the time since the anchor was last moved. The band is
/// `anchor * (1 +/- rate * min(elapsed, window) / 1h)` with the rate in basis points.
/// The result is never less than 1, unconditionally: both `price` and `anchor` are always
/// positive in practice (`normalize`/`median` and this function itself never produce anything
/// else), but the floor does not depend on that holding to still return a sane, positive quote
/// rather than propagate a non-positive one.
///
/// Requires a positive `anchor`: a percentage band only means something around a positive
/// reference price. A non-positive one should therefore never reach here; defensively, this
/// returns the floor of 1 rather than running arithmetic whose sign assumptions do not hold,
/// which coverage-guided fuzzing found could otherwise produce a quote wildly outside
/// `[price, anchor]` (see ADR 0006). The same fuzzing found a second gap with a valid anchor: a
/// non-positive `price` together with `down_bps_per_hour == UNBOUNDED` skipped the only branch
/// that floors the result, so the final floor below is unconditional, not just the down branch's.
pub fn clamp(price: i128, anchor: i128, elapsed: u64, policy: &Policy) -> i128 {
    if anchor <= 0 {
        return 1;
    }
    let secs = elapsed.min(policy.window_secs) as u128;
    let mut out = price;

    if policy.up_bps_per_hour != UNBOUNDED {
        let hi = anchor.saturating_add(band(anchor, policy.up_bps_per_hour, secs));
        out = out.min(hi);
    }
    if policy.down_bps_per_hour != UNBOUNDED {
        // moving down by 100% or more would reach zero; cap at 100%
        let lo = anchor - band(anchor, policy.down_bps_per_hour, secs).min(anchor);
        out = out.max(lo.max(1));
    }
    out.max(1)
}

/// `anchor * rate_bps * secs / (3600 * 10_000)`, done in a single division so short
/// intervals do not round to zero, and saturating instead of overflowing.
fn band(anchor: i128, rate_bps: u32, secs: u128) -> i128 {
    const DEN: i128 = 3600 * 10_000;
    let num = (rate_bps as u128)
        .saturating_mul(secs)
        .min(i128::MAX as u128) as i128;
    match anchor.checked_mul(num) {
        Some(v) => v / DEN,
        None => (anchor / DEN).saturating_mul(num),
    }
}

/// True when moving the price costs at least `min_ratio_bps / 10_000` times what it would let
/// an attacker borrow. Nothing to take, or a price that trading cannot move, is uneconomic.
/// A free (non-positive) cost against something worth taking never is: `set_gate` already
/// rejects `min_ratio_bps == 0`, but without this guard that combination made a free attack
/// against real exposure read as uneconomic anyway (`0 * ratio == cost.saturating_mul(10_000)`
/// when cost is 0 too), which coverage-guided fuzzing found (see ADR 0006).
pub fn uneconomic(cost: i128, exposure: i128, min_ratio_bps: u32) -> bool {
    if cost == UNLIMITED || exposure <= 0 {
        return true;
    }
    if cost <= 0 {
        return false;
    }
    match exposure.checked_mul(min_ratio_bps as i128) {
        Some(required) => cost.saturating_mul(10_000) >= required,
        // exposure so large that the product overflows: not uneconomic
        None => false,
    }
}

/// The policy that applies right now: the admin's policy, with each bounded direction cut to
/// the gate's tight rate unless fresh evidence says an attack in that direction is uneconomic.
pub fn effective_policy(
    policy: &Policy,
    gate: &Gate,
    evidence: Option<&Evidence>,
    now: u64,
) -> Policy {
    let fresh =
        evidence.filter(|e| e.timestamp <= now && now - e.timestamp <= gate.max_evidence_age);
    let pick = |policy_rate: u32, tight: u32, cost: Option<i128>, exposure: Option<i128>| {
        if policy_rate == UNBOUNDED {
            return UNBOUNDED;
        }
        match (cost, exposure) {
            (Some(c), Some(x)) if uneconomic(c, x, gate.min_cost_ratio_bps) => policy_rate,
            _ => policy_rate.min(tight),
        }
    };
    Policy {
        up_bps_per_hour: pick(
            policy.up_bps_per_hour,
            gate.tight_up_bps_per_hour,
            fresh.map(|e| e.up_cost),
            fresh.map(|e| e.up_exposure),
        ),
        down_bps_per_hour: pick(
            policy.down_bps_per_hour,
            gate.tight_down_bps_per_hour,
            fresh.map(|e| e.down_cost),
            fresh.map(|e| e.down_exposure),
        ),
        window_secs: policy.window_secs,
    }
}

/// True when moving from `current` to `new` can only make quotes more cautious, so the change
/// can apply at once (ADR 0008): a bounded direction may only get slower, a free direction must
/// stay free, and the window may only shrink. Binding a free direction is *not* counted as
/// tightening: for a collateral asset that would stop a real crash reaching liquidations.
pub fn policy_no_looser(current: &Policy, new: &Policy) -> bool {
    let direction = |cur: u32, new: u32| {
        if cur == UNBOUNDED {
            new == UNBOUNDED
        } else {
            new <= cur
        }
    };
    direction(current.up_bps_per_hour, new.up_bps_per_hour)
        && direction(current.down_bps_per_hour, new.down_bps_per_hour)
        && new.window_secs <= current.window_secs
}

/// True when `new` can only make the gate fall back to its tight rates more often, or to
/// slower ones: slower tight rates, a higher required cost ratio, or a shorter evidence life.
/// The gate never bounds a free direction, so none of these can block a real move.
pub fn gate_no_looser(current: &Gate, new: &Gate) -> bool {
    new.tight_up_bps_per_hour <= current.tight_up_bps_per_hour
        && new.tight_down_bps_per_hour <= current.tight_down_bps_per_hour
        && new.min_cost_ratio_bps >= current.min_cost_ratio_bps
        && new.max_evidence_age <= current.max_evidence_age
}

/// True when `new` cannot let `lastprice` serve a stale quote for longer than `current` already
/// could, so the change applies at once; a longer grace window is a loosening and is queued
/// like any other.
pub fn quorum_grace_no_looser(current: u64, new: u64) -> bool {
    new <= current
}

/// True unless `new` lifts a pause `current` had in place: pausing, or staying at whatever the
/// pause already was, applies at once; only lifting one is a loosening, and waits out the delay.
pub fn pause_no_looser(current: bool, new: bool) -> bool {
    !current || new
}
