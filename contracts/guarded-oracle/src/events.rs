//! Events: what an indexer, a dashboard or an auditor can learn without reading storage.
//!
//! Every change to what the oracle quotes, and every change to who controls it, emits one
//! event. Each carries the asset (where there is one) as a topic so a listener can follow a
//! single asset, and its data is a map of named fields. `lastprice` emits nothing: it is a
//! view that pools call on every action, and an event there would cost every user a fee.
use soroban_sdk::{contractevent, Address};

use crate::types::{Asset, Change, ChangeValue};

/// Admin replaced the upstream feeds for an asset.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourcesSet {
    #[topic]
    pub asset: Asset,
    pub count: u32,
}

/// Admin set the clamp rates for an asset.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicySet {
    #[topic]
    pub asset: Asset,
    pub up_bps_per_hour: u32,
    pub down_bps_per_hour: u32,
    pub window_secs: u64,
}

/// Admin set the cost gate for an asset.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GateSet {
    #[topic]
    pub asset: Asset,
    pub tight_up_bps_per_hour: u32,
    pub tight_down_bps_per_hour: u32,
    pub min_cost_ratio_bps: u32,
    pub max_evidence_age: u64,
}

/// Admin changed who may poke and publish evidence.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeeperSet {
    pub keeper: Address,
}

/// Admin set how long, after `asset` loses quorum, `lastprice` may still serve its last known
/// quote before failing closed like today. Zero (the default) fails closed at once.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuorumGraceSet {
    #[topic]
    pub asset: Asset,
    pub secs: u64,
}

/// Admin paused or unpaused `asset`: while paused, `lastprice` never quotes above the anchor,
/// whatever the policy or gate would otherwise allow, though a real drop still reaches it.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PauseSet {
    #[topic]
    pub asset: Asset,
    pub paused: bool,
}

/// Admin set an asset's anchor to the current unclamped median: the one moment the clamp
/// trusts the upstreams outright.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnchorSeeded {
    #[topic]
    pub asset: Asset,
    pub price: i128,
}

/// The keeper moved an asset's anchor to the clamped quote. Only emitted when the anchor
/// actually moved: a poke inside the minimum interval does nothing and says nothing.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Poked {
    #[topic]
    pub asset: Asset,
    pub from: i128,
    pub to: i128,
    /// Seconds the old anchor had stood.
    pub after_secs: u64,
}

/// The keeper reported what moving an asset's price costs and what it would unlock.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidencePublished {
    #[topic]
    pub asset: Asset,
    pub up_cost: i128,
    pub up_exposure: i128,
    pub down_cost: i128,
    pub down_exposure: i128,
}

/// The admin proposed handing control to another address, which must accept before anything
/// changes. A newer proposal replaces this one.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminProposed {
    pub current: Address,
    pub proposed: Address,
}

/// The proposed address accepted: it is now the admin.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminChanged {
    pub from: Address,
    pub to: Address,
}

/// The delay that loosening changes wait out took effect.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DelaySet {
    pub secs: u64,
}

/// A change that would loosen protection was queued. It can be applied from `eta` and
/// cancelled until then: the window in which a keeper alerts and a pool can react.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeQueued {
    #[topic]
    pub change: Change,
    pub value: ChangeValue,
    pub eta: u64,
}

/// A queued change was applied. The change's own event (`policy_set`, ...) follows.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeApplied {
    #[topic]
    pub change: Change,
}

/// A queued change was cancelled before it was applied.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeCancelled {
    #[topic]
    pub change: Change,
}
