# Changelog

All notable changes to the **`trustline-sdk`** crate are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.4.0] - Unreleased

### Added

- Example contract `trustlined-timelock` (not published): OpenZeppelin's timelock controller
  (`stellar-governance` 0.8) whose `schedule` requires a Trustline proof for the proposer, with a
  delay and a Trustline requirement per operation (target + function name). It acts only where it
  was set up to: only configured operations, and operations on the timelock itself, can be
  scheduled (`#5008` otherwise, even on the escape delay). Operations on the timelock itself need a
  proof and the default delay (at least 1 day, 17,280 ledgers, so that cancellers can always veto
  them), allowing an operation included; reconfiguring or removing an
  operation needs its current delay; `cancel` and `execute` never need a proof. An escape delay
  (`escape_delay`, e.g. 7 days) lets proposers schedule any allowed operation without a proof, so
  that the timelock can still repair the Validation Engine it relies on. Besides the proposers, `cancellers` passed to
  the constructor can veto any operation. `execute_now` runs an operation configured with a zero
  delay right away, in one call, when the floor is zero too, so that the timelock can also stand in
  front of roles that act at once, as a firewall does (`#5007` for operations that must be
  scheduled). A ready operation that is not executed within the grace period (`grace_period`, at least
  7 days, 30 days recommended) expires: it is as if it had never been scheduled, so that a forgotten
  one cannot be executed much later. The expiration is set when the operation is scheduled
  (`get_expiration`), so `set_grace_period` applies only to the operations scheduled afterwards. No change to the `trustline-sdk` crate.
- `init_validation_engine(env, wasm_hash, engine, initial_owner)`: deploys the contract's Validation
  Engine, or adopts an existing one. `deploy_validation_engine(env, wasm_hash, initial_owner)`
  deploys a new engine from its published WASM hash in the contract's constructor, in the same
  transaction, with `initial_owner` as its admin and the default durations
  (`DEFAULT_AUTO_VALIDITY_SECS`, `DEFAULT_MANUAL_VALIDITY_SECS`, `DEFAULT_MAX_SKEW_SECS`); its address
  derives from the contract's. Events `ValidationEngineDeployed` and `ValidationEngineAdopted`.
  `ValidationEngineClient` gains `admin` and `trustline_oracle_enabled`.
- `TrustlineError`: the crate's errors are numbered, since a panic message is lost once a contract is
  compiled to WASM: `InvalidValidationEngine` (`#6001`), `AlreadyInitialized` (`#6002`) and
  `ValidationEngineNotSet` (`#6003`, a protected call on a contract without an engine).

### Changed

- **Breaking:** `set_validation_engine` (adopting an existing engine) checks the binding, since a
  contract is bound to its engine for good. The address must be a Validation Engine: it must answer
  `admin()` and `trustline_oracle_enabled()`, and the call fails with `InvalidValidationEngine` (`#6001`)
  otherwise (an account, a missing contract, another contract). The engine's admin must authorize
  the binding (`admin.require_auth()`). Before, any address was stored, and a wrong one left the
  contract, and any role it holds on another contract, unusable. The engine is set once: a second
  call fails with `AlreadyInitialized` (`#6002`). **Migration:** deploy contracts that reuse an engine from
  the engine's admin; test engines must implement `admin` and `trustline_oracle_enabled` (the
  `mock-validation-engine` does, with `set_admin`).
- **Breaking:** the example contracts deploy or adopt their engine through `init_validation_engine`:
  their constructors take `(validation_engine_wasm_hash, validation_engine, owner)` in place of
  `validation_engine`. `trustline-firewall`: `(target, validation_engine_wasm_hash,
  validation_engine, initial_owner, initial_operator, initial_public_forward)`, and a new
  `validation_engine()` view; `payment-forwarder`: `(validation_engine_wasm_hash, validation_engine,
  validation_engine_owner)`; `trustlined-timelock`: `(..., configs, validation_engine_wasm_hash,
  validation_engine, validation_engine_owner)`.

### Security

