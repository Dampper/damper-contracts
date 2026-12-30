# Roadmap

Status of the contracts. The repository README carries the design; this file tracks what is done and what is next.

## Done

- **M1.** Median and quorum over fresh upstream feeds, anchor clamp with per-asset policy, keeper-only anchor updates, YieldBlox replay, testnet demo deployment.
- **Manipulation-cost gate.** The keeper publishes market evidence and the oracle tightens its clamp where an attack would pay. It can only tighten.
- **Property tests and stateful fuzzing** of the clamp, the gate and the whole contract, with a weekly deep run.
- **Fit the rates and ratios to data.** The testnet demo's clamp rate, tight rate and cost ratio were placeholders; they are now fitted to 180 days of real XLM/USDC trade history and the backend scanner's own risk tiers ([ADR 0005](docs/adr/0005-rates-fitted-to-real-data.md)). This is one asset's numbers from one market, not a contract default — a different asset needs its own pull of the same analysis.
- **Coverage-guided fuzzing** of the clamp, the gate and `effective_policy` with `cargo-fuzz`, run weekly alongside the property tests ([ADR 0006](docs/adr/0006-coverage-guided-fuzzing.md)).
- **Historical lookups.** `price` and `prices` read a bounded history of the last 64 quotes, written by the keeper's pokes and never read by `lastprice` ([ADR 0007](docs/adr/0007-bounded-price-history.md)).
- **Admin key risk.** Two-step admin transfer, and a delay on every change that would loosen an asset's protection, announced on-chain with its exact value ([ADR 0008](docs/adr/0008-admin-transfer-and-delayed-loosening.md)). A multisig or governance contract as the admin is the remaining step, and needs no contract change.
- **Quorum loss.** `set_quorum_grace` lets `lastprice` keep serving the last known quote for a bounded, admin-set window after an asset loses quorum, off by default and queued behind the delay like any other loosening ([ADR 0009](docs/adr/0009-quorum-grace.md)).
- **Tested against Reflector's real contract.** Decimals normalisation and freshness handling now run against Reflector's own, real bytecode (fetched from a live testnet deployment), not only our own mock feed ([ADR 0010](docs/adr/0010-reflectors-real-contract-in-tests.md)).
- **Emergency pause.** `set_paused` freezes an asset's upside at the anchor immediately, whatever the policy or gate allow, while the downward direction stays untouched; lifting it waits out the delay like any other loosening ([ADR 0011](docs/adr/0011-emergency-pause.md)).

## Next

- **Formal verification.** Coverage-guided fuzzing still samples (more systematically than random, but still execution, not proof); a verifier such as Kani would prove properties like "the clamp never panics" for every input, not just every input tried.
- **Coverage-guided fuzzing of the host-facing entry points.** The cargo-fuzz targets reach the pure math only; the contract's `#[contractimpl]` methods (`poke`, `set_policy`, ...) are covered by the stateful property test, but not by a coverage-guided one, since that needs a full Soroban `Env` per iteration rather than a single structured value.

## Later

- **A real Blend pool on testnet using Damper as its oracle.** Blocked, not abandoned: testnet BLND has no faucet and almost no DEX depth, and the Backstop Bootstrapper contract only splits a deposit between two parties, it does not supply the tokens. Revisit if Blend's testnet BLND/USDC becomes available another way (their Discord, most likely), or if the project later wants a self-deployed mock Comet/backstop stack purely to prove the integration — that would be a sandbox we control, not Blend's real shared testnet, so it stands on its own rather than as evidence. The project's actual evidence does not depend on this: the scanner already analyzes real, live mainnet Blend pools, and the YieldBlox replay is real history.
- NAV-attested feeds for regulated real-world assets, so they can be priced without relying on thin DEX markets.
