# trustline-sdk

A Rust / Soroban SDK for protecting Stellar smart contracts from unauthorized access and malicious transactions by integrating Trustline's Oracle with on-chain data sources.

**Compatible with `soroban-sdk` 28.x.**

## 30-second example

```toml
[dependencies]
trustline-sdk = "0.4"
soroban-sdk = "28"
```

```rust
#![no_std]
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env};
use trustline_sdk::{init_validation_engine, require_trustline};

#[contract]
pub struct MyContract;

#[contractimpl]
impl MyContract {
    pub fn __constructor(
        env: Env,
        validation_engine_wasm_hash: Option<BytesN<32>>,
        validation_engine: Option<Address>,
        validation_engine_owner: Address,
    ) {
        init_validation_engine(
            &env,
            validation_engine_wasm_hash,
            validation_engine,
            &validation_engine_owner,
        );
    }

    /// The contract's engine: you need its address to register the contract.
    pub fn validation_engine(env: Env) -> Address {
        trustline_sdk::validation_engine(&env)
    }

    pub fn transfer(env: Env, sender: Address, amount: i128) {
        sender.require_auth();
        require_trustline!(env, sender, amount, "transfer"());
        // … business logic …
    }
}
```

Your contract deploys its own Validation Engine, from the WASM hash published for your network in [`deployments.json`](https://github.com/TrustLine-id/stellar-validation-engine/blob/master/deployments.json), with `validation_engine_owner` as its admin. To reuse an existing engine instead, pass its contract id as `validation_engine` and deploy your contract from the engine's admin account.

`require_trustline!` fails until Trustline has published a proof for that exact call: see [From zero to a first protected call](https://github.com/TrustLine-id/stellar-sdk#from-zero-to-a-first-protected-call).

Use `require_trustline_addrs!` when recipients / tokens must be screened:

```rust
require_trustline_addrs!(
    env, sender, amount,
    "transfer_to"(recipient),
    [recipient],
);
```

Use `require_trustline_adv!` when you need an explicit `ValidationMode` (today only `Dapp`).

## License

Copyright (c) 2026 [Trustline Digital Asset Ltd.](https://www.trustline.id). All rights reserved. MIT — see [LICENSE](../../LICENSE) in the repository root.

## More documentation

- [Repository README](https://github.com/TrustLine-id/stellar-sdk#readme) — architecture, API reference, example contracts
- [Changelog](https://github.com/TrustLine-id/stellar-sdk/blob/master/CHANGELOG.md)
