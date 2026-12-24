//! The guard against Reflector's deployed contracts instead of `MockFeed` (issue #15).
//!
//! `fixtures/reflector.json` holds the wasm, configuration and prices of two Reflector feeds
//! as they stood on testnet at ledger 6420291. Kanatoko replays them here without a network
//! connection, so the guard calls the real contract and no price is set by hand.
//!
//! Wasm: Reflector Pulse v7.1.0, the `reflector-pulse-contract_v7.1.0.wasm` asset of
//! <https://github.com/reflector-network/reflector-contract/releases/tag/v7.1.0_reflector-pulse-contract_cli28.1.0>.
//! Both feeds run it, and `both_feeds_run_the_released_wasm` checks the hash.

use damper_guarded_oracle::{Asset, GuardedOracle, GuardedOracleClient, PriceData, UpstreamClient};
use kanatoko::{testnet, ScenarioFork};
use soroban_sdk::{
    bytesn, testutils::Address as _, testutils::Ledger, vec, Address, Env, Executable, Symbol, Vec,
};

const FIXTURE: &str = "tests/fixtures/reflector.json";

// Reflector's testnet feeds. Both quote in USD.
const CRYPTO_FEED: &str = "CCYOZJCOPG34LLQQ7N24YXBM7LL62R7ONMZ3G6WZAAYPB5OYKOMJRN63";
const FIAT_FEED: &str = "CCSSOHTBL3LEWUCBBEB5NJFC2OKFRC74OWEIJIZLRJBGAAU4VMU5NV4W";
/// The testnet XLM contract, the asset the demo deployment prices.
const XLM: &str = "CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC";

const MAX_AGE: u64 = 3600; // the demo deployment's

// ---------------------------------------------------------------- helpers

struct Setup<'a> {
    env: Env,
    crypto: UpstreamClient<'a>,
    fiat: UpstreamClient<'a>,
    oracle: GuardedOracleClient<'a>,
}

fn setup(fork: &ScenarioFork, min_sources: u32) -> Setup<'static> {
    let env = fork.env().clone();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let base = symbol(&env, "USD");
    let id = env.register(
        GuardedOracle,
        (admin, base, 7u32, 300u32, MAX_AGE, min_sources),
    );
    Setup {
        crypto: UpstreamClient::new(&env, &fork.contract(CRYPTO_FEED)),
        fiat: UpstreamClient::new(&env, &fork.contract(FIAT_FEED)),
        oracle: GuardedOracleClient::new(&env, &id),
        env,
    }
}

fn symbol(env: &Env, name: &str) -> Asset {
    Asset::Other(Symbol::new(env, name))
}

/// Two USD prices for one asset: EURC on the crypto feed and EUR on the fiat feed.
fn euro_sources(s: &Setup) -> Vec<(Address, Asset)> {
    vec![
        &s.env,
        (s.crypto.address.clone(), symbol(&s.env, "EURC")),
        (s.fiat.address.clone(), symbol(&s.env, "EUR")),
    ]
}

/// What the guard quotes for XLM when the crypto feed is its only source, asked for `upstream`.
fn quote_xlm(fork: &ScenarioFork, upstream: Asset) -> Option<PriceData> {
    let s = setup(fork, 1);
    let xlm = Asset::Stellar(fork.contract(XLM));
    let sources = vec![&s.env, (s.crypto.address.clone(), upstream)];
    s.oracle.set_sources(&xlm, &sources);
    s.oracle.lastprice(&xlm)
}

/// Runs offline. Reading a ledger entry the fixture does not hold is an error, so a `None` from
/// the guard is Reflector's answer and not a gap in the capture.
fn replay(scenario: impl Fn(&ScenarioFork)) {
    testnet().cache(FIXTURE).offline().run(scenario).unwrap();
}

// ---------------------------------------------------------------- tests

