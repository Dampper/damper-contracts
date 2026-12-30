#![no_std]
//! Damper guarded oracle.
//!
//! A SEP-40 price feed that sits between a lending pool and its upstream oracles.
//! It takes the median of several fresh upstream prices, refuses to quote when too few
//! are available, and (per asset, when a policy is set) bounds how fast the quote may
//! move away from a stored anchor price. Collateral assets bound upward moves and let
//! drops through, so a manipulated price cannot be borrowed against while a real crash
//! still reaches the pool and liquidations keep working.

pub mod aggregate;
mod events;
pub mod reference;
mod types;

// the property tests need std, which the contract itself never links
#[cfg(test)]
extern crate std;

#[cfg(test)]
mod fuzz;
#[cfg(test)]
mod reflector_test;
#[cfg(test)]
mod replay;
#[cfg(test)]
mod test;

use soroban_sdk::{
    contract, contractclient, contractimpl, contracttype, panic_with_error, Address, Env, Vec,
};

pub use events::{
    AdminChanged, AdminProposed, AnchorSeeded, ChangeApplied, ChangeCancelled, ChangeQueued,
    DelaySet, EvidencePublished, GateSet, KeeperSet, PauseSet, Poked, PolicySet, QuorumGraceSet,
    SourcesSet,
};
pub use types::{
    Anchor, Asset, AssetStatus, Change, ChangeValue, Config, Evidence, Gate, OracleError, Pending,
    Policy, PriceData, Source, UNBOUNDED, UNLIMITED,
};

pub const MAX_SOURCES: u32 = 7;
const MAX_DECIMALS: u32 = 18;

/// `poke` is a no-op more often than this: moving the anchor resets the elapsed time
/// that widens the band, so unlimited pokes could freeze it.
pub const MIN_POKE_SECS: u64 = 300;
const MAX_WINDOW_SECS: u64 = 7 * 24 * 3600;

/// Most quotes `price` and `prices` remember per asset (ADR 0007). One is recorded per poke
/// that moves the anchor, so this is at least `HISTORY_LEN * MIN_POKE_SECS` of history.
pub const HISTORY_LEN: u32 = 64;

/// How long a change that loosens protection waits before it can be applied, until the admin
/// sets another (ADR 0008).
pub const DEFAULT_DELAY_SECS: u64 = 24 * 3600;
/// The longest delay the admin can set, so a mistaken or hostile value cannot freeze the
/// configuration for good.
pub const MAX_DELAY_SECS: u64 = 30 * 24 * 3600;

pub(crate) const DAY_LEDGERS: u32 = 17_280;
const TTL_THRESHOLD: u32 = 30 * DAY_LEDGERS;
const TTL_EXTEND_TO: u32 = 60 * DAY_LEDGERS;

/// Client for the subset of SEP-40 we read from upstream feeds.
#[contractclient(name = "UpstreamClient")]
pub trait Upstream {
    fn decimals(env: Env) -> u32;
    fn lastprice(env: Env, asset: Asset) -> Option<PriceData>;
}

#[contracttype]
#[derive(Clone)]
pub(crate) enum DataKey {
    Config,
    Assets,
    Sources(Asset),
    Policy(Asset),
    Anchor(Asset),
    Gate(Asset),
    Evidence(Asset),
    Keeper,
    History(Asset),
    PendingAdmin,
    Delay,
    Pending(Change),
    QuorumGrace(Asset),
    Paused(Asset),
}

#[contract]
pub struct GuardedOracle;

#[contractimpl]
impl GuardedOracle {
    pub fn __constructor(
        env: Env,
        admin: Address,
        base: Asset,
        decimals: u32,
        resolution: u32,
        max_age: u64,
        min_sources: u32,
    ) {
        if decimals > MAX_DECIMALS
            || resolution == 0
            || max_age == 0
            || min_sources == 0
            || min_sources > MAX_SOURCES
        {
            panic_with_error!(&env, OracleError::InvalidConfig);
        }
        let config = Config {
            admin,
            base,
            decimals,
            resolution,
            max_age,
            min_sources,
        };
        env.storage().instance().set(&DataKey::Config, &config);
        env.storage()
            .instance()
            .set(&DataKey::Assets, &Vec::<Asset>::new(&env));
    }

