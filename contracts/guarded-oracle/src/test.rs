#![cfg(test)]

use crate::{
    aggregate, Asset, Gate, GuardedOracle, GuardedOracleClient, Policy, PriceData, UNBOUNDED,
};
use soroban_sdk::{
    contract, contractimpl, contracttype, testutils::Address as _, testutils::Ledger, vec, Address,
    Env, Symbol, Vec,
};

// ---------------------------------------------------------------- mock upstream

#[contracttype]
enum MockKey {
    Decimals,
    Price(Asset),
}

#[contract]
pub struct MockFeed;

#[contractimpl]
impl MockFeed {
    pub fn __constructor(env: Env, decimals: u32) {
        env.storage().instance().set(&MockKey::Decimals, &decimals);
    }
    pub fn set(env: Env, asset: Asset, price: i128, timestamp: u64) {
        env.storage()
            .instance()
            .set(&MockKey::Price(asset), &PriceData { price, timestamp });
    }
    pub fn decimals(env: Env) -> u32 {
        env.storage().instance().get(&MockKey::Decimals).unwrap()
    }
    pub fn lastprice(env: Env, asset: Asset) -> Option<PriceData> {
        env.storage().instance().get(&MockKey::Price(asset))
    }
}

#[contract]
pub struct RevertingFeed;

#[contractimpl]
impl RevertingFeed {
    pub fn decimals(_env: Env) -> u32 {
        7
    }
    pub fn lastprice(_env: Env, _asset: Asset) -> Option<PriceData> {
        panic!("upstream down")
    }
}

// ---------------------------------------------------------------- helpers

pub(crate) const NOW: u64 = 1_800_000_000;
pub(crate) const MAX_AGE: u64 = 900;

pub(crate) struct Setup<'a> {
    pub(crate) env: Env,
    pub(crate) oracle: GuardedOracleClient<'a>,
    pub(crate) asset: Asset,
}

pub(crate) fn setup(min_sources: u32) -> Setup<'static> {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(NOW);

    let admin = Address::generate(&env);
    let base = Asset::Other(Symbol::new(&env, "USD"));
    let id = env.register(
        GuardedOracle,
        (admin, base, 7u32, 300u32, MAX_AGE, min_sources),
    );
    let oracle = GuardedOracleClient::new(&env, &id);
    let asset = Asset::Stellar(Address::generate(&env));
    Setup { env, oracle, asset }
}

pub(crate) fn feed(env: &Env, decimals: u32) -> MockFeedClient<'static> {
    let id = env.register(MockFeed, (decimals,));
    MockFeedClient::new(env, &id)
}

// ─── Constructor validation (issue #16) ───────────────────────────────────────

#[test]
#[should_panic(expected = "Error(Contract, #1)")]
fn zero_resolution_is_rejected() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let base = Asset::Other(Symbol::new(&env, "USD"));
    env.register(GuardedOracle, (admin, base, 7u32, 0u32, MAX_AGE, 1u32));
}

#[test]
fn a_nonzero_resolution_is_accepted() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let base = Asset::Other(Symbol::new(&env, "USD"));
    // Must not panic: this is exactly what `setup()` already relies on elsewhere.
    env.register(GuardedOracle, (admin, base, 7u32, 300u32, MAX_AGE, 1u32));
}

// ---------------------------------------------------------------- tests

#[test]
fn median_of_three_ignores_single_outlier() {
    let s = setup(2);
    let (a, b, c) = (feed(&s.env, 7), feed(&s.env, 7), feed(&s.env, 7));
    a.set(&s.asset, &10_600_000, &NOW);
    b.set(&s.asset, &10_700_000, &NOW);
    // the YieldBlox shape: one feed reports ~100x
    c.set(&s.asset, &1_067_000_000, &NOW);
    s.oracle.set_sources(
        &s.asset,
        &vec![
            &s.env,
            (a.address.clone(), s.asset.clone()),
            (b.address.clone(), s.asset.clone()),
            (c.address.clone(), s.asset.clone()),
        ],
    );
    let p = s.oracle.lastprice(&s.asset).unwrap();
    assert_eq!(p.price, 10_700_000);
}

#[test]
fn stale_and_future_prices_are_ignored() {
    let s = setup(2);
    let (a, b, c) = (feed(&s.env, 7), feed(&s.env, 7), feed(&s.env, 7));
    a.set(&s.asset, &100, &NOW);
    b.set(&s.asset, &200, &(NOW - MAX_AGE - 1));
    c.set(&s.asset, &300, &(NOW + 1));
    s.oracle.set_sources(
        &s.asset,
        &vec![
            &s.env,
            (a.address.clone(), s.asset.clone()),
            (b.address.clone(), s.asset.clone()),
            (c.address.clone(), s.asset.clone()),
        ],
    );
    // only one fresh source, quorum is two
    assert_eq!(s.oracle.lastprice(&s.asset), None);
}

#[test]
fn reverting_upstream_is_skipped() {
    let s = setup(2);
    let (a, b) = (feed(&s.env, 7), feed(&s.env, 7));
    let bad = s.env.register(RevertingFeed, ());
    a.set(&s.asset, &100, &(NOW - 10));
    b.set(&s.asset, &120, &NOW);
    s.oracle.set_sources(
        &s.asset,
        &vec![
            &s.env,
            (a.address.clone(), s.asset.clone()),
            (bad, s.asset.clone()),
            (b.address.clone(), s.asset.clone()),
        ],
    );
    let p = s.oracle.lastprice(&s.asset).unwrap();
    assert_eq!(p.price, 110);
    assert_eq!(p.timestamp, NOW - 10, "timestamp is the oldest price used");
}

#[test]
fn upstream_decimals_are_normalized() {
    let s = setup(2);
    let (a, b) = (feed(&s.env, 14), feed(&s.env, 7));
    a.set(&s.asset, &1_0000000_0000000, &NOW); // 1.0 at 14 decimals
    b.set(&s.asset, &1_0000000, &NOW); // 1.0 at 7 decimals
    s.oracle.set_sources(
        &s.asset,
        &vec![
            &s.env,
            (a.address.clone(), s.asset.clone()),
            (b.address.clone(), s.asset.clone()),
        ],
    );
    assert_eq!(s.oracle.lastprice(&s.asset).unwrap().price, 1_0000000);
}

#[test]
fn unknown_asset_has_no_price() {
    let s = setup(1);
    assert_eq!(s.oracle.lastprice(&s.asset), None);
}

// ─── Combined status view (issue #21) ──────────────────────────────────────────

#[test]
fn status_matches_the_seven_separate_views_it_replaces() {
    let s = setup(1);
    let f = feed(&s.env, 7);
    f.set(&s.asset, &10_000_000, &NOW);
    s.oracle.set_sources(
        &s.asset,
        &vec![&s.env, (f.address.clone(), s.asset.clone())],
    );
    s.oracle.set_policy(
        &s.asset,
        &Policy {
            up_bps_per_hour: 500,
            down_bps_per_hour: UNBOUNDED,
            window_secs: 3600,
        },
    );
    s.oracle.seed_anchor(&s.asset);
    s.oracle.set_gate(
        &s.asset,
        &Gate {
            tight_up_bps_per_hour: 100,
            tight_down_bps_per_hour: 100,
            min_cost_ratio_bps: 15_000,
            max_evidence_age: 3600,
        },
    );
    s.oracle
        .publish_evidence(&s.asset, &1_000, &2_000, &3_000, &4_000);

    // Move the market after seeding, so the clamp actually has something to do and `quote`
    // can differ from `raw_price` — otherwise an equality bug could hide behind both being
    // the unclamped price.
    s.env.ledger().set_timestamp(NOW + 600);
    f.set(&s.asset, &10_300_000, &(NOW + 600));

    let (policy, effective_policy, anchor, raw_price, quote, gate, evidence) =
        s.oracle.status(&s.asset);
    assert_eq!(policy, s.oracle.policy(&s.asset));
    assert_eq!(effective_policy, s.oracle.effective_policy(&s.asset));
    assert_eq!(anchor, s.oracle.anchor(&s.asset));
    assert_eq!(raw_price, s.oracle.raw_price(&s.asset));
    assert_eq!(quote, s.oracle.lastprice(&s.asset));
    assert_eq!(gate, s.oracle.gate(&s.asset));
    assert_eq!(evidence, s.oracle.evidence(&s.asset));

    // Every field actually holds real data here, and the clamp is doing something, so this
    // is not a vacuous pass where every field is None on both sides.
    assert!(anchor.is_some());
    assert!(gate.is_some());
    assert!(evidence.is_some());
    assert_ne!(quote.unwrap().price, raw_price.unwrap().price);
}

