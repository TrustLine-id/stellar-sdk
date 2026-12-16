# Trustline Stellar SDK

> Part of the Trustline Stellar / Soroban stack, developed with support from the [Stellar Community Fund](https://communityfund.stellar.org) (**SCF #44**).

A Rust / Soroban SDK for protecting Stellar smart contracts from unauthorized access and malicious transactions by integrating Trustline's Oracle with on-chain data sources.

## Features

- ✅ **Transaction Validation** — Validate invocations with customizable off-chain policies
- ✅ **Sanctions Checking** — Verify addresses against an on-chain sanctions list
- ✅ **Validation Modes** — Intent hash domain; currently **`Dapp` only** (extensible later)
- ✅ **Address Verification** — Check sender and related addresses for compliance
- ✅ **Thin CPI helpers** — `require_trustline!` / `require_trustline_addrs!` / `require_trustline_adv!` (+ low-level `*_raw`)
- ✅ **SEP-41 / native SAC examples** — Payment Forwarder for guarded transfers
- ✅ **Firewall gateway example** — Trustline Firewall with owner / operators / `public_forward` + generic `forward`
- ✅ **Flexible Integration** — Deploy a Validation Engine with your contract, or reuse an existing one
- ✅ **Trustline-protected timelock** — OpenZeppelin timelock whose proposals need a Trustline proof, with a delay per operation

## Installation

Add the SDK crate to your contract:

```toml
[dependencies]
trustline-sdk = "0.4"
soroban-sdk = "28"
```

Or depend on a Git tag:

```toml
trustline-sdk = { git = "https://github.com/TrustLine-id/stellar-sdk", tag = "v0.4.0" }
```

See [CHANGELOG.md](CHANGELOG.md) for release notes.

## Architecture

Validation is performed through a small set of on-chain/off-chain components:

- **Your contract** — Calls `require_trustline!` / `require_trustline_addrs!` / `require_trustline_adv!` (or low-level `*_raw`) before sensitive operations. It holds the address of a **Validation Engine instance**.
- **Validation Engine instance** — Per-client deployed contract (typically `TrustlineOracleVE`). Upgradeable via `upgrade(new_wasm_hash)` by the instance admin. Internally talks to the Trustline Registry and an optional sanctions list.
- **Trustline Registry** — Shared Trustline-controlled contract (in [stellar-validation-engine](https://github.com/TrustLine-id/stellar-validation-engine), not this SDK): oracle allowlist + key → address resolution (e.g. sanctions lists).
- **Trustline's Oracle backend** — Off-chain service that publishes proofs with `add_tx(oracle, …)` (`oracle.require_auth()` + `registry.is_oracle`).
- **Sanctions list** — Optional contract exposing `is_sanctioned(Address) -> bool`, registered under a registry key and resolved by the VE.

In short: your contract → Validation Engine instance → (registry + optional sanctions) + Oracle backend.

Your contract deploys its own VE instance from the published WASM hash, in its `__constructor`, or reuses an existing one: both go through `init_validation_engine` (see [Deploying a new Validation Engine instance](#deploying-a-new-validation-engine-instance) and [Using an existing Validation Engine instance](#using-an-existing-validation-engine-instance)).

## Quick Start

### Basic contract integration

```rust
#![no_std]
use soroban_sdk::{contract, contractimpl, Address, BytesN, Env};
use trustline_sdk::{init_validation_engine, require_trustline, require_trustline_addrs};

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

    pub fn transfer_to(env: Env, sender: Address, recipient: Address, amount: i128) {
        sender.require_auth();
        require_trustline_addrs!(
            env, sender, amount,
            "transfer_to"(recipient),
            [recipient],
        );
        // … business logic …
    }
}
```

### Validation Engine owner

The third argument, `validation_engine_owner`, is the admin of the Validation Engine deployed with your contract (it also becomes the engine's auditor and only pauser). Pass your deployer account to keep the usual flow (onboard and configure the engine, then hand its admin over to a timelock), or your multisig directly. The argument is ignored when reusing an existing engine (see below).

### Using an existing Validation Engine instance

To reuse an engine, pass its contract id as `validation_engine` (the WASM hash and the owner are then ignored):

```rust
init_validation_engine(&env, None, Some(existing_engine), &owner);
// or directly: set_validation_engine(&env, &existing_engine);
```

A contract is bound to its engine for good, so reusing one is checked:

- the address must be a Validation Engine: the deployment fails with `InvalidValidationEngine` (`#6001`, see [how to read it](#errors-of-the-sdk)) for an account, a missing contract or another contract;
- the engine's admin must authorize it (`admin.require_auth()`): deploy your contract from the engine's admin account. When that account sends the deployment, its signature of the transaction is enough.

Once the engine's admin is a timelock, which cannot deploy contracts, **no new contract can reuse the engine**. Contracts meant to share an engine (for example a vault and its adapters) must therefore be deployed together, from the admin account, before the admin is handed over to the timelock. A contract added later gets its own engine.

If the engine can no longer validate proofs, its admin repairs it: `upgrade`, `update_validation_registry`, or, as a last resort, `set_validation_configuration` with Trustline disabled.

### Deploying a new Validation Engine instance

To deploy a new engine, pass the TrustlineOracleVE WASM hash of your network (on the [Supported Blockchains](https://dev.trustline.id/implementation-list) page, also in the [`deployments.json`](https://github.com/TrustLine-id/stellar-validation-engine/blob/master/deployments.json) of stellar-validation-engine) and `None` for the engine. The engine is deployed and initialized **atomically** during your contract's deployment, from your contract's own address, so it needs no other signature:

```rust
init_validation_engine(&env, Some(wasm_hash), None, &owner);
// or directly: deploy_validation_engine(&env, &wasm_hash, &owner);
```

The engine is created with the default durations: a proof can be used for `DEFAULT_AUTO_VALIDITY_SECS` (30 minutes) once published, or `DEFAULT_MANUAL_VALIDITY_SECS` (5 days) when the engine's auditor approves it, and `DEFAULT_MAX_SKEW_SECS` (60 seconds) is the clock difference it tolerates. Every call to `init_validation_engine`, `deploy_validation_engine` or `set_validation_engine` after the first fails with `AlreadyInitialized` (`#6002`).

### Finding the engine

The engine's address derives from your contract's. Read it with your contract's `validation_engine()` view after deployment, or from the `ValidationEngineDeployed` event (`ValidationEngineAdopted` when an existing engine is reused): you need it to register your contract.

### Integration constraints

#### Required

- Call `init_validation_engine` (or `deploy_validation_engine` / `set_validation_engine`) once at construction (or an equivalent initializer). To reuse an engine, deploy from its admin: it requires its authorization.
- Pass explicit `sender`, `value`, and `data` into Trustline helpers — Soroban has no ambient call context for those fields.
- Call `sender.require_auth()` (or the appropriate auth) in your contract **before** enforcing Trustline on that sender.

#### Recommended

- Keep `data` canonical and stable for each protected method (it is part of the intent id). Prefer `require_trustline!` / `require_trustline_addrs!` with an inline action name so encoding stays next to the check; the backend rebuilds the same bytes from structured `functionPrototype` + args.
- Include recipients / tokens in the `addresses` list of `require_trustline_addrs!` when they matter to policy or sanctions.
- Prefer upgrading the **VE instance** over forking validation logic into the dapp WASM.

## From zero to a first protected call

`require_trustline!` fails until Trustline has published a proof for that exact call. Four steps get you
there:

1. **Deploy your contract** with the TrustlineOracleVE WASM hash of your network, on the
   [Supported Blockchains](https://dev.trustline.id/implementation-list) page (also in the
   [`deployments.json`](https://github.com/TrustLine-id/stellar-validation-engine/blob/master/deployments.json)
   of stellar-validation-engine). It deploys its own Validation Engine in the same transaction, with
   `validation_engine_owner` as its admin (with the constructor of the example above):

   ```bash
   stellar contract deploy --wasm <your_contract.wasm> --network testnet --source-account <you> -- \
     --validation-engine-wasm-hash '"<VE_WASM_HASH>"' --validation-engine-owner <you>
   stellar contract invoke --id <CONTRACT_ID> --network testnet --source-account <you> -- validation_engine
   ```

   The Stellar CLI reads `Option` arguments as JSON: quote the value inside the shell quotes, as
   above, and leave the argument out (or pass `null`) for `None`.

   To protect an existing contract instead, deploy a Trustline Firewall in front of it, the same way.
   To share an engine between contracts, deploy them from its admin, passing `--validation-engine
   '"<VE_ID>"'`. Hand the admin over to a timelock or a multisig later, once the contracts that use the
   engine are deployed: see
   [VE admin](https://github.com/TrustLine-id/stellar-validation-engine#ve-admin-admin).
2. **Register it** on the [Onboarding Portal](https://onboarding.trustline.id): its network, its
   contract id (with a Firewall, the firewall's), its Validation Engine, and the policies mapped to its
   protected functions.
3. **Copy the client id** of your Onboarding Portal account: one for the account, whatever the number
   of dApps and contracts it registers.
4. **In your frontend**, call `trustline.validate()` of the [WebSDK](https://github.com/TrustLine-id/websdk)
   with that client id (`chainId` `'1'` on mainnet, `'2'` on testnet), right before the invocation.
   When the action is approved, it publishes the proof on chain. Then sign the invocation with the same
   sender, contract, amount, function and arguments.

If the call fails with `Error(Contract, #5)` (`NotApproved`), there is no proof for that exact call:

- the contract is not registered, or the function has no policy;
- `validate()` was not called, or the action was not approved;
- the invocation differs from what was validated: sender, amount, function or an argument;
- the proof expired, or an earlier call already used it: each proof covers one call.

The engine's other errors: `#6` (`Sanctioned`) means that the sender, or an address passed to
`require_trustline_addrs!`, is sanctioned, and `#10` (`Paused`) that the engine is paused.

## API Reference

### Helpers

`require_trustline*!` / `require_trustline_*_raw` and `check_*` serve different roles:

| Helper | Role | Enforces? |
|--------|------|-----------|
| `require_trustline!(…)` | Encode action + args, then enforce | Yes |
| `require_trustline_addrs!(…)` | Same + address list for sanctions / policy | Yes |
| `require_trustline_adv!(…)` | Same + explicit `ValidationMode` | Yes |
| `require_trustline_raw(...)` | Enforce with a pre-built `data` blob | Yes |
| `require_trustline_addrs_raw(...)` | Same + address list | Yes |
| `require_trustline_adv_raw(...)` | Same + explicit `ValidationMode` | Yes |
| `check_trustline_status(...)` | Query only | No |
| `check_status_addrs(...)` | Query + addresses | No |

Use `require_*` to guard state-changing operations. Use `check_*` only when you need a boolean (e.g. conditional UI / branching). A `check_*` alone does not block execution.

> Soroban limits contract export names to 32 bytes. Short names on the VE (`require_trustline_addrs`, `check_status_addrs`, …) cover the overloads — see the Validation Engine README.

#### `require_trustline!` / `require_trustline_addrs!` / `require_trustline_adv!`

Preferred macros: encode intent `data` from an action name + args, then call the VE.

```rust
require_trustline!(env, sender, amount, "transfer"());

require_trustline_addrs!(
    env, sender, amount,
    "transfer_to"(recipient),
    [recipient],
);

require_trustline_adv!(
    env, ValidationMode::Dapp, sender, amount,
    "transfer_to"(recipient),
    [recipient],
);
```

The action string and argument order must match what the Trustline backend / WebSDK sends as `functionPrototype` + positional `args`.

#### `require_trustline_raw`

**Enforcing call** (low-level). Requires an approved intent for `sender` / `value` / `data`. Panics if not compliant.

```rust
require_trustline_raw(&env, &sender, amount, &data);
```

#### `require_trustline_addrs_raw`

Same as above, plus an address list screened by policy / sanctions (e.g. recipient, token).

```rust
let addresses = soroban_sdk::vec![&env, recipient.clone(), token.clone()];
require_trustline_addrs_raw(&env, &sender, amount, &data, &addresses);
```

#### `require_trustline_adv_raw`

Same as `require_trustline_addrs_raw`, plus an explicit [`ValidationMode`].

```rust
require_trustline_adv_raw(
    &env, ValidationMode::Dapp, &sender, amount, &data, &addresses,
);
```

#### `check_trustline_status` / `check_status_addrs`

Non-destructive queries. Return `true` if compliant, `false` otherwise.

#### `init_validation_engine` / `deploy_validation_engine` / `set_validation_engine` / `validation_engine`

```rust
init_validation_engine(&env, wasm_hash, engine, &owner); // deploys, or adopts `engine` if `Some`
deploy_validation_engine(&env, &wasm_hash, &owner);       // deploys a new engine
set_validation_engine(&env, &engine);                     // adopts an existing engine
let ve = validation_engine(&env);
```

Store the VE address under instance key `VE`, once. A deployed engine is checked and announced with
`ValidationEngineDeployed`; an adopted one must be a Validation Engine (`#6001`
otherwise), its admin must authorize the binding, and it is announced with `ValidationEngineAdopted`.
See [Deploying a new Validation Engine instance](#deploying-a-new-validation-engine-instance) and
[Using an existing Validation Engine instance](#using-an-existing-validation-engine-instance).

##### Errors of the SDK

These errors (`TrustlineError`) come from your own contract, so keep their codes free in it:

| Code | Error | Meaning |
|---|---|---|
| 6001 | `InvalidValidationEngine` | The address is not a Validation Engine (an account, a missing contract, another contract), or neither an engine nor a WASM hash was given. |
| 6002 | `AlreadyInitialized` | The contract already has its engine. |
| 6003 | `ValidationEngineNotSet` | The contract has no engine: its constructor did not call `init_validation_engine`. |

When a constructor fails, the network only reports `Error(Context, InvalidAction)`, whatever the contract's own error. To see it, add `-v` to `stellar contract deploy` and look for the code in the events (`"error":{"contract":6001}`).

#### `intent_id`

Deterministic intent id used by the oracle backend and the on-chain VE:

```text
sha256(xdr(network_id, mode, sender, protocol, value, data))
```

Backend and on-chain code **must** use the same function for reconciliation.

#### `encode_call_data` / `encode_intent`

Low-level helpers to build a stable `data` blob (prefer the `require_trustline*!` macros):

```rust
let data = encode_intent(&env, "pay", (destination, amount));
// or: encode_call_data(&env, "pay", &args_bytes);
```

### Types

- `ValidationMode` — currently `Dapp` only (reserved for future domains)

`TxState` lives in the **[stellar-validation-engine](https://github.com/TrustLine-id/stellar-validation-engine)** repository (oracle / backend surface), not in this SDK.

### Clients

- `ValidationEngineClient` — integrator CPI only (`require_trustline*` / `check_*`)

Oracle / backend methods (`add_tx`, `get_tx_state`, feature flags, …) use `ValidationOracleClient` from the [stellar-validation-engine](https://github.com/TrustLine-id/stellar-validation-engine) repository.

## Validation Modes

Modes only affect the intent hash domain. Policy content stays off-chain.

- **`Dapp`** (only supported mode for now) — Standard dapp validation

Additional modes may be introduced later. Use `require_trustline_adv!` / `require_trustline_adv_raw` when you need an explicit mode; today that must be `Dapp`.

## Examples

### Payment Forwarder

Guarded native / SEP-41 transfers. See [`contracts/payment-forwarder`](contracts/payment-forwarder):

- `pay_native` — SAC transfer (typically native XLM) guarded by Trustline
- `pay_tokens` — SEP-41 transfer guarded by Trustline

Constructor: `(validation_engine_wasm_hash, validation_engine, validation_engine_owner)`, see [Basic contract integration](#basic-contract-integration).

### Trustline Firewall (access-controlled gateway)

Protect a third-party contract **without** embedding Trustline in the target. See [`contracts/trustline-firewall`](contracts/trustline-firewall).

1. Deploy the target with **admin/owner = Trustline Firewall** address
2. Operate the target only through the firewall
3. Firewall runs Trustline, then CPI-forwards to the target

Constructor: `(target, validation_engine_wasm_hash, validation_engine, initial_owner, initial_operator, initial_public_forward)`. `initial_owner` is the admin of the firewall, and of the Validation Engine if a new one is deployed. The firewall is bound to its engine for good: a new engine is deployed with it, and an existing one is checked (see [Using an existing Validation Engine instance](#using-an-existing-validation-engine-instance)). `validation_engine()` returns it.

When a protocol has several distinct roles, deploy **one firewall per role** — each with its own operators and Trustline validation — rather than a single shared forwarder for all roles. To give a role delays, cancellers or an escape hatch as well, give it to a [Trustline-protected timelock](#trustline-protected-timelock) instead of a firewall.

#### Access model

| Role | Scope |
|------|-------|
| **`owner`** | Single admin — `set_target`, `set_owner`, `set_operator`, `set_public_forward` (all Trustline-protected) |
| **`is_operator`** | Addresses allowed on `forward` when `public_forward` is false |
| **`public_forward`** | When `true`, any authenticated initiator may `forward` (still Trustline-gated) |

The owner must be an account that can authenticate with Trustline, **not a timelock**: its functions need a proof for the owner itself. A timelock could not obtain one, and the firewall's settings, its owner included, would be locked. This concerns the firewall's owner only: the admin of its Validation Engine can be a timelock.

The owner is **not** an operator by default.

```rust
firewall.forward(
    &initiator,                        // business sender for Trustline + auth
    &Symbol::new(&env, "bump"),
    &Vec::new(&env),
);
```

| Concern | Behavior |
|---------|----------|
| Generic forward | `forward(initiator, fn_name, args)` → `env.invoke_contract` |
| Target caller | Target sees this firewall as the invoking contract |
| Trustline sender | `initiator` (explicit, like `pay_native(sender, …)`) |
| Operator gate | `is_operator` mapping, or `public_forward` for open access |
| Call payload | Explicit `Symbol` + `Vec<Val>` |

> Soroban has no catch-all fallback: `forward` is the idiomatic generic forwarder.

### Trustline-protected timelock

OpenZeppelin's timelock controller (`stellar-governance` 0.8) whose `schedule` needs a Trustline proof for the proposer, with a delay and a Trustline requirement per operation. See [`contracts/trustlined-timelock`](contracts/trustlined-timelock).

Make it the admin of your protected contracts and of their Validation Engine. Their admin functions then need no `require_trustline!` of their own, since a timelock or a multisig could not obtain a proof as sender. Trustline checks the **proposer** when an operation is scheduled, and the proof covers the whole `schedule` call (target, function, args, predecessor, salt, delay). Proposers must therefore be accounts that can authenticate with Trustline.

Do not give the timelock a role whose functions call `require_trustline!` themselves: they would ask for a proof for the timelock, which cannot obtain one, and could no longer be called. This is the case of the owner of a [Trustline Firewall](#trustline-firewall-access-controlled-gateway). The timelock does not administer a firewall, it **replaces** it: give it directly the role that the firewall would hold on the target (see [Immediate operations](#immediate-operations) for the operations that must act at once).

The timelock acts only where it was set up to: an operation, identified by its target contract and function name, can be scheduled only if it is configured, with a delay (in ledgers) and a Trustline requirement. Operations on the timelock itself are always possible.

| Operation | Delay | Trustline proof to schedule |
|---|---|---|
| Configured (`set_operation_config`) | its own delay, at least `get_min_delay()` | as configured |
| Configured with a zero delay, with `get_min_delay()` zero | none: `execute_now` runs it at once (see [Immediate operations](#immediate-operations)) | as configured |
| On the timelock itself (roles, delays, configuration) | at least `get_default_delay()`, and at least the current delay of the operation being reconfigured (of the escape delay, for `set_escape_delay`) | required, not configurable |
| Any of the above, scheduled with at least `get_escape_delay()` | as above | **not required** (escape hatch, see below) |
| Not configured | **refused** (`#5008`), even on the escape delay | — |
| `cancel` (proposers, cancellers), `execute` (executors, or anyone if there are none) | — | never |

The default delay is at least 1 day (17,280 ledgers), at deployment and afterwards, so that cancellers always have the time to veto a change of the timelock's roles, delays or allowed operations. Otherwise one operation could set it to zero, and the next ones would act at once.

A ready operation must be executed within the grace period, `get_grace_period()` (recommended: 30 days, about 518,400 ledgers; at least 7 days, 120,960 ledgers), or it expires: it is then as if it had never been scheduled, and it can be scheduled again with its full delay. A forgotten operation can therefore not be executed months later. The expiration is set when the operation is scheduled (`get_expiration(id)`): changing the grace period (`set_grace_period`) neither revives an expired operation nor shortens a scheduled one. An operation that waits for another one (`predecessor`) can be executed only if that one was.

The allowed operations are passed to the constructor. After that, they change only through the timelock: allowing one takes the default delay, changing or removing one at least its current delay (`clear_operation_config` removes it).

Recommended configuration for a Validation Engine whose admin is the timelock. The engine's own `pause` stays outside the timelock and outside Trustline, held by its pausers so that it can act at once. List every function you may need, including the ones meant for repairs: allowing one later through the escape hatch adds the escape delay to the repair.

| Engine operation | Delay | Trustline |
|---|---|---|
| `upgrade`, `set_validation_configuration`, `update_validation_registry`, `set_auditor`, `begin_admin_transfer`, `change_admin_transfer_delay` | long (e.g. the default delay) | yes |
| `grant_pauser`, `rollback_admin_transfer_delay` | the default delay | yes |
| `revoke_pauser` | the default delay | **no**: it must be possible while the engine is paused (see [Incident response](#incident-response)) |
| `accept_admin_transfer` | the default delay | **no**: it only completes a transfer the current admin started |
| `cancel_admin_transfer` | short, below the engine's admin transfer delay (3 days initially), or it comes too late | **no**: it only drops a pending transfer, and must be possible while the engine is paused, as accepting the transfer is |
| `unpause` | short | **no**: while the engine is paused it rejects every proof, so resuming must not need one |

Constructor: `(min_delay, default_delay, escape_delay, grace_period, proposers, executors, cancellers, configs, validation_engine_wasm_hash, validation_engine, validation_engine_owner)`, delays in ledgers (about 5 seconds each: 48 hours ≈ 34,560 ledgers, 7 days ≈ 120,960 ledgers, 30 days ≈ 518,400 ledgers); `min_delay ≤ default_delay ≤ escape_delay`, with a default delay of at least 1 day (17,280 ledgers). Proposers can also cancel; `cancellers` can only cancel, e.g. a multisig that can veto any operation during its delay. To share the engine of the contracts it administers, pass it as `validation_engine` and deploy the timelock from the engine's admin, together with those contracts and before the admin moves to the timelock (see [Using an existing Validation Engine instance](#using-an-existing-validation-engine-instance)).

The timelock is its own admin, for good. Its settings (`set_operation_config`, `clear_operation_config`, `set_default_delay`, `set_escape_delay`, `set_grace_period`, `update_delay`) need its own authorization, so only a ready operation can change them. Its admin cannot be transferred, renounced or replaced per role (`transfer_admin_role`, `renounce_admin` and `set_role_admin` fail with `#5006`), so roles too change only through scheduled operations (`grant_role`, `revoke_role`). Otherwise one operation on the default delay could hand the admin to an outside account, which could then change roles at once, for example remove every canceller.

Soroban does not let a contract call itself. An operation on the timelock itself is therefore scheduled as usual, and once ready it is executed by calling the function directly (`set_operation_config`, `grant_role`, …) with the timelock's authorization, as in OpenZeppelin's `timelock-controller` example. The timelock's `__check_auth` accepts the call only if the matching operation is ready, and marks it as done.

#### Immediate operations

`execute_now(target, function, args, proposer)` runs an operation configured with a zero delay right away, in one call, without scheduling it, and returns the call's return value: the same as scheduling it with a zero delay and executing it at once. It needs `get_min_delay()` to be zero and the operation to be configured with a zero delay; the caller must be a proposer, and an executor if executors are set, with a Trustline proof if the operation requires one. Operations on the timelock itself are always scheduled (`#5007` otherwise). Cancellers cannot veto an immediate operation: configure a zero delay only for operations that must act at once.

The timelock can then stand in front of every role of a protected contract, as a [Trustline Firewall](#trustline-firewall-access-controlled-gateway) does, one timelock per role: on a vault, for example, a real delay for the owner's operations, and zero delays for the allocator's reallocations and the sentinel's emergency operations. The target sees the timelock as its direct caller, so its `require_auth` on the role passes, as with a firewall. Unlike a firewall, which forwards any function of its target, the timelock calls only the functions allowed for the role; and unlike a firewall's operators, the proposers and executors of a role change only through scheduled operations, under the cancellers' veto.

#### Escape hatch

The timelock relies on a Validation Engine, often the very one it administers. If that engine cannot validate proofs (it stays paused, its registry no longer trusts the oracle, a proposer can no longer authenticate), operations that need a proof could not be scheduled, including the ones that would repair it. A proposer can therefore schedule any allowed operation, or any operation on the timelock itself (allowing another one, for example), without a proof with a delay of at least `get_escape_delay()` (recommended: 7 days, about 120,960 ledgers). Cancellers can veto it like any other operation, and a delay configured above the escape delay still applies. Changing the escape delay (`set_escape_delay`) needs at least the current escape delay; the default delay cannot exceed it.

#### Registering the timelock with Trustline

The timelock is a protected contract like any other: its `schedule` and `execute_now` ask Trustline for a proof for the proposer. Register it on [onboarding.trustline.id](https://onboarding.trustline.id), which does this for you if you wish: its contract id on your network, the Validation Engine it was deployed with (`validation_engine()`), and a policy for the functions `schedule` and `execute_now` (value 0), e.g. "the proposer is a known member of the team". The proof covers the whole call, so the policy sees the target, the function and its arguments. Until it is registered, Trustline refuses every proof for it: only operations configured without a proof, and the escape hatch, can be scheduled.

#### Incident response

- **A pauser keeps the engine paused.** `pause` is immediate and a compromised pauser can pause again after every `unpause`. While the engine is paused it rejects every proof, which is why `revoke_pauser` and `unpause` are configured without one: schedule `revoke_pauser(<pauser>)`, then `unpause(<paused_at>)` with the `revoke_pauser` operation as `predecessor`, so that the engine resumes only once the pauser is gone. `grant_pauser` waits until the engine runs again.
- **Several operations resume the engine.** `unpause` takes the timestamp of the pause it lifts (the engine's `paused_at()`), so a second one scheduled during the same incident cannot lift a later pause. Cancel it anyway once the engine runs again, as any operation that is no longer needed.
- **The registry changes.** Every engine of the network reads `is_oracle` from the Trustline registry: a new oracle is public on the registry's timelock for its whole delay (at least 48 hours) before it can publish. Watch the registry's and its timelock's events; if a change is not acceptable, pause your engine (your pausers act at once), then move it to another registry (`update_validation_registry`, through the escape hatch if the engine can no longer validate proofs).
- **The engine cannot validate proofs** (lost oracle, proposer locked out): use the escape hatch.

## Build

```sh
cargo test --workspace
stellar contract build
```

Requires the [Stellar CLI](https://developers.stellar.org/docs/tools/cli).

This repo is **self-contained**: runtime dependencies are `soroban-sdk` and the local `trustline-sdk` crate only, plus the OpenZeppelin `stellar-access` / `stellar-governance` / `stellar-macros` 0.8 crates for the timelock. Example contracts (`payment-forwarder`, `trustline-firewall`, `trustlined-timelock`) are templates: each deploys its own Validation Engine from the published WASM hash, or reuses an existing one. End-to-end tests (oracle `add_tx` → guarded invoke) live in that repo.

## Publishing

This repository publishes the **`trustline-sdk`** crate to [crates.io](https://crates.io/crates/trustline-sdk). Example contracts (`payment-forwarder`, `trustline-firewall`, …) are **not** published — copy or fork them as templates.

Release history: [CHANGELOG.md](CHANGELOG.md).

## Related repositories

| Repo | Role |
|------|------|
| [stellar-sdk](https://github.com/TrustLine-id/stellar-sdk) | Repo: `trustline-sdk` crate + example contracts |
| [stellar-validation-engine](https://github.com/TrustLine-id/stellar-validation-engine) | On-chain VE, registry, sanctions |
| [stellar-demo-app](https://github.com/TrustLine-id/stellar-demo-app) | React demo (no Rust dependency) |

## Security Considerations

- Bind your contract to its Validation Engine in your `__constructor` with `init_validation_engine`: a new engine from the published WASM hash, or an existing one, checked and authorized by its admin
- Always `require_auth` on the business `sender` before calling Trustline helpers
- Include recipients / tokens in `require_trustline_addrs!` when they matter to policy or sanctions
- Keep `data` canonical and stable for a given protected method — it is part of the intent id
- Prefer upgrading the **VE instance** over forking logic into the SDK
- For `TrustlineFirewall`: set the firewall as the target's admin/owner; never leave a backdoor admin on the target that bypasses the firewall

## License

Copyright (c) 2026 [Trustline Digital Asset Ltd.](https://www.trustline.id). All rights reserved. MIT — see [LICENSE](LICENSE).

## Links

- **Homepage:** https://www.trustline.id
- **Repository:** https://github.com/TrustLine-id/stellar-sdk
- **Issues:** https://github.com/TrustLine-id/stellar-sdk/issues
- **Validation Engine:** https://github.com/TrustLine-id/stellar-validation-engine

## Support

Not sure how to get started? Contact us at contact@trustline.id