    // ---------------------------------------------------------------- admin

    /// Set the upstream feeds for `asset`. Each entry is (upstream oracle, the upstream's
    /// identifier for this asset). Upstream decimals are read and cached when the feeds take
    /// effect. An asset's first feeds apply at once; replacing feeds is queued behind the delay.
    pub fn set_sources(env: Env, asset: Asset, feeds: Vec<(Address, Asset)>) {
        load_config(&env).admin.require_auth();
        if env
            .storage()
            .persistent()
            .has(&DataKey::Sources(asset.clone()))
        {
            build_sources(&env, &feeds); // reject bad feeds now, not when the change is applied
            queue(&env, Change::Sources(asset), ChangeValue::Sources(feeds));
        } else {
            write_sources(&env, &asset, &feeds);
        }
    }

    pub fn sources(env: Env, asset: Asset) -> Vec<Source> {
        env.storage()
            .persistent()
            .get(&DataKey::Sources(asset))
            .unwrap_or(Vec::new(&env))
    }

    /// Set how fast the quote for `asset` may move away from its anchor. A first policy leaves
    /// the asset unquoted until an anchor exists (`seed_anchor`). A change that only tightens
    /// applies at once; anything else is queued behind the delay (`aggregate::policy_no_looser`).
    pub fn set_policy(env: Env, asset: Asset, policy: Policy) {
        load_config(&env).admin.require_auth();
        if policy.window_secs == 0 || policy.window_secs > MAX_WINDOW_SECS {
            panic_with_error!(&env, OracleError::InvalidPolicy);
        }
        match Self::policy(env.clone(), asset.clone()) {
            Some(current) if !aggregate::policy_no_looser(&current, &policy) => {
                queue(&env, Change::Policy(asset), ChangeValue::Policy(policy))
            }
            _ => write_policy(&env, &asset, &policy),
        }
    }

    /// Admin: set the anchor for `asset` to the current unclamped median. This is the one
    /// moment the clamp trusts the upstreams outright, so run it when the market is calm. A
    /// first anchor applies at once; re-seeding bypasses the clamp, so it is queued behind the
    /// delay with the exact price it will set, announced when it is queued.
    pub fn seed_anchor(env: Env, asset: Asset) {
        load_config(&env).admin.require_auth();
        let Some(p) = Self::raw_price(env.clone(), asset.clone()) else {
            panic_with_error!(&env, OracleError::NoPrice);
        };
        if load_anchor(&env, &asset).is_some() {
            queue(&env, Change::Anchor(asset), ChangeValue::Anchor(p.price));
        } else {
            write_seed(&env, &asset, p.price);
        }
    }

    /// Admin: tie `asset`'s clamp rate to the keeper's market evidence (see `Gate`). Without a
    /// gate the policy rate always applies. A first gate, or a change that only tightens one,
    /// applies at once; anything else is queued behind the delay (`aggregate::gate_no_looser`).
    pub fn set_gate(env: Env, asset: Asset, gate: Gate) {
        load_config(&env).admin.require_auth();
        if gate.min_cost_ratio_bps == 0
            || gate.max_evidence_age == 0
            || gate.max_evidence_age > MAX_WINDOW_SECS
        {
            panic_with_error!(&env, OracleError::InvalidGate);
        }
        match Self::gate(env.clone(), asset.clone()) {
            Some(current) if !aggregate::gate_no_looser(&current, &gate) => {
                queue(&env, Change::Gate(asset), ChangeValue::Gate(gate))
            }
            _ => write_gate(&env, &asset, &gate),
        }
    }