#[test]
fn status_falls_back_to_the_raw_median_with_no_policy_set() {
    let s = setup(1);
    let f = feed(&s.env, 7);
    f.set(&s.asset, &10_000_000, &NOW);
    s.oracle.set_sources(
        &s.asset,
        &vec![&s.env, (f.address.clone(), s.asset.clone())],
    );

    let (policy, effective_policy, anchor, raw_price, quote, gate, evidence) =
        s.oracle.status(&s.asset);
    assert_eq!(policy, None);
    assert_eq!(effective_policy, None);
    assert_eq!(anchor, None);
    assert_eq!(gate, None);
    assert_eq!(evidence, None);
    assert_eq!(raw_price, quote); // no policy: lastprice is just the raw median
    assert_eq!(raw_price.unwrap().price, 10_000_000);
}

#[test]
fn status_for_a_completely_unknown_asset_is_all_none() {
    let s = setup(1);
    let unknown = Asset::Stellar(Address::generate(&s.env));

    assert_eq!(
        s.oracle.status(&unknown),
        (None, None, None, None, None, None, None)
    );
}

#[test]
#[should_panic]
fn fewer_sources_than_quorum_is_rejected() {
    let s = setup(3);
    let a = feed(&s.env, 7);
    s.oracle.set_sources(
        &s.asset,
        &vec![&s.env, (a.address.clone(), s.asset.clone())],
    );
}

#[test]
fn policies_with_an_invalid_window_are_rejected() {
    // found missing by the fuzz tests: a zero window would freeze the band at nothing, and one
    // past a week would let a long-stale anchor stand for any price
    let s = setup(1);
    let ok = |window_secs| {
        s.oracle
            .try_set_policy(
                &s.asset,
                &Policy {
                    up_bps_per_hour: 500,
                    down_bps_per_hour: UNBOUNDED,
                    window_secs,
                },
            )
            .is_ok()
    };
    assert!(!ok(0));
    assert!(!ok(7 * 24 * 3600 + 1));
    assert!(!ok(u64::MAX));
    assert!(ok(1));
    assert!(ok(7 * 24 * 3600));
}

#[test]
fn median_math() {
    let env = Env::default();
    let v: Vec<i128> = vec![&env, 5, 1, 4, 2, 3];
    assert_eq!(aggregate::median(&v), Some(3));
    let v: Vec<i128> = vec![&env, 4, 1, 3, 2];
    assert_eq!(aggregate::median(&v), Some(2));
    assert_eq!(aggregate::median(&Vec::new(&env)), None);
    assert_eq!(aggregate::normalize(1, 7, 7), Some(1));
    assert_eq!(aggregate::normalize(15, 8, 7), Some(1));
    assert_eq!(aggregate::normalize(9, 8, 7), None, "rounds to zero");
    assert_eq!(aggregate::normalize(i128::MAX, 0, 18), None, "overflow");
}

// ---------------------------------------------------------------- clamp math

mod clamp_math {
    use crate::{aggregate::clamp, Policy, UNBOUNDED};

    fn up_only(rate: u32) -> Policy {
        Policy {
            up_bps_per_hour: rate,
            down_bps_per_hour: UNBOUNDED,
            window_secs: 24 * 3600,
        }
    }

    #[test]
    fn no_time_no_upward_room() {
        assert_eq!(clamp(2_000, 1_000, 0, &up_only(500)), 1_000);
    }

    #[test]
    fn upward_room_grows_linearly_with_time() {
        // 500 bps/hour: +5% after 1h, +10% after 2h
        assert_eq!(clamp(9_999_999, 1_000_000, 3600, &up_only(500)), 1_050_000);
        assert_eq!(clamp(9_999_999, 1_000_000, 7200, &up_only(500)), 1_100_000);
    }

    #[test]
    fn room_is_capped_at_the_window() {
        let p = up_only(500);
        assert_eq!(
            clamp(i128::MAX / 2, 1_000_000, 24 * 3600, &p),
            clamp(i128::MAX / 2, 1_000_000, 365 * 24 * 3600, &p)
        );
    }

    #[test]
    fn prices_inside_the_band_are_untouched() {
        assert_eq!(clamp(1_020_000, 1_000_000, 3600, &up_only(500)), 1_020_000);
    }

    #[test]
    fn drops_pass_when_down_is_unbounded() {
        assert_eq!(clamp(1, 1_000_000, 0, &up_only(500)), 1);
    }

    #[test]
    fn downward_bound_mirrors_upward() {
        let p = Policy {
            up_bps_per_hour: UNBOUNDED,
            down_bps_per_hour: 500,
            window_secs: 24 * 3600,
        };
        assert_eq!(clamp(1, 1_000_000, 3600, &p), 950_000);
        assert_eq!(clamp(5_000_000, 1_000_000, 0, &p), 5_000_000);
    }

    #[test]
    fn downward_bound_never_reaches_zero() {
        let p = Policy {
            up_bps_per_hour: UNBOUNDED,
            down_bps_per_hour: 100_000, // would be -1000% per hour
            window_secs: 3600,
        };
        assert_eq!(clamp(1, 1_000_000, 3600, &p), 1);
    }

    #[test]
    fn short_intervals_do_not_round_to_zero() {
        // 300s at 500 bps/hour is 41.67 bps; on a 1e12 anchor that is 4.1e9, not 0
        assert_eq!(
            clamp(i128::MAX / 2, 1_000_000_000_000, 300, &up_only(500)),
            1_000_000_000_000 + 4_166_666_666
        );
    }

    #[test]
    fn huge_anchors_saturate_instead_of_overflowing() {
        let big = i128::MAX / 4;
        assert!(clamp(i128::MAX, big, 24 * 3600, &up_only(u32::MAX - 1)) >= big);
    }

    /// `cargo-fuzz`'s `clamp` target (ADR 0006), first run: with an unconstrained `i128` anchor
    /// (the property tests' `price()`/`anchor()` strategies only ever generate positive values,
    /// so this domain had never been exercised), a negative anchor made the band arithmetic's
    /// overflow fallback produce a value with the wrong sign, and the result landed far outside
    /// `[price, anchor]` — here, positive when both inputs were deeply negative.
    #[test]
    fn a_non_positive_anchor_falls_back_to_the_floor_instead_of_a_wrong_sign() {
        let p = Policy {
            up_bps_per_hour: 3_250_700_737,
            down_bps_per_hour: 3_250_700_737,
            window_secs: 13_907_115_649_320_141_249,
        };
        let price = -82_735_320_584_698_763_665_604_806_512_822_075_126;
        let anchor = -82_735_320_584_698_763_665_604_806_512_822_074_943;
        assert_eq!(clamp(price, anchor, 13_961_653_357_748_797_889, &p), 1);
    }

    /// `cargo-fuzz`'s `clamp` target (ADR 0006), second run: with a valid (positive) anchor but
    /// both directions `UNBOUNDED`, a non-positive price skipped the only branch that floors the
    /// result (the down branch), so it passed straight through, unfloored.
    #[test]
    fn a_non_positive_price_still_floors_at_one_when_both_directions_are_unbounded() {
        let p = Policy {
            up_bps_per_hour: UNBOUNDED,
            down_bps_per_hour: UNBOUNDED,
            window_secs: u64::MAX,
        };
        assert_eq!(clamp(-246, i128::MAX / 2, u64::MAX, &p), 1);
        assert_eq!(clamp(0, 1_000_000, 0, &p), 1);
    }
}

