# Reflector's real contract, for testing only

`reflector_pulse_v7.1.0.wasm` is the compiled bytecode of Reflector's pulse oracle
contract, fetched read-only from a live testnet deployment:

- Contract: `CCYOZJCOPG34LLQQ7N24YXBM7LL62R7ONMZ3G6WZAAYPB5OYKOMJRN63` (Stellar testnet)
- Fetched with `stellar contract fetch --id CCYOZJCOPG34LLQQ7N24YXBM7LL62R7ONMZ3G6WZAAYPB5OYKOMJRN63 --network testnet`, 2026-12-29
- `version()` on the deployed contract returns `7`, matching the `reflector-contract`
  release tag `v7.1.0_reflector-pulse-contract_cli28.1.0` (source:
  [reflector-network/reflector-contract](https://github.com/reflector-network/reflector-contract))
- Embedded protocol version: 28 (`stellar contract info interface`); SHA-256 of the
  file: `25fc306065cbb9b05461db78ec259802cb916053ba5b3ab911b0a72dd1a81439`

This is Reflector's real, deployed logic, not a hand-written stand-in for it: our own
`contracts/mock-feed` already covers "an admin-settable SEP-40 feed exists"; what that
cannot tell us is whether assumptions baked into our tests (particularly `decimals`,
the shape of a price update, and what "fresh" means) actually match what Reflector
does. This contract's live `decimals()` is 14, not the 7 our own mocks use everywhere
else, which is exactly the kind of mismatch issue #15 was opened to catch.

Used only in `#[cfg(test)]` code (`reflector_test.rs`), via `soroban_sdk::contractimport!`,
to run Reflector's own contract inside the test `Env` — never deployed, never linked
into the contract that ships.

## License

Reflector's contract is MIT licensed. Reproduced here as required for redistributing
its compiled bytecode as a test fixture:

```
MIT License

Copyright (c) 2023 StellarExpert Team

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
