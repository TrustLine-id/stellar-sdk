//! Thin integration helpers for contracts that embed Trustline checks.
//!
//! Callers pass `sender`, `value`, and `data` explicitly (no ambient call
//! context on Soroban). The helper still:
//! - resolves `protocol` from `env.current_contract_address()`
//! - deploys ([`deploy_validation_engine`]) or adopts ([`set_validation_engine`]) the VE, through
//!   [`init_validation_engine`], then uses its address
//! - performs a single CPI into the Validation Engine

use soroban_sdk::{
    contracterror, contractevent, panic_with_error, symbol_short, xdr::ToXdr, Address, Bytes,
    BytesN, ContractExecutable, Env, Executable, Symbol, Vec,
};

use crate::client::ValidationEngineClient;
use crate::types::ValidationMode;

/// Instance storage key for the Validation Engine address.
pub const VE_KEY: Symbol = symbol_short!("VE");

/// Durations a deployed Validation Engine is created with (its constructor parameters, fixed for its
/// lifetime): how long a published proof stays usable (`auto_validity_secs`), or once its auditor
/// approved it (`manual_validity_secs`), and the clock difference it tolerates (`max_skew_secs`).
pub const DEFAULT_AUTO_VALIDITY_SECS: u64 = 1_800;
pub const DEFAULT_MANUAL_VALIDITY_SECS: u64 = 432_000;
pub const DEFAULT_MAX_SKEW_SECS: u64 = 60;

/// Salt of a deployed engine: one engine per contract, at an address derived from the contract's.
const ENGINE_SALT: [u8; 32] = [0; 32];

/// Errors of this crate, raised by the contract that uses it (`Error(Contract, #6001)`...). Numbered,
/// since a panic message is lost once the contract is compiled to WASM; from 6000, to stay apart from
/// the contract's own codes.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum TrustlineError {
    /// The address is not a Validation Engine (an account, a missing contract, another contract), or
    /// neither an engine nor a WASM hash was given.
    InvalidValidationEngine = 6001,
    /// The contract already has its Validation Engine.
    AlreadyInitialized = 6002,
    /// The contract has no Validation Engine: its constructor did not call `init_validation_engine`.
    ValidationEngineNotSet = 6003,
}

/// A new Validation Engine was deployed for `client`. Index it to find the engine of a contract.
#[contractevent]
pub struct ValidationEngineDeployed {
    #[topic]
    pub client: Address,
    #[topic]
    pub engine: Address,
    #[topic]
    pub wasm_hash: BytesN<32>,
    pub initial_owner: Address,
}

/// An existing Validation Engine was adopted by `client`.
#[contractevent]
pub struct ValidationEngineAdopted {
    #[topic]
    pub client: Address,
    #[topic]
    pub engine: Address,
}

/// Deploys or adopts the contract's Validation Engine. Call it once, from your `__constructor` (or
/// initializer): the contract is bound to its engine for good.
///
/// * `wasm_hash` - Validation Engine WASM hash (the published hash of your network), used only if
///   `engine` is `None`: see [`deploy_validation_engine`].
/// * `engine` - Optional existing Validation Engine; if `Some`, it is used directly, and its admin
///   must authorize it: see [`set_validation_engine`].
/// * `initial_owner` - Admin of a newly deployed engine. Ignored when adopting `engine`: adoption is
///   authorized by the engine's admin, never by a parameter.
///
/// Returns the engine's address.
pub fn init_validation_engine(
    env: &Env,
    wasm_hash: Option<BytesN<32>>,
    engine: Option<Address>,
    initial_owner: &Address,
) -> Address {
    if let Some(engine) = engine {
        set_validation_engine(env, &engine);
        return engine;
    }
    match wasm_hash {
        Some(wasm_hash) => deploy_validation_engine(env, &wasm_hash, initial_owner),
        None => panic_with_error!(env, TrustlineError::InvalidValidationEngine),
    }
}

/// Adopts an existing Validation Engine.
///
/// - `engine` must be a Validation Engine: the call fails with
///   [`TrustlineError::InvalidValidationEngine`] if it is an account, a missing contract or another
///   contract;
/// - the engine's admin must authorize the adoption (`admin.require_auth()`): deploy the contract from
///   the engine's admin. Once that admin is a timelock, which cannot deploy contracts, no new contract
///   can adopt the engine.
pub fn set_validation_engine(env: &Env, engine: &Address) {
    assert_not_initialized(env);
    assert_validation_engine(env, engine);
    ValidationEngineClient::new(env, engine)
        .admin()
        .require_auth();
    env.storage().instance().set(&VE_KEY, engine);

    ValidationEngineAdopted {
        client: env.current_contract_address(),
        engine: engine.clone(),
    }
    .publish(env);
}