// ---------------------------------------------------------------- keeper auth

mod keeper_auth {
    use super::{feed, setup, NOW};
    use crate::{Policy, UNBOUNDED};
    use soroban_sdk::{testutils::Address as _, testutils::Ledger, vec, Address};

    fn armed() -> (crate::test::Setup<'static>, Address) {
        let s = setup(1);
        let f = feed(&s.env, 7);
        f.set(&s.asset, &10_000_000, &NOW);
        s.oracle.set_sources(
            &s.asset,
            &vec![&s.env, (f.address.clone(), s.asset.clone())],
        );
        s.oracle.set_policy(
            &s.asset,
            &Policy {
                up_bps_per_hour: 500,
                down_bps_per_hour: UNBOUNDED,
                window_secs: 3600,
            },
        );
        s.oracle.seed_anchor(&s.asset);
        s.env.ledger().set_timestamp(NOW + 600);
        f.set(&s.asset, &10_000_000, &(NOW + 600));
        let admin = s.oracle.config().admin;
        (s, admin)
    }

    #[test]
    fn poke_carries_every_entry_a_price_lookup_reads_past_a_quiet_period() {
        use crate::{DataKey, DAY_LEDGERS};
        use soroban_sdk::testutils::storage::{Instance as _, Persistent as _};
        let (s, _) = armed();
        // 50 days pass with nobody writing: the TTLs set at deployment run low
        s.env
            .ledger()
            .set_sequence_number(s.env.ledger().sequence() + 50 * DAY_LEDGERS);
        s.oracle.poke(&s.asset);
        let id = s.oracle.address.clone();
        s.env.as_contract(&id, || {
            let p = s.env.storage().persistent();
            for key in [
                DataKey::Sources(s.asset.clone()),
                DataKey::Policy(s.asset.clone()),
                DataKey::Anchor(s.asset.clone()),
                DataKey::History(s.asset.clone()),
            ] {
                assert!(
                    p.get_ttl(&key) >= 59 * DAY_LEDGERS,
                    "persistent entry not extended"
                );
            }
            assert!(s.env.storage().instance().get_ttl() >= 59 * DAY_LEDGERS);
        });
    }

    #[test]
    fn keeper_defaults_to_the_admin_and_poke_requires_its_auth() {
        let (s, admin) = armed();
        assert_eq!(s.oracle.keeper(), admin);
        s.oracle.poke(&s.asset);
        let auths = s.env.auths();
        assert_eq!(auths.len(), 1);
        assert_eq!(auths[0].0, admin);
    }

    #[test]
    fn poke_requires_the_configured_keeper_not_the_admin() {
        let (s, admin) = armed();
        let keeper = Address::generate(&s.env);
        s.oracle.set_keeper(&keeper);
        assert_eq!(s.oracle.keeper(), keeper);

        s.oracle.poke(&s.asset);
        let auths = s.env.auths();
        assert_eq!(auths.len(), 1);
        assert_eq!(auths[0].0, keeper);
        assert_ne!(auths[0].0, admin);
    }
}

// ---------------------------------------------------------------- gate math

mod gate_math {
    use crate::{
        aggregate::{effective_policy, uneconomic},
        Evidence, Gate, Policy, UNBOUNDED, UNLIMITED,
    };

    const NOW: u64 = 1_000_000;

    fn gate() -> Gate {
        Gate {
            tight_up_bps_per_hour: 50,
            tight_down_bps_per_hour: 50,
            min_cost_ratio_bps: 20_000, // cost must be at least 2x the exposure
            max_evidence_age: 3600,
        }
    }
    fn both(rate: u32) -> Policy {
        Policy {
            up_bps_per_hour: rate,
            down_bps_per_hour: rate,
            window_secs: 86_400,
        }
    }
    fn evidence(
        up_cost: i128,
        up_exposure: i128,
        down_cost: i128,
        down_exposure: i128,
        ts: u64,
    ) -> Evidence {
        Evidence {
            up_cost,
            up_exposure,
            down_cost,
            down_exposure,
            timestamp: ts,
        }
    }

    #[test]
    fn cost_must_clear_the_ratio() {
        // exposure 100, ratio 2x: cost 200 is enough, 199 is not
        assert!(uneconomic(200, 100, 20_000));
        assert!(!uneconomic(199, 100, 20_000));
        // a ratio below 1x allows cost under exposure
        assert!(uneconomic(50, 100, 5_000));
    }

    #[test]
    fn nothing_to_take_or_untradeable_is_uneconomic() {
        assert!(uneconomic(1, 0, 20_000));
        assert!(uneconomic(1, -5, 20_000));
        assert!(uneconomic(UNLIMITED, i128::MAX, 20_000));
    }

    #[test]
    fn overflow_is_not_treated_as_safe() {
        assert!(!uneconomic(1_000, i128::MAX, 20_000));
        // and a huge cost does not overflow either
        assert!(uneconomic(i128::MAX - 1, 1_000, 20_000));
    }

    #[test]
    fn a_cost_too_large_to_multiply_is_still_uneconomic() {
        // found by the stateful fuzzer: cost * 10_000 overflows i128, but a cost that large dwarfs
        // any exposure, so the attack is uneconomic and the saturating product says so
        let cost = 34_028_236_692_093_846_346_337_460_743_176_822_i128;
        assert!(uneconomic(cost, 1, 1));
        assert!(uneconomic(cost, 1_000_000_000_000, 20_000));
    }

    /// `cargo-fuzz`'s `gate` target (ADR 0006): with `min_cost_ratio_bps` left unconstrained
    /// (every proptest generator restricts it to `1..=100_000`, matching `set_gate`'s own
    /// rejection of 0, so this value had never been tried), a ratio of 0 made a free (zero-cost)
    /// attack against real exposure read as uneconomic: `exposure * 0 == 0`, and
    /// `cost.saturating_mul(10_000)` is also 0 when cost is 0, so `0 >= 0` passed. Unreachable
    /// through `set_gate` today, but a free attack against something worth taking must never
    /// read as safe regardless of how it is reached.
    #[test]
    fn a_free_attack_against_real_exposure_is_never_uneconomic() {
        assert!(!uneconomic(
            0,
            13_362_324_784_046_394_687_261_146_873_856,
            0
        ));
        assert!(!uneconomic(0, 1, 1));
        assert!(!uneconomic(-1, 1, 1));
    }

    #[test]
    fn fresh_uneconomic_evidence_keeps_the_policy_rate() {
        let e = evidence(1_000, 100, 1_000, 100, NOW - 10);
        assert_eq!(
            effective_policy(&both(500), &gate(), Some(&e), NOW),
            both(500)
        );
    }

    #[test]
    fn an_economic_attack_gets_the_tight_rate() {
        let e = evidence(100, 1_000, 100, 1_000, NOW - 10);
        let p = effective_policy(&both(500), &gate(), Some(&e), NOW);
        assert_eq!((p.up_bps_per_hour, p.down_bps_per_hour), (50, 50));
    }

    #[test]
    fn missing_stale_and_future_evidence_get_the_tight_rate() {
        let deep = |ts| evidence(1_000, 100, 1_000, 100, ts);
        let tight =
            |e: Option<&Evidence>| effective_policy(&both(500), &gate(), e, NOW).up_bps_per_hour;
        assert_eq!(tight(None), 50);
        assert_eq!(
            tight(Some(&deep(NOW - 3_600))),
            500,
            "exactly at the age limit is still fresh"
        );
        assert_eq!(tight(Some(&deep(NOW - 3_601))), 50);
        assert_eq!(
            tight(Some(&deep(NOW + 1))),
            50,
            "evidence from the future is not trusted"
        );
    }

    #[test]
    fn directions_are_judged_independently() {
        let e = evidence(1_000, 100, 100, 1_000, NOW);
        let p = effective_policy(&both(500), &gate(), Some(&e), NOW);
        assert_eq!((p.up_bps_per_hour, p.down_bps_per_hour), (500, 50));
    }