    /// Keeper only: report what it costs to move `asset`'s price and what that would let an
    /// attacker borrow. Costs use `UNLIMITED` for a price trading cannot move; exposures are
    /// never negative. Evidence is stamped with the current ledger time and expires after the
    /// gate's `max_evidence_age`.
    pub fn publish_evidence(
        env: Env,
        asset: Asset,
        up_cost: i128,
        up_exposure: i128,
        down_cost: i128,
        down_exposure: i128,
    ) {
        load_keeper(&env).require_auth();
        if up_cost <= 0 || down_cost <= 0 || up_exposure < 0 || down_exposure < 0 {
            panic_with_error!(&env, OracleError::InvalidEvidence);
        }
        events::EvidencePublished {
            asset: asset.clone(),
            up_cost,
            up_exposure,
            down_cost,
            down_exposure,
        }
        .publish(&env);
        let key = DataKey::Evidence(asset);
        let evidence = Evidence {
            up_cost,
            up_exposure,
            down_cost,
            down_exposure,
            timestamp: env.ledger().timestamp(),
        };
        env.storage().persistent().set(&key, &evidence);
        env.storage()
            .persistent()
            .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
    }

    pub fn gate(env: Env, asset: Asset) -> Option<Gate> {
        env.storage().persistent().get(&DataKey::Gate(asset))
    }

    pub fn evidence(env: Env, asset: Asset) -> Option<Evidence> {
        env.storage().persistent().get(&DataKey::Evidence(asset))
    }

    /// The policy that applies right now, after the gate and any pause. `None` when the asset
    /// has no policy.
    pub fn effective_policy(env: Env, asset: Asset) -> Option<Policy> {
        let policy = Self::policy(env.clone(), asset.clone())?;
        let policy = apply_gate(&env, &asset, policy);
        Some(apply_pause(&env, &asset, policy))
    }

    /// Admin: how long, in seconds, `lastprice` may keep serving `asset`'s last known quote
    /// after it loses quorum, before failing closed as every asset does by default (0). Only
    /// takes effect once the asset has a seeded anchor: that is the "last known quote" served,
    /// since every poke moves the anchor to the quote it just computed (ADR 0009). A first
    /// setting, or one that is not longer than the current one, applies at once; a longer grace
    /// is a loosening and is queued behind the delay like any other
    /// (`aggregate::quorum_grace_no_looser`).
    pub fn set_quorum_grace(env: Env, asset: Asset, secs: u64) {
        load_config(&env).admin.require_auth();
        if secs > MAX_WINDOW_SECS {
            panic_with_error!(&env, OracleError::InvalidQuorumGrace);
        }
        match load_quorum_grace_opt(&env, &asset) {
            Some(current) if !aggregate::quorum_grace_no_looser(current, secs) => queue(
                &env,
                Change::QuorumGrace(asset),
                ChangeValue::QuorumGrace(secs),
            ),
            _ => write_quorum_grace(&env, &asset, secs),
        }
    }

    /// Seconds `lastprice` may keep serving `asset`'s last known quote after it loses quorum.
    /// Zero, the default, fails closed at once.
    pub fn quorum_grace(env: Env, asset: Asset) -> u64 {
        load_quorum_grace(&env, &asset)
    }

    /// Admin: pause or unpause `asset`. While paused, `lastprice` never quotes above the
    /// anchor -- the upward band is frozen at zero, on top of whatever the policy and gate
    /// already allow -- but a real drop still reaches the quote exactly as it does unpaused,
    /// so liquidations keep working. Pausing applies at once, whatever is currently queued or
    /// in force; lifting a pause is a loosening and is queued behind the delay like any other
    /// (ADR 0011, `aggregate::pause_no_looser`).
    pub fn set_paused(env: Env, asset: Asset, paused: bool) {
        load_config(&env).admin.require_auth();
        if aggregate::pause_no_looser(load_paused(&env, &asset), paused) {
            write_paused(&env, &asset, paused);
        } else {
            queue(&env, Change::Pause(asset), ChangeValue::Pause(paused));
        }
    }

    /// Whether `asset` is currently paused. False, the default, is unpaused.
    pub fn paused(env: Env, asset: Asset) -> bool {
        load_paused(&env, &asset)
    }

    // ---------------------------------------------------------------- control (ADR 0008)