#[test]
fn both_feeds_run_the_released_wasm() {
    replay(|fork| {
        let s = setup(fork, 2);
        let released = bytesn!(
            &s.env,
            0x25fc306065cbb9b05461db78ec259802cb916053ba5b3ab911b0a72dd1a81439
        );
        for feed in [&s.crypto, &s.fiat] {
            assert_eq!(
                feed.address.executable(),
                Some(Executable::Wasm(released.clone()))
            );
        }
    });
}

#[test]
fn reflector_prices_are_normalized_from_14_decimals_to_7() {
    replay(|fork| {
        let s = setup(fork, 2);
        let eurc = symbol(&s.env, "EURC");
        s.oracle.set_sources(&eurc, &euro_sources(&s));
        for source in s.oracle.sources(&eurc).iter() {
            assert_eq!(source.decimals, 14);
        }

        let market = s.crypto.lastprice(&eurc).unwrap();
        let rate = s.fiat.lastprice(&symbol(&s.env, "EUR")).unwrap();
        assert_eq!(market.price, 1_0713094_2420870); // $1.0713 at 14 decimals
        assert_eq!(rate.price, 1_0688202_3232201); // $1.0688
        assert_eq!(market.timestamp, rate.timestamp);

        // the median of two is their mean, rounded down: (1_0713094 + 1_0688202) / 2
        let quote = PriceData {
            price: 1_0700648,
            timestamp: market.timestamp,
        };
        assert_eq!(s.oracle.raw_price(&eurc), Some(quote.clone()));
        assert_eq!(s.oracle.lastprice(&eurc), Some(quote));
    });
}

#[test]
fn quorum_is_lost_one_second_past_max_age() {
    replay(|fork| {
        let s = setup(fork, 2);
        let eurc = symbol(&s.env, "EURC");
        s.oracle.set_sources(&eurc, &euro_sources(&s));
        let quote = s.oracle.lastprice(&eurc);
        let published = quote.clone().unwrap().timestamp;

        s.env.ledger().set_timestamp(published + MAX_AGE);
        assert_eq!(s.oracle.raw_price(&eurc), quote);
        assert_eq!(s.oracle.lastprice(&eurc), quote);

        s.env.ledger().set_timestamp(published + MAX_AGE + 1);
        assert_eq!(s.oracle.raw_price(&eurc), None);
        assert_eq!(s.oracle.lastprice(&eurc), None);
        // Reflector itself still answers, so max_age is the only thing refusing the old price
        assert_eq!(s.crypto.lastprice(&eurc).unwrap().timestamp, published);
    });
}

#[test]
fn xlm_has_a_price_only_under_reflectors_own_key() {
    // The demo's mock feeds are keyed by the XLM contract address. Reflector's USD feed does not
    // know that key: set_sources accepts it, and the guard never has a price.
    replay(|fork| {
        let by_address = quote_xlm(fork, Asset::Stellar(fork.contract(XLM)));
        assert_eq!(by_address, None);
    });
    replay(|fork| {
        let by_symbol = quote_xlm(fork, symbol(fork.env(), "XLM"));
        assert_eq!(by_symbol.unwrap().price, 1_200_892); // $0.1201
    });
}

/// Captures the feeds again: `cargo test --test reflector -- --ignored`. The ledger and prices in
/// this file then need updating. A test that reads a storage entry no other test reads needs the
/// same read here first.
#[test]
#[ignore = "reads testnet and rewrites the fixture"]
fn refresh_fixture() {
    let reads = |fork: &ScenarioFork| {
        let s = setup(fork, 1);
        let eurc = symbol(&s.env, "EURC");
        s.oracle.set_sources(&eurc, &euro_sources(&s));
        s.oracle.lastprice(&eurc);

        let xlm = Asset::Stellar(fork.contract(XLM));
        let keys = [xlm.clone(), symbol(&s.env, "XLM")];
        let sources = keys.map(|key| (s.crypto.address.clone(), key));
        s.oracle
            .set_sources(&xlm, &Vec::from_array(&s.env, sources));
        s.oracle.lastprice(&xlm);
    };
    testnet().cache(FIXTURE).refresh().run(reads).unwrap();
}