    #[test]
    fn the_gate_never_loosens_a_policy() {
        // tight rate above the policy rate: the lower one wins
        let loose = Gate {
            tight_up_bps_per_hour: 900,
            ..gate()
        };
        let e = evidence(100, 1_000, 100, 1_000, NOW);
        assert_eq!(
            effective_policy(&both(500), &loose, Some(&e), NOW).up_bps_per_hour,
            500
        );
        // and good evidence cannot raise a rate above the policy's
        let deep = evidence(1_000_000, 1, 1_000_000, 1, NOW);
        assert_eq!(
            effective_policy(&both(500), &gate(), Some(&deep), NOW).up_bps_per_hour,
            500
        );
    }

    #[test]
    fn a_direction_the_policy_leaves_unbounded_stays_unbounded() {
        // collateral policy: drops pass through, so liquidations keep working whatever the evidence says
        let collateral = Policy {
            up_bps_per_hour: 500,
            down_bps_per_hour: UNBOUNDED,
            window_secs: 86_400,
        };
        let e = evidence(100, 1_000, 100, 1_000, NOW);
        let p = effective_policy(&collateral, &gate(), Some(&e), NOW);
        assert_eq!((p.up_bps_per_hour, p.down_bps_per_hour), (50, UNBOUNDED));
        assert_eq!(
            effective_policy(&collateral, &gate(), None, NOW).down_bps_per_hour,
            UNBOUNDED
        );
    }
}

mod events {
    use super::{feed, setup, Setup, NOW};
    use crate::{
        AnchorSeeded, EvidencePublished, Gate, GateSet, KeeperSet, Poked, Policy, PolicySet,
        SourcesSet, UNBOUNDED,
    };
    use soroban_sdk::{
        testutils::{Address as _, Events as _, Ledger},
        vec, Address, Event,
    };

    /// The events of the call just made, and nothing else.
    fn only<E: Event>(s: &Setup, e: E) {
        assert_eq!(
            s.env.events().all(),
            std::vec![e.to_xdr(&s.env, &s.oracle.address)]
        );
    }

    fn none(s: &Setup) {
        assert!(s.env.events().all().events().is_empty());
    }

    fn armed() -> Setup<'static> {
        let s = setup(1);
        let f = feed(&s.env, 7);
        f.set(&s.asset, &10_000_000, &NOW);
        s.oracle.set_sources(
            &s.asset,
            &vec![&s.env, (f.address.clone(), s.asset.clone())],
        );
        only(
            &s,
            SourcesSet {
                asset: s.asset.clone(),
                count: 1,
            },
        );
        s
    }

    fn policy() -> Policy {
        Policy {
            up_bps_per_hour: 500,
            down_bps_per_hour: UNBOUNDED,
            window_secs: 3600,
        }
    }

    #[test]
    fn each_admin_change_says_what_changed() {
        let s = armed();

        s.oracle.set_policy(&s.asset, &policy());
        only(
            &s,
            PolicySet {
                asset: s.asset.clone(),
                up_bps_per_hour: 500,
                down_bps_per_hour: UNBOUNDED,
                window_secs: 3600,
            },
        );

        s.oracle.set_gate(
            &s.asset,
            &Gate {
                tight_up_bps_per_hour: 100,
                tight_down_bps_per_hour: 100,
                min_cost_ratio_bps: 15_000,
                max_evidence_age: 3600,
            },
        );
        only(
            &s,
            GateSet {
                asset: s.asset.clone(),
                tight_up_bps_per_hour: 100,
                tight_down_bps_per_hour: 100,
                min_cost_ratio_bps: 15_000,
                max_evidence_age: 3600,
            },
        );

        s.oracle.seed_anchor(&s.asset);
        only(
            &s,
            AnchorSeeded {
                asset: s.asset.clone(),
                price: 10_000_000,
            },
        );

        let keeper = Address::generate(&s.env);
        s.oracle.set_keeper(&keeper);
        only(
            &s,
            KeeperSet {
                keeper: keeper.clone(),
            },
        );
    }

    #[test]
    fn a_poke_reports_the_old_and_new_anchor_and_a_skipped_poke_is_silent() {
        let s = armed();
        s.oracle.set_policy(&s.asset, &policy());
        s.oracle.seed_anchor(&s.asset);

        // inside the minimum interval nothing moves, so nothing is said
        s.env.ledger().set_timestamp(NOW + 299);
        s.oracle.poke(&s.asset);
        none(&s);

        // a 5% rise held for ten minutes: the quote is clamped, and the event shows it
        let f = crate::test::MockFeedClient::new(
            &s.env,
            &s.oracle.sources(&s.asset).get(0).unwrap().oracle,
        );
        s.env.ledger().set_timestamp(NOW + 600);
        f.set(&s.asset, &30_000_000, &(NOW + 600));
        let quote = s.oracle.lastprice(&s.asset).unwrap().price;
        assert!(quote < 30_000_000);
        s.oracle.poke(&s.asset);
        only(
            &s,
            Poked {
                asset: s.asset.clone(),
                from: 10_000_000,
                to: quote,
                after_secs: 600,
            },
        );
        assert_eq!(s.oracle.anchor(&s.asset).unwrap().price, quote);
    }

    #[test]
    fn evidence_is_published_with_its_numbers() {
        let s = armed();
        s.oracle
            .publish_evidence(&s.asset, &1_000, &2_000, &3_000, &4_000);
        only(
            &s,
            EvidencePublished {
                asset: s.asset.clone(),
                up_cost: 1_000,
                up_exposure: 2_000,
                down_cost: 3_000,
                down_exposure: 4_000,
            },
        );
    }

    #[test]
    fn a_rejected_call_leaves_no_event() {
        let s = armed();
        let bad = Policy {
            window_secs: 0,
            ..policy()
        };
        assert!(s.oracle.try_set_policy(&s.asset, &bad).is_err());
        none(&s);
        assert!(s
            .oracle
            .try_publish_evidence(&s.asset, &0, &1, &1, &1)
            .is_err());
        none(&s);
    }

    #[test]
    fn reading_a_price_emits_nothing() {
        let s = armed();
        s.oracle.lastprice(&s.asset);
        none(&s);
    }
}

// ---------------------------------------------------------------- history (issue #3)

mod history {
    use super::{feed, setup, MockFeedClient, Setup, NOW};
    use crate::{Policy, PriceData, HISTORY_LEN, MIN_POKE_SECS, UNBOUNDED};
    use soroban_sdk::{testutils::Ledger, vec};

    fn armed() -> (Setup<'static>, MockFeedClient<'static>) {
        let s = setup(1);
        let f = feed(&s.env, 7);
        f.set(&s.asset, &10_000_000, &NOW);
        s.oracle.set_sources(
            &s.asset,
            &vec![&s.env, (f.address.clone(), s.asset.clone())],
        );
        s.oracle.set_policy(
            &s.asset,
            &Policy {
                up_bps_per_hour: 500,
                down_bps_per_hour: UNBOUNDED,
                window_secs: 86_400,
            },
        );
        s.oracle.seed_anchor(&s.asset);
        (s, f)
    }

    /// Advance a poke interval, report `price`, poke; returns the record the poke should make.
    fn poke_at(s: &Setup, f: &MockFeedClient, price: i128) -> PriceData {
        let now = s.env.ledger().timestamp() + MIN_POKE_SECS;
        s.env.ledger().set_timestamp(now);
        f.set(&s.asset, &price, &now);
        s.oracle.poke(&s.asset);
        PriceData {
            price: s.oracle.anchor(&s.asset).unwrap().price,
            timestamp: now,
        }
    }

    #[test]
    fn nothing_is_recorded_before_the_first_poke() {
        let (s, _) = armed();
        assert_eq!(s.oracle.price(&s.asset, &u64::MAX), None);
        assert_eq!(s.oracle.prices(&s.asset, &10), None);
    }