    /// Admin: propose handing control to `new`. Nothing changes until `new` calls
    /// `accept_admin`, so a mistyped address cannot lock the oracle. A newer proposal replaces
    /// this one; proposing the current admin withdraws it in effect.
    pub fn propose_admin(env: Env, new: Address) {
        let config = load_config(&env);
        config.admin.require_auth();
        env.storage().instance().set(&DataKey::PendingAdmin, &new);
        events::AdminProposed {
            current: config.admin,
            proposed: new,
        }
        .publish(&env);
    }

    /// The proposed address takes control. Changes already queued stay queued: the new admin
    /// can apply or cancel them, but cannot skip their delay.
    pub fn accept_admin(env: Env) {
        let Some(new) = Self::pending_admin(env.clone()) else {
            panic_with_error!(&env, OracleError::NoPendingAdmin);
        };
        new.require_auth();
        let mut config = load_config(&env);
        let old = config.admin;
        config.admin = new.clone();
        env.storage().instance().set(&DataKey::Config, &config);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        events::AdminChanged { from: old, to: new }.publish(&env);
    }

    pub fn pending_admin(env: Env) -> Option<Address> {
        env.storage().instance().get(&DataKey::PendingAdmin)
    }

    /// Seconds a loosening change waits before `apply_change` accepts it.
    pub fn delay(env: Env) -> u64 {
        load_delay(&env)
    }

    /// Admin: set the delay, at most `MAX_DELAY_SECS`. Lengthening it applies at once;
    /// shortening it is itself queued behind the current delay.
    pub fn set_delay(env: Env, secs: u64) {
        load_config(&env).admin.require_auth();
        if secs > MAX_DELAY_SECS {
            panic_with_error!(&env, OracleError::InvalidDelay);
        }
        if secs >= load_delay(&env) {
            write_delay(&env, secs);
        } else {
            queue(&env, Change::Delay, ChangeValue::Delay(secs));
        }
    }

    /// The change queued for `change`, if any, with the time it can be applied.
    pub fn pending_change(env: Env, change: Change) -> Option<Pending> {
        env.storage().persistent().get(&DataKey::Pending(change))
    }

    /// Admin: apply a queued change once its delay has passed. It writes exactly the value
    /// announced when it was queued.
    pub fn apply_change(env: Env, change: Change) {
        load_config(&env).admin.require_auth();
        let Some(pending) = Self::pending_change(env.clone(), change.clone()) else {
            panic_with_error!(&env, OracleError::NotQueued);
        };
        if env.ledger().timestamp() < pending.eta {
            panic_with_error!(&env, OracleError::TooEarly);
        }
        env.storage()
            .persistent()
            .remove(&DataKey::Pending(change.clone()));
        events::ChangeApplied {
            change: change.clone(),
        }
        .publish(&env);
        write_change(&env, change, pending.value);
    }

    /// Admin: drop a queued change before it is applied.
    pub fn cancel_change(env: Env, change: Change) {
        load_config(&env).admin.require_auth();
        let key = DataKey::Pending(change.clone());
        if !env.storage().persistent().has(&key) {
            panic_with_error!(&env, OracleError::NotQueued);
        }
        env.storage().persistent().remove(&key);
        events::ChangeCancelled { change }.publish(&env);
    }

    /// Admin: set the address allowed to call `poke`. Until set, it is the admin.
    pub fn set_keeper(env: Env, keeper: Address) {
        load_config(&env).admin.require_auth();
        env.storage().instance().set(&DataKey::Keeper, &keeper);
        events::KeeperSet { keeper }.publish(&env);
    }

    pub fn keeper(env: Env) -> Address {
        load_keeper(&env)
    }

