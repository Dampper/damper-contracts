# Decision records

Short notes on why the contract is built the way it is. Each records the context, the decision and what it costs. Add a new record, or mark an old one superseded, when a design choice changes.

| # | Decision | Status |
| --- | --- | --- |
| [0001](0001-median-over-fresh-sources.md) | Median over fresh upstream feeds, with a quorum | Accepted |
| [0002](0002-asymmetric-anchor-clamp.md) | Asymmetric clamp around an anchor | Accepted |
| [0003](0003-keeper-only-anchor-updates.md) | Only a keeper can move the anchor | Accepted |
| [0004](0004-cost-gate-tightens-never-loosens.md) | A cost gate that only tightens | Accepted |
| [0005](0005-rates-fitted-to-real-data.md) | Fit the clamp and gate rates to measured data, not placeholders | Accepted |
| [0006](0006-coverage-guided-fuzzing.md) | Coverage-guided fuzzing of the pure price math, alongside the property tests | Accepted |
| [0007](0007-bounded-price-history.md) | A bounded price history, written by the keeper's pokes | Accepted |
| [0008](0008-admin-transfer-and-delayed-loosening.md) | Two-step admin transfer, and a delay on every change that loosens protection | Accepted |
| [0009](0009-quorum-grace.md) | A bounded fallback to the last known quote when an asset loses quorum, off by default | Accepted |
| [0010](0010-reflectors-real-contract-in-tests.md) | Test against Reflector's real contract, fetched and imported, not only a mock | Accepted |
| [0011](0011-emergency-pause.md) | An admin-triggered pause that freezes an asset's upside at the anchor | Accepted |