- `trustlined-timelock` is its own admin, for good. Its settings (`set_operation_config`,
  `clear_operation_config`, `set_default_delay`, `set_escape_delay`, `update_delay`) now need the
  timelock's own authorization instead of the admin's, and `transfer_admin_role`, `renounce_admin`
  and `set_role_admin` fail (`AdminLocked`, `#5006`). Before, one operation on the default delay
  could hand the admin to an outside account, which could then shorten every other delay at once.
  The constructor no longer takes an `admin`.

### Documentation

- README: from zero to a first protected call. Deploy the contract with the Validation Engine's
  published WASM hash (it deploys its own engine), register the contract on the Onboarding Portal, get the account's client id, call the
  WebSDK's `validate()` right before the invocation, and what `Error(Contract, #5)` means when there
  is no proof.
- A timelock must not own a `trustline-firewall`, whose settings would be locked: the timelock
  replaces the firewall instead.

## [0.3.0] - 2026-12-10

### Changed

- **Breaking:** requires **`soroban-sdk` 28.x** (Stellar Protocol 28, live on mainnet since
  2026-09-16) instead of 27.x. Contracts using the crate must move to `soroban-sdk` 28 as well:
  two `soroban-sdk` majors cannot be mixed in one contract. No API change in the crate itself.
  This aligns with the OpenZeppelin Stellar contracts 0.8 (`stellar-access`, `stellar-governance`),
  which require `soroban-sdk` 28.

### Compatibility

- **`soroban-sdk` 28.x** (Soroban WASM target `wasm32v1-none`; build with Stellar CLI 25.2.0 or
  later, CI pins 27.1.0).

## [0.2.0] - 2026-09-29

### Added

- `require_trustline!` / `require_trustline_addrs!` / `require_trustline_adv!` macros — encode intent `data` from an action name + args, then call the VE in one step.
- `encode_intent` helper (`encode_call_data` + `ToXdr` args).

### Changed

- Low-level helpers renamed to `require_trustline_raw` / `require_trustline_addrs_raw` / `require_trustline_adv_raw` (pre-built `data` blob).
- Example contracts (`payment-forwarder`, `trustline-firewall`, `test-trustlined-client`) no longer export `*_intent_data` helpers; the backend rebuilds intent `data` from structured `functionPrototype` + args.

### Compatibility

- **`soroban-sdk` 27.x** (Stellar Protocol 23 / Soroban v2 WASM target `wasm32v1-none`).

## [0.1.0] - 2026-08-28

### Added

- Initial release of the **`trustline-sdk`** Soroban integration crate.
- Deterministic intent hashing: `intent_id`, `final_tx_id`.
- `ValidationMode` (currently `Dapp` only).
- Integrator CPI helpers: `require_trustline`, `require_trustline_addrs`, `require_trustline_adv`, `check_trustline_status`, `check_status_addrs`.
- `ValidationEngineClient` for typed VE CPI (`require_*` / `check_*`).
- Instance wiring: `set_validation_engine`, `validation_engine`, `encode_call_data`.
- Unit tests for intent hash determinism and `encode_call_data` stability.
- Example contracts in this repository (not published to crates.io):
  - `payment-forwarder` — guarded native / SEP-41 transfers
  - `trustline-firewall` — access-controlled gateway + generic `forward` (owner / operators / `public_forward`)
  - `protected-counter` — minimal admin-gated target for firewall demos

### Compatibility

- **`soroban-sdk` 27.x** (Stellar Protocol 23 / Soroban v2 WASM target `wasm32v1-none`).

### Notes

- Deploy a Validation Engine instance separately ([stellar-validation-engine](https://github.com/TrustLine-id/stellar-validation-engine)); pass its contract id to `set_validation_engine` at construction.
- End-to-end oracle → guarded invoke tests live in the validation-engine repository.

[0.4.0]: https://github.com/TrustLine-id/stellar-sdk/releases/tag/v0.4.0
[0.3.0]: https://github.com/TrustLine-id/stellar-sdk/releases/tag/v0.3.0
[0.2.0]: https://github.com/TrustLine-id/stellar-sdk/releases/tag/v0.2.0
[0.1.0]: https://github.com/TrustLine-id/stellar-sdk/releases/tag/v0.1.0