    /// Keeper only: move the anchor to the current clamped quote, so the anchor tracks real
    /// price changes at the policy's rate. Calls closer together than `MIN_POKE_SECS` do
    /// nothing.
    ///
    /// This is not permissionless on purpose. Each poke moves the anchor to the quote, so
    /// whoever pokes controls how fast it compounds. Poked every five minutes under a held
    /// 5%/hour pump, the anchor reaches 3.3x in a day; unpoked, the band stops at the
    /// window and the quote at 2.2x. An attacker must not be able to choose the former.
    /// If the keeper stops, the anchor goes stale, which only makes quotes more cautious.
    pub fn poke(env: Env, asset: Asset) {
        load_keeper(&env).require_auth();
        let Some(anchor) = load_anchor(&env, &asset) else {
            panic_with_error!(&env, OracleError::NoPrice);
        };
        let after_secs = env.ledger().timestamp().saturating_sub(anchor.timestamp);
        if after_secs < MIN_POKE_SECS {
            return;
        }
        let Some(quote) = Self::lastprice(env.clone(), asset.clone()) else {
            panic_with_error!(&env, OracleError::NoPrice);
        };
        store_anchor(&env, &asset, quote.price);
        record_history(&env, &asset, quote.price);
        events::Poked {
            asset: asset.clone(),
            from: anchor.price,
            to: quote.price,
            after_secs,
        }
        .publish(&env);
        keep_alive(&env, &asset);
    }

    pub fn policy(env: Env, asset: Asset) -> Option<Policy> {
        env.storage().persistent().get(&DataKey::Policy(asset))
    }

    pub fn anchor(env: Env, asset: Asset) -> Option<Anchor> {
        load_anchor(&env, &asset)
    }

    /// The median before any clamp, for monitoring and for `seed_anchor`.
    pub fn raw_price(env: Env, asset: Asset) -> Option<PriceData> {
        median_price(&env, asset)
    }

    pub fn config(env: Env) -> Config {
        load_config(&env)
    }

    // ---------------------------------------------------------------- SEP-40

    pub fn base(env: Env) -> Asset {
        load_config(&env).base
    }

    pub fn assets(env: Env) -> Vec<Asset> {
        env.storage().instance().get(&DataKey::Assets).unwrap()
    }

    pub fn decimals(env: Env) -> u32 {
        load_config(&env).decimals
    }

    pub fn resolution(env: Env) -> u32 {
        load_config(&env).resolution
    }

    /// The quote that was in force at `timestamp`: the newest recorded quote not after it.
    /// Quotes are recorded when the keeper pokes, stamped with the ledger time of the poke, so
    /// a lookup between pokes returns the earlier one; check its timestamp before trusting it
    /// as current. `None` before the first poke or before the oldest quote still kept.
    pub fn price(env: Env, asset: Asset, timestamp: u64) -> Option<PriceData> {
        let mut found = None;
        for p in load_history(&env, &asset).iter() {
            if p.timestamp > timestamp {
                break;
            }
            found = Some(p);
        }
        found
    }

    /// The last `records` recorded quotes, newest first, at most `HISTORY_LEN`. `None` when
    /// none are recorded or `records` is 0.
    pub fn prices(env: Env, asset: Asset, records: u32) -> Option<Vec<PriceData>> {
        let history = load_history(&env, &asset);
        let n = history.len();
        if records == 0 || n == 0 {
            return None;
        }
        let mut out = Vec::new(&env);
        for i in 0..records.min(n) {
            out.push_back(history.get_unchecked(n - 1 - i));
        }
        Some(out)
    }

    /// The median of fresh upstream prices, bounded by the asset's policy when it has one.
    /// `None` when too few upstreams answer and quorum grace does not cover it (the default:
    /// zero, failing closed at once), or when a policy exists but no anchor has been seeded.
    /// The returned timestamp is the oldest price used, so staleness checks downstream stay
    /// conservative.
    pub fn lastprice(env: Env, asset: Asset) -> Option<PriceData> {
        let Some(policy) = Self::policy(env.clone(), asset.clone()) else {
            return median_price(&env, asset);
        };
        match median_price(&env, asset.clone()) {
            Some(median) => {
                let anchor = load_anchor(&env, &asset)?;
                let elapsed = env.ledger().timestamp().saturating_sub(anchor.timestamp);
                let policy = apply_gate(&env, &asset, policy);
                let policy = apply_pause(&env, &asset, policy);
                let price = aggregate::clamp(median.price, anchor.price, elapsed, &policy);
                Some(PriceData {
                    price,
                    timestamp: median.timestamp,
                })
            }
            // quorum lost: serve the last known quote for up to the asset's grace window,
            // never further back than it (see `set_quorum_grace`, ADR 0009).
            None => {
                let grace = load_quorum_grace(&env, &asset);
                if grace == 0 {
                    return None;
                }
                let anchor = load_anchor(&env, &asset)?;
                let age = env.ledger().timestamp().saturating_sub(anchor.timestamp);
                (age <= grace).then_some(PriceData {
                    price: anchor.price,
                    timestamp: anchor.timestamp,
                })
            }
        }
    }