    #[test]
    fn a_partial_history_is_returned_newest_first_and_looked_up_by_time() {
        let (s, f) = armed();
        let r: std::vec::Vec<PriceData> = (0..3).map(|i| poke_at(&s, &f, 10_000_000 - i)).collect();
        assert_eq!(
            s.oracle.prices(&s.asset, &10),
            Some(vec![&s.env, r[2].clone(), r[1].clone(), r[0].clone()])
        );
        assert_eq!(
            s.oracle.prices(&s.asset, &2),
            Some(vec![&s.env, r[2].clone(), r[1].clone()])
        );
        assert_eq!(s.oracle.prices(&s.asset, &0), None);
        // exactly at a record, between two, after the last, and before the first
        assert_eq!(
            s.oracle.price(&s.asset, &r[1].timestamp),
            Some(r[1].clone())
        );
        assert_eq!(
            s.oracle.price(&s.asset, &(r[1].timestamp + 1)),
            Some(r[1].clone())
        );
        assert_eq!(s.oracle.price(&s.asset, &u64::MAX), Some(r[2].clone()));
        assert_eq!(s.oracle.price(&s.asset, &(r[0].timestamp - 1)), None);
    }

    #[test]
    fn records_the_clamped_quote_not_the_raw_price() {
        let (s, f) = armed();
        let r = poke_at(&s, &f, 50_000_000); // a 5x pump, five minutes after seeding
        assert!(r.price < 50_000_000);
        assert_eq!(s.oracle.prices(&s.asset, &1), Some(vec![&s.env, r]));
    }

    #[test]
    fn a_skipped_poke_records_nothing() {
        let (s, f) = armed();
        let r = poke_at(&s, &f, 10_000_000);
        s.env
            .ledger()
            .set_timestamp(r.timestamp + MIN_POKE_SECS - 1);
        s.oracle.poke(&s.asset);
        assert_eq!(s.oracle.prices(&s.asset, &10), Some(vec![&s.env, r]));
    }

    #[test]
    fn a_full_history_keeps_every_record() {
        let (s, f) = armed();
        let first = poke_at(&s, &f, 10_000_000);
        for _ in 1..HISTORY_LEN {
            poke_at(&s, &f, 10_000_000);
        }
        let all = s.oracle.prices(&s.asset, &u32::MAX).unwrap();
        assert_eq!(all.len(), HISTORY_LEN);
        assert_eq!(all.last(), Some(first.clone()));
        assert_eq!(s.oracle.price(&s.asset, &first.timestamp), Some(first));
    }

    #[test]
    fn a_wrapped_history_drops_the_oldest_records() {
        let (s, f) = armed();
        let r: std::vec::Vec<PriceData> = (0..HISTORY_LEN + 5)
            .map(|i| poke_at(&s, &f, 10_000_000 + i as i128))
            .collect();
        let all = s.oracle.prices(&s.asset, &u32::MAX).unwrap();
        assert_eq!(all.len(), HISTORY_LEN);
        assert_eq!(all.first(), r.last().cloned());
        assert_eq!(all.last(), Some(r[5].clone()));
        // the dropped records are gone, not misreported as a later one
        assert_eq!(s.oracle.price(&s.asset, &r[4].timestamp), None);
        assert_eq!(
            s.oracle.price(&s.asset, &r[5].timestamp),
            Some(r[5].clone())
        );
    }

    /// Prints what a poke costs with one record and with a full history, for ADR 0007.
    /// `cargo test history_cost -- --nocapture`
    #[test]
    fn history_cost() {
        let (s, f) = armed();
        let measure = |s: &Setup| {
            let now = s.env.ledger().timestamp() + MIN_POKE_SECS;
            s.env.ledger().set_timestamp(now);
            f.set(&s.asset, &10_000_000, &now);
            s.oracle.poke(&s.asset);
            (
                s.env.cost_estimate().resources(),
                s.env.cost_estimate().fee(),
            )
        };
        let first = measure(&s);
        for _ in 2..HISTORY_LEN {
            poke_at(&s, &f, 10_000_000);
        }
        let full = measure(&s);
        let wrapped = measure(&s);
        std::println!("poke, 1 record:   {:?}\n  {:?}", first.0, first.1);
        std::println!("poke, {HISTORY_LEN} records: {:?}\n  {:?}", full.0, full.1);
        std::println!("poke, wrapping:   {:?}\n  {:?}", wrapped.0, wrapped.1);
        s.oracle.lastprice(&s.asset);
        std::println!("lastprice:        {:?}", s.env.cost_estimate().resources());
    }
}

// ---------------------------------------------------------------- control: admin transfer and delay (issues #5, #6)

mod control {
    use super::{feed, setup, MockFeedClient, Setup, NOW};
    use crate::{
        AdminChanged, AdminProposed, AnchorSeeded, Change, ChangeApplied, ChangeCancelled,
        ChangeQueued, ChangeValue, DelaySet, Gate, OracleError, Pending, Policy, PolicySet,
        DEFAULT_DELAY_SECS, MAX_DELAY_SECS, UNBOUNDED,
    };
    use soroban_sdk::{
        testutils::{Address as _, Events as _, Ledger, MockAuth, MockAuthInvoke},
        vec, Address, Event, IntoVal,
    };

    const DAY: u64 = DEFAULT_DELAY_SECS;

    fn collateral() -> Policy {
        Policy {
            up_bps_per_hour: 500,
            down_bps_per_hour: UNBOUNDED,
            window_secs: 3600,
        }
    }

    fn gate() -> Gate {
        Gate {
            tight_up_bps_per_hour: 100,
            tight_down_bps_per_hour: 100,
            min_cost_ratio_bps: 15_000,
            max_evidence_age: 3600,
        }
    }

    /// A fully configured asset, set up the way the operator page does it: every step is a
    /// first-time setting, so none of it waits.
    fn armed() -> (Setup<'static>, MockFeedClient<'static>) {
        let s = setup(1);
        let f = feed(&s.env, 7);
        f.set(&s.asset, &10_000_000, &NOW);
        s.oracle.set_sources(
            &s.asset,
            &vec![&s.env, (f.address.clone(), s.asset.clone())],
        );
        s.oracle.set_policy(&s.asset, &collateral());
        s.oracle.set_gate(&s.asset, &gate());
        s.oracle.seed_anchor(&s.asset);
        (s, f)
    }

    fn events(s: &Setup, expected: &[&dyn Fn(&Setup) -> soroban_sdk::xdr::ContractEvent]) {
        let want: std::vec::Vec<_> = expected.iter().map(|e| e(s)).collect();
        assert_eq!(s.env.events().all().events().to_vec(), want);
    }

    fn ev<E: Event>(e: E) -> impl Fn(&Setup) -> soroban_sdk::xdr::ContractEvent {
        move |s: &Setup| e.to_xdr(&s.env, &s.oracle.address)
    }

    fn err(e: OracleError) -> soroban_sdk::Error {
        soroban_sdk::Error::from_contract_error(e as u32)
    }

    fn at(s: &Setup, t: u64) {
        s.env.ledger().set_timestamp(t);
    }

    // ---- admin transfer

    #[test]
    fn transferring_admin_takes_a_proposal_and_an_acceptance() {
        let (s, _) = armed();
        let old = s.oracle.config().admin;
        let new = Address::generate(&s.env);

        s.oracle.propose_admin(&new);
        assert_eq!(s.env.auths()[0].0, old, "only the admin can propose");
        events(
            &s,
            &[&ev(AdminProposed {
                current: old.clone(),
                proposed: new.clone(),
            })],
        );
        assert_eq!(s.oracle.pending_admin(), Some(new.clone()));
        assert_eq!(
            s.oracle.config().admin,
            old,
            "nothing changes until it is accepted"
        );

        s.oracle.accept_admin();
        assert_eq!(
            s.env.auths()[0].0,
            new,
            "only the proposed address can accept"
        );
        events(
            &s,
            &[&ev(AdminChanged {
                from: old.clone(),
                to: new.clone(),
            })],
        );
        assert_eq!(s.oracle.config().admin, new);
        assert_eq!(s.oracle.pending_admin(), None);

        // and from now on the new admin is the one who signs
        s.oracle.set_policy(
            &s.asset,
            &Policy {
                up_bps_per_hour: 400,
                ..collateral()
            },
        );
        assert_eq!(s.env.auths()[0].0, new);
    }