/// Deploys a new Validation Engine from `wasm_hash`, with `initial_owner` as its admin and the
/// default durations (`DEFAULT_*_SECS`), in the same transaction as the contract. The WASM must be
/// on the network: use the published hash of the Validation Engine.
///
/// The engine's address derives from the contract's (see `ValidationEngineDeployed`).
pub fn deploy_validation_engine(
    env: &Env,
    wasm_hash: &BytesN<32>,
    initial_owner: &Address,
) -> Address {
    assert_not_initialized(env);
    let engine = env
        .deployer()
        .with_current_contract(BytesN::from_array(env, &ENGINE_SALT))
        .deploy_contract(
            ContractExecutable::Wasm(wasm_hash.clone()),
            (
                initial_owner.clone(),
                DEFAULT_AUTO_VALIDITY_SECS,
                DEFAULT_MANUAL_VALIDITY_SECS,
                DEFAULT_MAX_SKEW_SECS,
            ),
        );

    assert_validation_engine(env, &engine);
    env.storage().instance().set(&VE_KEY, &engine);

    ValidationEngineDeployed {
        client: env.current_contract_address(),
        engine: engine.clone(),
        wasm_hash: wasm_hash.clone(),
        initial_owner: initial_owner.clone(),
    }
    .publish(env);
    engine
}

/// Read the configured Validation Engine address.
pub fn validation_engine(env: &Env) -> Address {
    env.storage()
        .instance()
        .get(&VE_KEY)
        .unwrap_or_else(|| panic_with_error!(env, TrustlineError::ValidationEngineNotSet))
}

fn assert_not_initialized(env: &Env) {
    if env.storage().instance().has(&VE_KEY) {
        panic_with_error!(env, TrustlineError::AlreadyInitialized);
    }
}

/// Checks that `candidate` answers the Validation Engine's views, so that a wrong address (an account,
/// a missing contract, another contract) fails at deployment. It does not attest the engine's origin.
fn assert_validation_engine(env: &Env, candidate: &Address) {
    let engine = ValidationEngineClient::new(env, candidate);
    // Calling an account fails without returning: check that it is a contract first
    let answers = matches!(candidate.executable(), Some(Executable::Wasm(_)))
        && matches!(engine.try_trustline_oracle_enabled(), Ok(Ok(_)))
        && matches!(engine.try_admin(), Ok(Ok(_)));
    if !answers {
        panic_with_error!(env, TrustlineError::InvalidValidationEngine);
    }
}

fn protocol(env: &Env) -> Address {
    env.current_contract_address()
}

/// Enforcing call with a pre-built `data` blob — panics if not approved.
///
/// Prefer `require_trustline!` so the action name + args stay next to the check.
pub fn require_trustline_raw(env: &Env, sender: &Address, value: i128, data: &Bytes) {
    let ve = validation_engine(env);
    let client = ValidationEngineClient::new(env, &ve);
    client.require_trustline(&protocol(env), sender, &value, data);
}

/// Enforcing call with a pre-built `data` blob and an address list for sanctions / policy.
///
/// Prefer `require_trustline_addrs!` when you can name the action inline.
pub fn require_trustline_addrs_raw(
    env: &Env,
    sender: &Address,
    value: i128,
    data: &Bytes,
    addresses: &Vec<Address>,
) {
    let ve = validation_engine(env);
    let client = ValidationEngineClient::new(env, &ve);
    client.require_trustline_addrs(&protocol(env), sender, &value, data, addresses);
}

/// Advanced enforcing call with explicit [`ValidationMode`] and a pre-built `data` blob.
///
/// Prefer `require_trustline_adv!` when you can name the action inline.
pub fn require_trustline_adv_raw(
    env: &Env,
    mode: ValidationMode,
    sender: &Address,
    value: i128,
    data: &Bytes,
    addresses: &Vec<Address>,
) {
    let ve = validation_engine(env);
    let client = ValidationEngineClient::new(env, &ve);
    client.require_trustline_adv(&protocol(env), &mode, sender, &value, data, addresses);
}

/// Non-destructive status query.
pub fn check_trustline_status(env: &Env, sender: &Address, value: i128, data: &Bytes) -> bool {
    let ve = validation_engine(env);
    let client = ValidationEngineClient::new(env, &ve);
    client.check_trustline_status(&protocol(env), sender, &value, data)
}