    /// Everything a keeper reads for one asset, in one call instead of the seven separate
    /// `policy`/`effective_policy`/`anchor`/`raw_price`/`lastprice`/`gate`/`evidence` reads
    /// damper-backend's keeper otherwise simulates every pass (issue #21).
    pub fn status(env: Env, asset: Asset) -> AssetStatus {
        (
            Self::policy(env.clone(), asset.clone()),
            Self::effective_policy(env.clone(), asset.clone()),
            Self::anchor(env.clone(), asset.clone()),
            Self::raw_price(env.clone(), asset.clone()),
            Self::lastprice(env.clone(), asset.clone()),
            Self::gate(env.clone(), asset.clone()),
            Self::evidence(env, asset),
        )
    }
}

/// Median of all fresh upstream prices, or `None` if fewer than `min_sources`
/// upstreams returned a usable price.
fn median_price(env: &Env, asset: Asset) -> Option<PriceData> {
    let config = load_config(env);
    let sources: Vec<Source> = env.storage().persistent().get(&DataKey::Sources(asset))?;
    let now = env.ledger().timestamp();

    let mut prices = Vec::new(env);
    let mut oldest = u64::MAX;
    for source in sources.iter() {
        let client = UpstreamClient::new(env, &source.oracle);
        // A reverting or malformed upstream must not take the whole feed down.
        let Ok(Ok(Some(p))) = client.try_lastprice(&source.asset) else {
            continue;
        };
        if p.timestamp > now || now - p.timestamp > config.max_age {
            continue;
        }
        let Some(normalized) = aggregate::normalize(p.price, source.decimals, config.decimals)
        else {
            continue;
        };
        prices.push_back(normalized);
        oldest = oldest.min(p.timestamp);
    }

    if prices.len() < config.min_sources {
        return None;
    }
    aggregate::median(&prices).map(|price| PriceData {
        price,
        timestamp: oldest,
    })
}

/// Everything a price lookup reads must outlive a quiet period, or pools would revert once
/// an entry is archived. The keeper's regular pokes carry the expiry forward.
fn keep_alive(env: &Env, asset: &Asset) {
    let persistent = env.storage().persistent();
    for key in [
        DataKey::Sources(asset.clone()),
        DataKey::Policy(asset.clone()),
        DataKey::Anchor(asset.clone()),
        DataKey::Gate(asset.clone()),
        DataKey::Evidence(asset.clone()),
        DataKey::History(asset.clone()),
        DataKey::QuorumGrace(asset.clone()),
        DataKey::Paused(asset.clone()),
    ] {
        if persistent.has(&key) {
            persistent.extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
        }
    }
    env.storage()
        .instance()
        .extend_ttl(TTL_THRESHOLD, TTL_EXTEND_TO);
}

fn load_keeper(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&DataKey::Keeper)
        .unwrap_or_else(|| load_config(env).admin)
}

fn apply_gate(env: &Env, asset: &Asset, policy: Policy) -> Policy {
    let Some(gate) = env
        .storage()
        .persistent()
        .get::<_, Gate>(&DataKey::Gate(asset.clone()))
    else {
        return policy;
    };
    let evidence: Option<Evidence> = env
        .storage()
        .persistent()
        .get(&DataKey::Evidence(asset.clone()));
    aggregate::effective_policy(&policy, &gate, evidence.as_ref(), env.ledger().timestamp())
}