    #[test]
    fn nobody_but_the_proposed_address_can_accept() {
        let (s, _) = armed();
        let old = s.oracle.config().admin;
        let (proposed, stranger) = (Address::generate(&s.env), Address::generate(&s.env));
        s.oracle.propose_admin(&proposed);

        s.env.mock_auths(&[MockAuth {
            address: &stranger,
            invoke: &MockAuthInvoke {
                contract: &s.oracle.address,
                fn_name: "accept_admin",
                args: ().into_val(&s.env),
                sub_invokes: &[],
            },
        }]);
        assert!(s.oracle.try_accept_admin().is_err());
        s.env.mock_all_auths();
        assert_eq!(s.oracle.config().admin, old);
        assert_eq!(s.oracle.pending_admin(), Some(proposed));
    }

    #[test]
    fn a_new_proposal_replaces_the_old_one() {
        let (s, _) = armed();
        let (first, second) = (Address::generate(&s.env), Address::generate(&s.env));
        s.oracle.propose_admin(&first);
        s.oracle.propose_admin(&second);
        assert_eq!(s.oracle.pending_admin(), Some(second.clone()));
        s.oracle.accept_admin();
        assert_eq!(s.env.auths()[0].0, second);
        assert_eq!(s.oracle.config().admin, second);
    }

    #[test]
    fn accepting_with_nothing_proposed_fails() {
        let (s, _) = armed();
        assert_eq!(
            s.oracle.try_accept_admin(),
            Err(Ok(err(OracleError::NoPendingAdmin)))
        );
    }

    // ---- what waits and what does not

    #[test]
    fn first_time_setup_applies_at_once() {
        let (s, _) = armed();
        assert_eq!(s.oracle.delay(), DAY);
        assert_eq!(s.oracle.policy(&s.asset), Some(collateral()));
        assert_eq!(s.oracle.gate(&s.asset), Some(gate()));
        assert!(s.oracle.anchor(&s.asset).is_some());
        for c in [
            Change::Sources(s.asset.clone()),
            Change::Policy(s.asset.clone()),
            Change::Gate(s.asset.clone()),
            Change::Anchor(s.asset.clone()),
        ] {
            assert_eq!(s.oracle.pending_change(&c), None);
        }
    }

    #[test]
    fn tightening_applies_at_once() {
        let (s, _) = armed();
        let slower = Policy {
            up_bps_per_hour: 200,
            window_secs: 1800,
            ..collateral()
        };
        s.oracle.set_policy(&s.asset, &slower);
        assert_eq!(s.oracle.policy(&s.asset), Some(slower));

        let stricter = Gate {
            tight_up_bps_per_hour: 50,
            min_cost_ratio_bps: 20_000,
            max_evidence_age: 600,
            ..gate()
        };
        s.oracle.set_gate(&s.asset, &stricter);
        assert_eq!(s.oracle.gate(&s.asset), Some(stricter));
        assert_eq!(
            s.oracle.pending_change(&Change::Policy(s.asset.clone())),
            None
        );
        assert_eq!(
            s.oracle.pending_change(&Change::Gate(s.asset.clone())),
            None
        );
    }

    #[test]
    fn loosening_a_policy_waits_out_the_delay() {
        let (s, _) = armed();
        let faster = Policy {
            up_bps_per_hour: 5_000,
            ..collateral()
        };
        let change = Change::Policy(s.asset.clone());

        s.oracle.set_policy(&s.asset, &faster);
        events(
            &s,
            &[&ev(ChangeQueued {
                change: change.clone(),
                value: ChangeValue::Policy(faster.clone()),
                eta: NOW + DAY,
            })],
        );
        assert_eq!(
            s.oracle.policy(&s.asset),
            Some(collateral()),
            "a pool sees no change yet"
        );
        assert_eq!(
            s.oracle.pending_change(&change),
            Some(Pending {
                value: ChangeValue::Policy(faster.clone()),
                eta: NOW + DAY
            })
        );

        at(&s, NOW + DAY - 1);
        assert_eq!(
            s.oracle.try_apply_change(&change),
            Err(Ok(err(OracleError::TooEarly)))
        );
        assert_eq!(s.oracle.policy(&s.asset), Some(collateral()));

        at(&s, NOW + DAY);
        s.oracle.apply_change(&change);
        events(
            &s,
            &[
                &ev(ChangeApplied {
                    change: change.clone(),
                }),
                &ev(PolicySet {
                    asset: s.asset.clone(),
                    up_bps_per_hour: 5_000,
                    down_bps_per_hour: UNBOUNDED,
                    window_secs: 3600,
                }),
            ],
        );
        assert_eq!(s.oracle.policy(&s.asset), Some(faster));
        assert_eq!(s.oracle.pending_change(&change), None);
    }

    #[test]
    fn binding_a_free_direction_waits_even_though_it_looks_stricter() {
        // for collateral a bounded downside would stop a real crash reaching liquidations
        let (s, _) = armed();
        s.oracle.set_policy(
            &s.asset,
            &Policy {
                down_bps_per_hour: 100,
                ..collateral()
            },
        );
        assert_eq!(s.oracle.policy(&s.asset), Some(collateral()));
        assert!(s
            .oracle
            .pending_change(&Change::Policy(s.asset.clone()))
            .is_some());
    }

    #[test]
    fn a_longer_window_waits() {
        let (s, _) = armed();
        s.oracle.set_policy(
            &s.asset,
            &Policy {
                window_secs: 7200,
                ..collateral()
            },
        );
        assert_eq!(s.oracle.policy(&s.asset), Some(collateral()));
        assert!(s
            .oracle
            .pending_change(&Change::Policy(s.asset.clone()))
            .is_some());
    }

    #[test]
    fn loosening_a_gate_waits() {
        let (s, _) = armed();
        let lax = Gate {
            min_cost_ratio_bps: 10_000,
            ..gate()
        };
        s.oracle.set_gate(&s.asset, &lax);
        assert_eq!(s.oracle.gate(&s.asset), Some(gate()));
        assert_eq!(
            s.oracle.pending_change(&Change::Gate(s.asset.clone())),
            Some(Pending {
                value: ChangeValue::Gate(lax),
                eta: NOW + DAY
            })
        );
    }

    #[test]
    fn replacing_sources_waits_and_rejects_bad_feeds_up_front() {
        let (s, f) = armed();
        let other = feed(&s.env, 7);
        let feeds = vec![&s.env, (other.address.clone(), s.asset.clone())];
        s.oracle.set_sources(&s.asset, &feeds);
        assert_eq!(s.oracle.sources(&s.asset).get(0).unwrap().oracle, f.address);
        assert_eq!(
            s.oracle.pending_change(&Change::Sources(s.asset.clone())),
            Some(Pending {
                value: ChangeValue::Sources(feeds),
                eta: NOW + DAY
            })
        );

        at(&s, NOW + DAY);
        s.oracle.apply_change(&Change::Sources(s.asset.clone()));
        assert_eq!(
            s.oracle.sources(&s.asset).get(0).unwrap().oracle,
            other.address
        );

        // invalid feeds are refused when they are queued, not a day later
        assert_eq!(
            s.oracle.try_set_sources(&s.asset, &vec![&s.env]),
            Err(Ok(err(OracleError::NoSources)))
        );
    }

    #[test]
    fn re_seeding_waits_and_sets_exactly_the_price_it_announced() {
        let (s, f) = armed();
        f.set(&s.asset, &12_000_000, &NOW);
        s.oracle.seed_anchor(&s.asset);
        events(
            &s,
            &[&ev(ChangeQueued {
                change: Change::Anchor(s.asset.clone()),
                value: ChangeValue::Anchor(12_000_000),
                eta: NOW + DAY,
            })],
        );
        assert_eq!(s.oracle.anchor(&s.asset).unwrap().price, 10_000_000);

        // the market moves during the delay; the announced price is what gets set
        at(&s, NOW + DAY);
        f.set(&s.asset, &50_000_000, &(NOW + DAY));
        s.oracle.apply_change(&Change::Anchor(s.asset.clone()));
        events(
            &s,
            &[
                &ev(ChangeApplied {
                    change: Change::Anchor(s.asset.clone()),
                }),
                &ev(AnchorSeeded {
                    asset: s.asset.clone(),
                    price: 12_000_000,
                }),
            ],
        );
        let anchor = s.oracle.anchor(&s.asset).unwrap();
        assert_eq!((anchor.price, anchor.timestamp), (12_000_000, NOW + DAY));
    }