/// Non-destructive status query with an address list.
pub fn check_status_addrs(
    env: &Env,
    sender: &Address,
    value: i128,
    data: &Bytes,
    addresses: &Vec<Address>,
) -> bool {
    let ve = validation_engine(env);
    let client = ValidationEngineClient::new(env, &ve);
    client.check_status_addrs(&protocol(env), sender, &value, data, addresses)
}

/// Build a stable `data` payload from a function name and argument bytes.
///
/// Integrators can also pass any canonical `Bytes` blob; this helper is an
/// optional convenience (there is no ambient calldata on Soroban).
pub fn encode_call_data(env: &Env, fn_name: &str, args: &Bytes) -> Bytes {
    let mut out = Bytes::new(env);
    let name = Bytes::from_slice(env, fn_name.as_bytes());
    out.append(&name);
    out.append(args);
    out
}

/// `encode_call_data(fn_name, args.to_xdr())` — preferred when args are typed values.
///
/// Prefer `require_trustline!` / `require_trustline_addrs!` / `require_trustline_adv!` so the
/// action name + args stay next to the Trustline check. The backend builds the same `data`
/// from structured `functionPrototype` + positional `args`.
pub fn encode_intent(env: &Env, fn_name: &str, args: impl ToXdr) -> Bytes {
    encode_call_data(env, fn_name, &args.to_xdr(env))
}

/// `encode_intent` + `require_trustline_raw` in one step.
///
/// ```ignore
/// require_trustline!(env, owner, 0, "set_target"(new_target));
/// require_trustline!(env, sender, 0, "noop"());
/// ```
#[macro_export]
macro_rules! require_trustline {
    (
        $env:expr,
        $sender:expr,
        $value:expr,
        $action:literal ( $($arg:ident),* $(,)? )
        $(,)?
    ) => {{
        let __trustline_data = $crate::__encode_intent_args!($env, $action; $($arg),*);
        $crate::require_trustline_raw(&$env, &$sender, $value, &__trustline_data);
    }};
}

/// `encode_intent` + `require_trustline_addrs_raw` in one step.
///
/// ```ignore
/// require_trustline_addrs!(
///     env, sender, amount,
///     "pay_native"(native_token, destination, amount),
///     [destination, native_token],
/// );
/// ```
#[macro_export]
macro_rules! require_trustline_addrs {
    (
        $env:expr,
        $sender:expr,
        $value:expr,
        $action:literal ( $($arg:ident),* $(,)? ),
        [ $($addr:ident),* $(,)? ]
        $(,)?
    ) => {{
        let __trustline_data = $crate::__encode_intent_args!($env, $action; $($arg),*);
        let __trustline_addrs = ::soroban_sdk::vec![&$env, $($addr.clone()),*];
        $crate::require_trustline_addrs_raw(
            &$env,
            &$sender,
            $value,
            &__trustline_data,
            &__trustline_addrs,
        );
    }};
}

/// `encode_intent` + `require_trustline_adv_raw` in one step.
///
/// ```ignore
/// require_trustline_adv!(
///     env, ValidationMode::Dapp, sender, amount,
///     "pay_native"(native_token, destination, amount),
///     [destination, native_token],
/// );
/// ```
#[macro_export]
macro_rules! require_trustline_adv {
    (
        $env:expr,
        $mode:expr,
        $sender:expr,
        $value:expr,
        $action:literal ( $($arg:ident),* $(,)? ),
        [ $($addr:ident),* $(,)? ]
        $(,)?
    ) => {{
        let __trustline_data = $crate::__encode_intent_args!($env, $action; $($arg),*);
        let __trustline_addrs = ::soroban_sdk::vec![&$env, $($addr.clone()),*];
        $crate::require_trustline_adv_raw(
            &$env,
            $mode,
            &$sender,
            $value,
            &__trustline_data,
            &__trustline_addrs,
        );
    }};
}

#[macro_export]
#[doc(hidden)]
macro_rules! __encode_intent_args {
    ($env:expr, $action:literal; ) => {
        $crate::encode_call_data(&$env, $action, &::soroban_sdk::Bytes::new(&$env))
    };
    ($env:expr, $action:literal; $arg:ident) => {
        $crate::encode_intent(&$env, $action, $arg.clone())
    };
    ($env:expr, $action:literal; $($arg:ident),+) => {
        $crate::encode_intent(&$env, $action, ($($arg.clone()),+))
    };
}