/// While `asset` is paused, freeze its upward band at zero, on top of whatever the policy and
/// gate already produced -- never looser than either, regardless of what they allow.
fn apply_pause(env: &Env, asset: &Asset, policy: Policy) -> Policy {
    if load_paused(env, asset) {
        Policy {
            up_bps_per_hour: 0,
            ..policy
        }
    } else {
        policy
    }
}

fn load_anchor(env: &Env, asset: &Asset) -> Option<Anchor> {
    env.storage()
        .persistent()
        .get(&DataKey::Anchor(asset.clone()))
}

fn store_anchor(env: &Env, asset: &Asset, price: i128) {
    let key = DataKey::Anchor(asset.clone());
    let anchor = Anchor {
        price,
        timestamp: env.ledger().timestamp(),
    };
    env.storage().persistent().set(&key, &anchor);
    env.storage()
        .persistent()
        .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
}

fn load_quorum_grace_opt(env: &Env, asset: &Asset) -> Option<u64> {
    env.storage()
        .persistent()
        .get(&DataKey::QuorumGrace(asset.clone()))
}

fn load_quorum_grace(env: &Env, asset: &Asset) -> u64 {
    load_quorum_grace_opt(env, asset).unwrap_or(0)
}

fn write_quorum_grace(env: &Env, asset: &Asset, secs: u64) {
    events::QuorumGraceSet {
        asset: asset.clone(),
        secs,
    }
    .publish(env);
    let key = DataKey::QuorumGrace(asset.clone());
    env.storage().persistent().set(&key, &secs);
    env.storage()
        .persistent()
        .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
}

fn load_paused(env: &Env, asset: &Asset) -> bool {
    env.storage()
        .persistent()
        .get(&DataKey::Paused(asset.clone()))
        .unwrap_or(false)
}

fn write_paused(env: &Env, asset: &Asset, paused: bool) {
    events::PauseSet {
        asset: asset.clone(),
        paused,
    }
    .publish(env);
    let key = DataKey::Paused(asset.clone());
    env.storage().persistent().set(&key, &paused);
    env.storage()
        .persistent()
        .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
}

fn load_delay(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::Delay)
        .unwrap_or(DEFAULT_DELAY_SECS)
}

/// Queue `value` for `change`, replacing anything already queued for it, or write it at once
/// when the delay is zero.
fn queue(env: &Env, change: Change, value: ChangeValue) {
    let delay = load_delay(env);
    if delay == 0 {
        return write_change(env, change, value);
    }
    let eta = env.ledger().timestamp().saturating_add(delay);
    let key = DataKey::Pending(change.clone());
    env.storage().persistent().set(
        &key,
        &Pending {
            value: value.clone(),
            eta,
        },
    );
    env.storage()
        .persistent()
        .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
    events::ChangeQueued { change, value, eta }.publish(env);
}

fn write_change(env: &Env, change: Change, value: ChangeValue) {
    match (change, value) {
        (Change::Sources(asset), ChangeValue::Sources(feeds)) => write_sources(env, &asset, &feeds),
        (Change::Policy(asset), ChangeValue::Policy(policy)) => write_policy(env, &asset, &policy),
        (Change::Gate(asset), ChangeValue::Gate(gate)) => write_gate(env, &asset, &gate),
        (Change::Anchor(asset), ChangeValue::Anchor(price)) => write_seed(env, &asset, price),
        (Change::Delay, ChangeValue::Delay(secs)) => write_delay(env, secs),
        (Change::QuorumGrace(asset), ChangeValue::QuorumGrace(secs)) => {
            write_quorum_grace(env, &asset, secs)
        }
        (Change::Pause(asset), ChangeValue::Pause(paused)) => write_paused(env, &asset, paused),
        _ => unreachable!("queue only pairs a change with its own kind of value"),
    }
}