    #[test]
    fn a_cancelled_change_is_gone() {
        let (s, _) = armed();
        let change = Change::Policy(s.asset.clone());
        s.oracle.set_policy(
            &s.asset,
            &Policy {
                up_bps_per_hour: 5_000,
                ..collateral()
            },
        );
        s.oracle.cancel_change(&change);
        events(
            &s,
            &[&ev(ChangeCancelled {
                change: change.clone(),
            })],
        );
        assert_eq!(s.oracle.pending_change(&change), None);

        at(&s, NOW + DAY);
        assert_eq!(
            s.oracle.try_apply_change(&change),
            Err(Ok(err(OracleError::NotQueued)))
        );
        assert_eq!(
            s.oracle.try_cancel_change(&change),
            Err(Ok(err(OracleError::NotQueued)))
        );
        assert_eq!(s.oracle.policy(&s.asset), Some(collateral()));
    }

    #[test]
    fn queueing_again_replaces_the_value_and_restarts_the_delay() {
        let (s, _) = armed();
        let change = Change::Policy(s.asset.clone());
        s.oracle.set_policy(
            &s.asset,
            &Policy {
                up_bps_per_hour: 5_000,
                ..collateral()
            },
        );
        at(&s, NOW + 3600);
        let second = Policy {
            up_bps_per_hour: 800,
            ..collateral()
        };
        s.oracle.set_policy(&s.asset, &second);
        assert_eq!(
            s.oracle.pending_change(&change),
            Some(Pending {
                value: ChangeValue::Policy(second),
                eta: NOW + 3600 + DAY
            })
        );
        at(&s, NOW + DAY);
        assert_eq!(
            s.oracle.try_apply_change(&change),
            Err(Ok(err(OracleError::TooEarly)))
        );
    }

    // ---- the delay itself

    #[test]
    fn lengthening_the_delay_applies_at_once_and_shortening_it_waits() {
        let (s, _) = armed();
        s.oracle.set_delay(&(2 * DAY));
        events(&s, &[&ev(DelaySet { secs: 2 * DAY })]);
        assert_eq!(s.oracle.delay(), 2 * DAY);

        s.oracle.set_delay(&3600);
        assert_eq!(
            s.oracle.delay(),
            2 * DAY,
            "shortening waits out the current delay"
        );
        assert_eq!(
            s.oracle.pending_change(&Change::Delay),
            Some(Pending {
                value: ChangeValue::Delay(3600),
                eta: NOW + 2 * DAY
            })
        );

        assert_eq!(
            s.oracle.try_set_delay(&(MAX_DELAY_SECS + 1)),
            Err(Ok(err(OracleError::InvalidDelay)))
        );
        s.oracle.set_delay(&MAX_DELAY_SECS);
        assert_eq!(s.oracle.delay(), MAX_DELAY_SECS);
    }

    #[test]
    fn with_no_delay_every_change_applies_at_once() {
        let (s, _) = armed();
        s.oracle.set_delay(&0);
        at(&s, NOW + DAY);
        s.oracle.apply_change(&Change::Delay);
        assert_eq!(s.oracle.delay(), 0);

        let faster = Policy {
            up_bps_per_hour: 5_000,
            ..collateral()
        };
        s.oracle.set_policy(&s.asset, &faster);
        assert_eq!(s.oracle.policy(&s.asset), Some(faster));
        assert_eq!(
            s.oracle.pending_change(&Change::Policy(s.asset.clone())),
            None
        );
    }

    #[test]
    fn a_new_admin_inherits_queued_changes_but_not_a_shortcut() {
        let (s, _) = armed();
        let change = Change::Policy(s.asset.clone());
        s.oracle.set_policy(
            &s.asset,
            &Policy {
                up_bps_per_hour: 5_000,
                ..collateral()
            },
        );

        let new = Address::generate(&s.env);
        s.oracle.propose_admin(&new);
        s.oracle.accept_admin();

        assert_eq!(
            s.oracle.try_apply_change(&change),
            Err(Ok(err(OracleError::TooEarly)))
        );
        at(&s, NOW + DAY);
        s.oracle.apply_change(&change);
        assert_eq!(s.env.auths()[0].0, new);
        assert_eq!(s.oracle.policy(&s.asset).unwrap().up_bps_per_hour, 5_000);
    }
}

// ---------------------------------------------------------------- quorum grace (issue #11)

mod quorum_grace {
    use super::{feed, setup, MockFeedClient, Setup, MAX_AGE, NOW};
    use crate::{Change, ChangeValue, OracleError, Pending, Policy, DEFAULT_DELAY_SECS, UNBOUNDED};
    use soroban_sdk::{testutils::Ledger, vec};

    const DAY: u64 = DEFAULT_DELAY_SECS;
    const WEEK: u64 = 7 * 24 * 3600;

    fn policy() -> Policy {
        Policy {
            up_bps_per_hour: 500,
            down_bps_per_hour: UNBOUNDED,
            window_secs: 86_400,
        }
    }

