#![cfg(test)]
//! Integration test against Reflector's real contract, not our own mock (issue #15).
//!
//! `contracts/mock-feed` already proves "an admin-settable SEP-40 feed can back the oracle".
//! What it cannot prove is whether this crate's assumptions about an upstream -- baked into
//! every other test through `crate::test::MockFeed` (always 7 decimals, a one-call
//! `set(asset, price, timestamp)`) -- actually hold against Reflector. This test runs
//! Reflector's own, real bytecode, fetched from a live testnet deployment (see
//! `testdata/README.md`), inside the test `Env`, and checks decimals normalisation and
//! freshness handling against it directly, through the same `UpstreamClient` the contract
//! itself uses for every upstream.

use crate::test::{setup, MAX_AGE, NOW};
use crate::{Asset as DamperAsset, Policy, UNBOUNDED};
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    vec, Address, Bytes, Env, Symbol,
};

mod reflector {
    soroban_sdk::contractimport!(file = "testdata/reflector_pulse_v7.1.0.wasm");
}

const USTRY: &str = "USTRY"; // an `Other` symbol asset: the shape Reflector's CEX feed uses

/// A live Reflector instance inside the test `Env`, configured the way an operator's one-time
/// `config` call would be at deploy time, with one asset and Reflector's real decimals: 14,
/// not the 7 every other test's mock uses.
fn reflector(env: &Env) -> reflector::Client<'static> {
    let id = env.register(reflector::WASM, ());
    let client = reflector::Client::new(env, &id);
    client.config(&reflector::ConfigData {
        admin: Address::generate(env),
        assets: vec![&env, reflector::Asset::Other(Symbol::new(env, USTRY))],
        base_asset: reflector::Asset::Other(Symbol::new(env, "USD")),
        cache_size: 12,
        decimals: 14,
        fee_config: reflector::FeeConfig::None,
        history_retention_period: 0,
        resolution: 300,
    });
    client
}

/// Reflector batches updates by position in `config`'s `assets` list with a bitmask; we only
/// ever configure one asset, at index 0, so the mask is always a single set bit. `set_price`
/// takes its timestamp in milliseconds and stores (and later returns, from `lastprice`) the
/// same instant in seconds -- found by running this very test against the real contract and
/// seeing its `lastprice` come back a thousand times smaller than what we had just set.
fn set_price(env: &Env, client: &reflector::Client, price: i128, timestamp_secs: u64) {
    client.set_price(
        &reflector::PriceUpdate {
            mask: Bytes::from_array(env, &[1u8]),
            prices: vec![env, price],
        },
        &(timestamp_secs * 1000),
    );
}

fn ustry(env: &Env) -> DamperAsset {
    DamperAsset::Other(Symbol::new(env, USTRY))
}

fn collateral_policy() -> Policy {
    Policy {
        up_bps_per_hour: 500,
        down_bps_per_hour: UNBOUNDED,
        window_secs: 86_400,
    }
}

#[test]
fn reflectors_own_lastprice_round_trips_through_its_real_contract() {
    let s = setup(1);
    let client = reflector(&s.env);
    set_price(&s.env, &client, 106_000_000_000_000, NOW); // $1.06 at Reflector's real 14 decimals
    assert_eq!(
        client.lastprice(&reflector::Asset::Other(Symbol::new(&s.env, USTRY))),
        Some(reflector::PriceData {
            price: 106_000_000_000_000,
            timestamp: NOW,
        }),
        "the set_price mask/bitmask encoding did not land where we think it did"
    );
}

#[test]
fn damper_normalises_reflectors_real_decimals_correctly() {
    let s = setup(1); // this oracle quotes at 7 decimals (see crate::test::setup)
    let client = reflector(&s.env);
    set_price(&s.env, &client, 106_000_000_000_000, NOW); // $1.06 at Reflector's 14 decimals

    s.oracle.set_sources(
        &s.asset,
        &vec![&s.env, (client.address.clone(), ustry(&s.env))],
    );

    let p = s.oracle.lastprice(&s.asset).unwrap();
    assert_eq!(
        p.price, 10_600_000,
        "want $1.06 at our 7 decimals, got {}",
        p.price
    );
}

#[test]
fn damper_treats_a_stale_reflector_price_as_no_quorum() {
    let s = setup(1);
    let client = reflector(&s.env);
    set_price(&s.env, &client, 106_000_000_000_000, NOW);
    s.oracle.set_sources(
        &s.asset,
        &vec![&s.env, (client.address.clone(), ustry(&s.env))],
    );
    assert!(
        s.oracle.lastprice(&s.asset).is_some(),
        "fresh: should quote"
    );

    s.env.ledger().set_timestamp(NOW + MAX_AGE + 1);
    assert_eq!(
        s.oracle.lastprice(&s.asset),
        None,
        "Reflector's own timestamp, once stale by our config, must still sink the quote"
    );
}

#[test]
fn the_clamp_runs_unchanged_against_a_real_reflector_pump() {
    // The YieldBlox shape, replayed against Reflector's real contract instead of a mock feed:
    // a single upstream pumped 100x is still bounded by the anchor clamp.
    let s = setup(1);
    let client = reflector(&s.env);
    set_price(&s.env, &client, 106_000_000_000_000, NOW); // $1.06
    s.oracle.set_sources(
        &s.asset,
        &vec![&s.env, (client.address.clone(), ustry(&s.env))],
    );
    s.oracle.set_policy(&s.asset, &collateral_policy());
    s.oracle.seed_anchor(&s.asset); // anchor = $1.06, normalised from Reflector's 14 decimals

    s.env.ledger().set_timestamp(NOW + 300);
    set_price(&s.env, &client, 10_600_000_000_000_000, NOW + 300); // $106.74-shaped: 100x

    let raw = s.oracle.raw_price(&s.asset).unwrap().price;
    assert_eq!(raw, 1_060_000_000, "the pump really does reach raw_price");
    let quote = s.oracle.lastprice(&s.asset).unwrap().price;
    assert!(
        quote < raw / 50,
        "clamp should have bounded the quote far below the pumped price, got {quote}"
    );
}