/// Validated sources, with each upstream's decimals read now.
fn build_sources(env: &Env, feeds: &Vec<(Address, Asset)>) -> Vec<Source> {
    if feeds.is_empty() {
        panic_with_error!(env, OracleError::NoSources);
    }
    if feeds.len() > MAX_SOURCES {
        panic_with_error!(env, OracleError::TooManySources);
    }
    if feeds.len() < load_config(env).min_sources {
        panic_with_error!(env, OracleError::InvalidConfig);
    }
    let mut sources = Vec::new(env);
    for (oracle, upstream_asset) in feeds.iter() {
        let decimals = UpstreamClient::new(env, &oracle).decimals();
        if decimals > MAX_DECIMALS {
            panic_with_error!(env, OracleError::DecimalsOutOfRange);
        }
        sources.push_back(Source {
            oracle,
            asset: upstream_asset,
            decimals,
        });
    }
    sources
}

fn write_sources(env: &Env, asset: &Asset, feeds: &Vec<(Address, Asset)>) {
    let sources = build_sources(env, feeds);
    let key = DataKey::Sources(asset.clone());
    env.storage().persistent().set(&key, &sources);
    env.storage()
        .persistent()
        .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);

    events::SourcesSet {
        asset: asset.clone(),
        count: sources.len(),
    }
    .publish(env);

    let mut assets: Vec<Asset> = env.storage().instance().get(&DataKey::Assets).unwrap();
    if !assets.contains(asset) {
        assets.push_back(asset.clone());
        env.storage().instance().set(&DataKey::Assets, &assets);
    }
    env.storage()
        .instance()
        .extend_ttl(TTL_THRESHOLD, TTL_EXTEND_TO);
}

fn write_policy(env: &Env, asset: &Asset, policy: &Policy) {
    events::PolicySet {
        asset: asset.clone(),
        up_bps_per_hour: policy.up_bps_per_hour,
        down_bps_per_hour: policy.down_bps_per_hour,
        window_secs: policy.window_secs,
    }
    .publish(env);
    let key = DataKey::Policy(asset.clone());
    env.storage().persistent().set(&key, policy);
    env.storage()
        .persistent()
        .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
}

fn write_gate(env: &Env, asset: &Asset, gate: &Gate) {
    events::GateSet {
        asset: asset.clone(),
        tight_up_bps_per_hour: gate.tight_up_bps_per_hour,
        tight_down_bps_per_hour: gate.tight_down_bps_per_hour,
        min_cost_ratio_bps: gate.min_cost_ratio_bps,
        max_evidence_age: gate.max_evidence_age,
    }
    .publish(env);
    let key = DataKey::Gate(asset.clone());
    env.storage().persistent().set(&key, gate);
    env.storage()
        .persistent()
        .extend_ttl(&key, TTL_THRESHOLD, TTL_EXTEND_TO);
}

fn write_seed(env: &Env, asset: &Asset, price: i128) {
    store_anchor(env, asset, price);
    events::AnchorSeeded {
        asset: asset.clone(),
        price,
    }
    .publish(env);
}

fn write_delay(env: &Env, secs: u64) {
    env.storage().instance().set(&DataKey::Delay, &secs);
    events::DelaySet { secs }.publish(env);
}

fn load_history(env: &Env, asset: &Asset) -> Vec<PriceData> {
    env.storage()
        .persistent()
        .get(&DataKey::History(asset.clone()))
        .unwrap_or(Vec::new(env))
}

/// Oldest first. Pokes are at least `MIN_POKE_SECS` apart, so timestamps strictly increase.
/// The caller extends the entry's TTL through `keep_alive`.
fn record_history(env: &Env, asset: &Asset, price: i128) {
    let mut history = load_history(env, asset);
    if history.len() >= HISTORY_LEN {
        history.pop_front();
    }
    history.push_back(PriceData {
        price,
        timestamp: env.ledger().timestamp(),
    });
    env.storage()
        .persistent()
        .set(&DataKey::History(asset.clone()), &history);
}

fn load_config(env: &Env) -> Config {
    env.storage().instance().get(&DataKey::Config).unwrap()
}