    /// Two feeds, quorum two, policy set and the anchor seeded on a calm market.
    fn armed() -> (Setup<'static>, [MockFeedClient<'static>; 2]) {
        let s = setup(2);
        let feeds = [feed(&s.env, 7), feed(&s.env, 7)];
        for f in &feeds {
            f.set(&s.asset, &10_000_000, &NOW);
        }
        s.oracle.set_sources(
            &s.asset,
            &vec![
                &s.env,
                (feeds[0].address.clone(), s.asset.clone()),
                (feeds[1].address.clone(), s.asset.clone()),
            ],
        );
        s.oracle.set_policy(&s.asset, &policy());
        s.oracle.seed_anchor(&s.asset);
        (s, feeds)
    }

    fn err(e: OracleError) -> soroban_sdk::Error {
        soroban_sdk::Error::from_contract_error(e as u32)
    }

    fn at(s: &Setup, t: u64) {
        s.env.ledger().set_timestamp(t);
    }

    #[test]
    fn defaults_to_failing_closed_exactly_as_before_this_setting_existed() {
        let (s, _) = armed();
        assert_eq!(s.oracle.quorum_grace(&s.asset), 0);
        at(&s, NOW + MAX_AGE + 1); // neither feed republished: quorum lost
        assert_eq!(s.oracle.lastprice(&s.asset), None);
    }

    #[test]
    fn grace_serves_the_last_known_quote_until_it_expires() {
        let (s, _) = armed();
        s.oracle.set_quorum_grace(&s.asset, &3_600);
        let anchor = s.oracle.anchor(&s.asset).unwrap();

        at(&s, NOW + MAX_AGE + 1_000); // past max_age: quorum really is lost
        assert_eq!(s.oracle.raw_price(&s.asset), None, "quorum really is lost");
        let quote = s.oracle.lastprice(&s.asset).unwrap();
        assert_eq!(
            (quote.price, quote.timestamp),
            (anchor.price, anchor.timestamp)
        );

        at(&s, NOW + 3_601); // past the grace window too
        assert_eq!(s.oracle.lastprice(&s.asset), None);
    }

    #[test]
    fn requires_a_seeded_anchor() {
        // a policy with no anchor yet: there is no "last known quote" to fall back to.
        let s = setup(2);
        s.oracle.set_policy(&s.asset, &policy());
        s.oracle.set_quorum_grace(&s.asset, &WEEK);
        assert_eq!(s.oracle.lastprice(&s.asset), None);
    }

    #[test]
    fn a_policy_less_asset_ignores_quorum_grace() {
        let s = setup(2);
        s.oracle.set_quorum_grace(&s.asset, &3_600); // settable even with nothing to apply to
        assert_eq!(
            s.oracle.lastprice(&s.asset),
            None,
            "no sources at all: no quorum, no policy"
        );
    }

    #[test]
    fn first_setting_applies_at_once_even_if_large() {
        let (s, _) = armed();
        s.oracle.set_quorum_grace(&s.asset, &(2 * 86_400));
        assert_eq!(s.oracle.quorum_grace(&s.asset), 2 * 86_400);
        assert_eq!(
            s.oracle
                .pending_change(&Change::QuorumGrace(s.asset.clone())),
            None
        );
    }

    #[test]
    fn lowering_the_grace_applies_at_once() {
        let (s, _) = armed();
        s.oracle.set_quorum_grace(&s.asset, &7_200);
        s.oracle.set_quorum_grace(&s.asset, &1_800);
        assert_eq!(s.oracle.quorum_grace(&s.asset), 1_800);
        assert_eq!(
            s.oracle
                .pending_change(&Change::QuorumGrace(s.asset.clone())),
            None
        );
    }

    #[test]
    fn raising_the_grace_waits_out_the_delay() {
        let (s, _) = armed();
        s.oracle.set_quorum_grace(&s.asset, &1_800);
        let change = Change::QuorumGrace(s.asset.clone());

        s.oracle.set_quorum_grace(&s.asset, &7_200);
        assert_eq!(
            s.oracle.quorum_grace(&s.asset),
            1_800,
            "a pool sees no change yet"
        );
        assert_eq!(
            s.oracle.pending_change(&change),
            Some(Pending {
                value: ChangeValue::QuorumGrace(7_200),
                eta: NOW + DAY,
            })
        );

        at(&s, NOW + DAY - 1);
        assert_eq!(
            s.oracle.try_apply_change(&change),
            Err(Ok(err(OracleError::TooEarly)))
        );
        assert_eq!(s.oracle.quorum_grace(&s.asset), 1_800);

        at(&s, NOW + DAY);
        s.oracle.apply_change(&change);
        assert_eq!(s.oracle.quorum_grace(&s.asset), 7_200);
        assert_eq!(s.oracle.pending_change(&change), None);
    }

    #[test]
    fn rejects_a_grace_longer_than_the_max_window() {
        let (s, _) = armed();
        assert_eq!(
            s.oracle.try_set_quorum_grace(&s.asset, &(WEEK + 1)),
            Err(Ok(err(OracleError::InvalidQuorumGrace)))
        );
        s.oracle.set_quorum_grace(&s.asset, &WEEK); // exactly the max is fine
        assert_eq!(s.oracle.quorum_grace(&s.asset), WEEK);
    }
}

// ---------------------------------------------------------------- pause (issue #20)

mod pause {
    use super::{feed, setup, MockFeedClient, Setup, NOW};
    use crate::{Change, ChangeValue, OracleError, Pending, Policy, DEFAULT_DELAY_SECS, UNBOUNDED};
    use soroban_sdk::{testutils::Ledger, vec};

    const DAY: u64 = DEFAULT_DELAY_SECS;

    fn policy() -> Policy {
        Policy {
            up_bps_per_hour: 500,
            down_bps_per_hour: UNBOUNDED,
            window_secs: 86_400,
        }
    }

    /// One feed, a collateral policy and a seeded anchor on a calm market.
    fn armed() -> (Setup<'static>, MockFeedClient<'static>) {
        let s = setup(1);
        let f = feed(&s.env, 7);
        f.set(&s.asset, &10_000_000, &NOW);
        s.oracle.set_sources(
            &s.asset,
            &vec![&s.env, (f.address.clone(), s.asset.clone())],
        );
        s.oracle.set_policy(&s.asset, &policy());
        s.oracle.seed_anchor(&s.asset);
        (s, f)
    }

    fn err(e: OracleError) -> soroban_sdk::Error {
        soroban_sdk::Error::from_contract_error(e as u32)
    }

    fn at(s: &Setup, t: u64) {
        s.env.ledger().set_timestamp(t);
    }

    #[test]
    fn defaults_to_unpaused() {
        let (s, _) = armed();
        assert!(!s.oracle.paused(&s.asset));
    }

    #[test]
    fn pausing_freezes_the_upward_band_at_the_anchor() {
        let (s, f) = armed();
        let anchor = s.oracle.anchor(&s.asset).unwrap().price;
        s.oracle.set_paused(&s.asset, &true);

        at(&s, NOW + 3_600); // an hour of room: without the pause, 5% of headroom
        f.set(&s.asset, &50_000_000, &(NOW + 3_600)); // a 5x pump
        assert_eq!(
            s.oracle.lastprice(&s.asset).unwrap().price,
            anchor,
            "paused: must not move at all above the anchor"
        );
    }

    #[test]
    fn pausing_does_not_block_a_real_drop() {
        let (s, f) = armed();
        s.oracle.set_paused(&s.asset, &true);

        at(&s, NOW + 300);
        f.set(&s.asset, &5_000_000, &(NOW + 300)); // -50%, the down direction is free
        assert_eq!(
            s.oracle.lastprice(&s.asset).unwrap().price,
            5_000_000,
            "paused must only freeze the upside; a real crash still reaches the quote"
        );
    }

    #[test]
    fn a_policy_less_asset_ignores_pause() {
        let s = setup(1);
        let f = feed(&s.env, 7);
        f.set(&s.asset, &10_000_000, &NOW);
        s.oracle.set_sources(
            &s.asset,
            &vec![&s.env, (f.address.clone(), s.asset.clone())],
        );
        s.oracle.set_paused(&s.asset, &true); // settable even with nothing to apply to
        assert_eq!(
            s.oracle.lastprice(&s.asset).unwrap().price,
            10_000_000,
            "no policy: quoted raw, same as if never paused"
        );
    }

    #[test]
    fn pausing_applies_at_once_even_while_already_queued_or_paused() {
        let (s, _) = armed();
        s.oracle.set_paused(&s.asset, &true);
        assert!(s.oracle.paused(&s.asset));
        assert_eq!(
            s.oracle.pending_change(&Change::Pause(s.asset.clone())),
            None
        );

        s.oracle.set_paused(&s.asset, &true); // already paused: still applies at once
        assert!(s.oracle.paused(&s.asset));
        assert_eq!(
            s.oracle.pending_change(&Change::Pause(s.asset.clone())),
            None
        );
    }

    #[test]
    fn unpausing_waits_out_the_delay() {
        let (s, _) = armed();
        s.oracle.set_paused(&s.asset, &true);
        let change = Change::Pause(s.asset.clone());

        s.oracle.set_paused(&s.asset, &false);
        assert!(s.oracle.paused(&s.asset), "a pool sees no change yet");
        assert_eq!(
            s.oracle.pending_change(&change),
            Some(Pending {
                value: ChangeValue::Pause(false),
                eta: NOW + DAY,
            })
        );

        at(&s, NOW + DAY - 1);
        assert_eq!(
            s.oracle.try_apply_change(&change),
            Err(Ok(err(OracleError::TooEarly)))
        );
        assert!(s.oracle.paused(&s.asset));

        at(&s, NOW + DAY);
        s.oracle.apply_change(&change);
        assert!(!s.oracle.paused(&s.asset));
        assert_eq!(s.oracle.pending_change(&change), None);
    }

    #[test]
    fn unpausing_resumes_normal_clamp_behaviour() {
        let (s, f) = armed();
        let anchor = s.oracle.anchor(&s.asset).unwrap().price;
        s.oracle.set_paused(&s.asset, &true);
        s.oracle.set_paused(&s.asset, &false);
        at(&s, NOW + DAY);
        s.oracle.apply_change(&Change::Pause(s.asset.clone()));

        at(&s, NOW + DAY + 3_600);
        f.set(&s.asset, &50_000_000, &(NOW + DAY + 3_600));
        let quote = s.oracle.lastprice(&s.asset).unwrap().price;
        assert!(
            quote > anchor,
            "unpaused: the usual band should allow some room again, got {quote}"
        );
    }
}
