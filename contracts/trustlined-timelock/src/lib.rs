#![no_std]

//! Trustline-protected timelock.
//!
//! OpenZeppelin's `TimelockController` for Soroban (the `timelock` module of `stellar-governance`, built
//! on its `examples/timelock-controller`, MIT) whose proposals need a Trustline proof, with a delay and a
//! Trustline requirement configured per operation (target contract + function name). Only configured
//! operations, and operations on the timelock itself, can be scheduled.
//!
//! Meant to hold the admin of Trustline-protected contracts (and of their Validation Engine), so that
//! their admin functions no longer run `require_trustline!` themselves: Trustline checks the proposer
//! when an operation is scheduled, and the proof covers the whole `schedule` call (target, function,
//! args, predecessor, salt, delay). Proposers are therefore accounts that can authenticate with
//! Trustline.
//!
//! Not meant to own a contract whose admin functions still run `require_trustline!`, such as a
//! Trustline Firewall: they would need a proof for the timelock itself, which cannot obtain one. The
//! timelock replaces the firewall, with the role it holds on the target.
//!
//! # Delays (in ledgers)
//!
//! - `get_min_delay` (OpenZeppelin) is the floor: no operation can be scheduled with a shorter delay.
//! - `get_default_delay` (at least 1 day) applies to every operation on the timelock itself, including
//!   allowing an operation. It can never be shorter, so that cancellers always have the time to veto a
//!   change of roles or delays: otherwise one operation could set it to zero, and the next ones would
//!   act at once.
//! - `set_operation_config` allows one function of one target, with a delay (at least the floor) and
//!   whether a Trustline proof is required, e.g. a short delay and no proof for `unpause` on a
//!   Validation Engine. Any other operation is refused, even on the escape delay: the timelock acts
//!   only where it was set up to.
//! - `get_escape_delay` (at least the default delay, e.g. 7 days): an operation scheduled with at least
//!   this delay needs no Trustline proof. The timelock relies on a Validation Engine it may administer
//!   itself: if that engine stays paused or cannot validate proofs, proposers can still repair it, or
//!   change anything else the timelock allows (including what it allows), on this longer delay, which
//!   cancellers can veto as usual.
//! - `execute_now` runs an operation configured with a zero delay right away, without scheduling it
//!   (when `get_min_delay` is zero too), so that the timelock can also stand in front of roles that act
//!   at once, as a Trustline firewall does.
//! - `get_grace_period` (at least 7 days, e.g. 30 days): a ready operation that is not executed within
//!   this time expires, so that a forgotten one cannot be executed much later. It is then as if it had
//!   never been scheduled. The expiration is set when the operation is scheduled: changing the grace
//!   period neither revives an expired operation nor shortens a scheduled one.
//!
//! # Safety rules
//!
//! - Operations on the timelock itself (roles, delays, configuration) need a Trustline proof (below the
//!   escape delay) and at least the default delay; they cannot be configured.
//! - Changing the configuration of an operation needs at least its current delay, so a delay can never
//!   be shortened faster than it runs; changing the escape delay needs at least the escape delay.
//! - A delay chosen for an operation always applies, even above the escape delay.
//! - `cancel` and `execute` never need a Trustline proof.
//! - The timelock is its own admin, for good. Its settings (`set_operation_config`,
//!   `clear_operation_config`, `set_default_delay`, `set_escape_delay`, `set_grace_period`,
//!   `update_delay`) need its own authorization, so only a ready operation can change them. Its admin cannot be transferred,
//!   renounced or replaced per role (`transfer_admin_role`, `renounce_admin` and `set_role_admin`
//!   fail), so roles too change only through scheduled operations.
//!
//! # Self-administration
//!
//! Soroban does not let a contract call itself, so an operation on the timelock is scheduled as usual
//! and then executed by calling the function directly (`set_operation_config`, `grant_role`, ...)
//! with the timelock's authorization: its `__check_auth` accepts the call only if the matching
//! operation is ready, marking it as done (see OpenZeppelin's `timelock-controller` example).

use soroban_sdk::{
    auth::{Context, ContractContext, CustomAccountInterface},
    contract, contracterror, contractevent, contractimpl, contracttype,
    crypto::Hash,
    panic_with_error, symbol_short, Address, BytesN, Env, IntoVal, Symbol, TryFromVal, Val, Vec,
};
use stellar_access::access_control::{
    ensure_role, get_role_member_count, grant_role_no_auth, set_admin, AccessControl,
};
use stellar_governance::timelock::{
    cancel_operation, execute_operation, get_min_delay, get_operation_ledger, get_operation_state,
    hash_operation, is_operation_pending, schedule_operation, set_execute_operation, set_min_delay,
    Operation, OperationState, Timelock, TimelockError, TimelockStorageKey,
};
use stellar_macros::only_role;
use trustline_sdk::{
    init_validation_engine, require_trustline, validation_engine as read_validation_engine,
};

const PROPOSER_ROLE: Symbol = symbol_short!("proposer");
const EXECUTOR_ROLE: Symbol = symbol_short!("executor");
const CANCELLER_ROLE: Symbol = symbol_short!("canceller");

/// Shortest default delay, in ledgers (about 1 day), at deployment and afterwards: the time cancellers
/// always have to veto an operation on the timelock itself.
pub const MIN_DEFAULT_DELAY: u32 = 17_280;

/// Shortest grace period, in ledgers (about 7 days): below, operations could expire before anyone
/// executes them, including the one that would lengthen it.
pub const MIN_GRACE_PERIOD: u32 = 120_960;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum TrustlinedTimelockError {
    /// `__check_auth` received a different number of contexts and operation metadata.
    Mismatch = 5000,
    /// The delay is shorter than the operation requires.
    DelayTooShort = 5001,
    /// Operations on the timelock itself cannot be configured.
    SelfOperationNotConfigurable = 5002,
    /// The default delay is below `MIN_DEFAULT_DELAY` or the floor, or the floor above the default delay.
    InvalidDefaultDelay = 5003,
    /// A scheduled `set_operation_config` / `clear_operation_config` does not start with a target and
    /// a function name.
    InvalidConfigArgs = 5004,
    /// The escape delay is below the default delay, or the default delay above the escape delay.
    InvalidEscapeDelay = 5005,
    /// The timelock is its own admin for good: its admin cannot be transferred, renounced or
    /// replaced per role.
    AdminLocked = 5006,
    /// The operation is not configured with a zero delay, or the floor is above zero: it must be
    /// scheduled.
    OperationNotImmediate = 5007,
    /// The operation is neither configured nor on the timelock itself: the timelock does not allow it.
    OperationNotConfigured = 5008,
    /// The grace period is below `MIN_GRACE_PERIOD`.
    InvalidGracePeriod = 5009,
}

/// Delay and Trustline requirement of one operation (target + function name), as passed to the
/// constructor.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperationConfig {
    pub target: Address,
    pub function: Symbol,
    pub delay: u32,
    pub trustline_required: bool,
}

/// What it takes to schedule an operation with a delay shorter than the escape delay (see
/// `get_escape_delay`).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperationRequirements {
    pub delay: u32,
    pub trustline_required: bool,
}

/// `predecessor` and `salt` of a scheduled operation on the timelock itself, and its executor, passed as
/// the "signature" of the timelock when one of its admin functions is called (see `__check_auth`).
#[contracttype]
#[derive(Clone, Debug, PartialEq)]
pub struct OperationMeta {
    pub predecessor: BytesN<32>,
    pub salt: BytesN<32>,
    pub executor: Option<Address>,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    DefaultDelay,
    EscapeDelay,
    GracePeriod,
    /// Last ledger at which a scheduled operation can be executed, in persistent storage as the
    /// operation itself.
    Expiration(BytesN<32>),
    /// Per-operation configuration, in instance storage (a handful of entries, kept alive with the
    /// contract).
    Config(Address, Symbol),
}

#[contractevent(topics = ["tl_lock", "op_config"], data_format = "vec")]
pub struct OperationConfigChanged {
    pub target: Address,
    pub function: Symbol,
    pub delay: u32,
    pub trustline_required: bool,
}

#[contractevent(topics = ["tl_lock", "op_clear"], data_format = "vec")]
pub struct OperationConfigCleared {
    pub target: Address,
    pub function: Symbol,
}

#[contractevent(topics = ["tl_lock", "def_delay"], data_format = "vec")]
pub struct DefaultDelayChanged {
    pub old_delay: u32,
    pub new_delay: u32,
}

#[contractevent(topics = ["tl_lock", "esc_delay"], data_format = "vec")]
pub struct EscapeDelayChanged {
    pub old_delay: u32,
    pub new_delay: u32,
}

#[contractevent(topics = ["tl_lock", "grace"], data_format = "vec")]
pub struct GracePeriodChanged {
    pub old_period: u32,
    pub new_period: u32,
}

#[contractevent(topics = ["tl_lock", "exec_now"], data_format = "vec")]
pub struct CallExecutedNow {
    pub target: Address,
    pub function: Symbol,
    pub args: Vec<Val>,
}

#[contract]
pub struct TrustlinedTimelock;

#[contractimpl]
impl CustomAccountInterface for TrustlinedTimelock {
    type Error = TimelockError;
    type Signature = Vec<OperationMeta>;

    /// Accepts a call of one of the timelock's own admin functions only if the matching operation was
    /// scheduled and is ready, and marks it as done. The executor, if executors are set, must hold the
    /// role and authorize the execution.
    fn __check_auth(
        e: Env,
        _signature_payload: Hash<32>,
        context_meta: Vec<OperationMeta>,
        auth_contexts: Vec<Context>,
    ) -> Result<(), Self::Error> {
        if auth_contexts.len() != context_meta.len() {
            panic_with_error!(&e, TrustlinedTimelockError::Mismatch);
        }
        for (context, meta) in auth_contexts.iter().zip(context_meta) {
            match context {
                Context::Contract(ContractContext {
                    contract,
                    fn_name,
                    args,
                }) => {
                    if contract != e.current_contract_address() {
                        panic_with_error!(&e, TimelockError::Unauthorized)
                    }
                    if get_role_member_count(&e, &EXECUTOR_ROLE) != 0 {
                        let args_for_auth = (
                            Symbol::new(&e, "execute_op"),
                            contract.clone(),
                            fn_name.clone(),
                            args.clone(),
                            meta.predecessor.clone(),
                            meta.salt.clone(),
                        )
                            .into_val(&e);
                        let executor = meta.executor.expect("Executor must be present");
                        ensure_role(&e, &EXECUTOR_ROLE, &executor);
                        executor.require_auth_for_args(args_for_auth);
                    }
                    let op = Operation {
                        target: contract,
                        function: fn_name,
                        args,
                        predecessor: meta.predecessor,
                        salt: meta.salt,
                    };
                    drop_if_expired(&e, &hash_operation(&e, &op));
                    set_execute_operation(&e, &op);
                }
                _ => panic_with_error!(&e, TimelockError::Unauthorized),
            }
        }
        Ok(())
    }
}

#[contractimpl]
impl TrustlinedTimelock {
    /// * `min_delay` - Floor for every operation, in ledgers.
    /// * `default_delay` - Delay of operations on the timelock itself; at least `MIN_DEFAULT_DELAY` and
    ///   `min_delay` (e.g. 2 days, about 34,560 ledgers).
    /// * `escape_delay` - From this delay on, scheduling needs no Trustline proof; at least
    ///   `default_delay` (e.g. 7 days, about 120,960 ledgers).
    /// * `grace_period` - Time a ready operation can still be executed before it expires; at least
    ///   `MIN_GRACE_PERIOD` (e.g. 30 days, about 518,400 ledgers).
    /// * `proposers` - Accounts allowed to schedule (and cancel); they must be able to authenticate
    ///   with Trustline.
    /// * `executors` - Accounts allowed to execute ready operations (none: anyone can).
    /// * `cancellers` - Accounts allowed to cancel only, besides the proposers: e.g. a multisig that can
    ///   veto any operation during its delay.
    /// * `configs` - The operations the timelock allows at first, each with its delay and Trustline
    ///   requirement (e.g. the admin functions of a Validation Engine, `unpause` among them).
    /// * `validation_engine_wasm_hash` - Validation Engine WASM hash (used if `validation_engine` is
    ///   `None` to deploy a new engine checking the proposals).
    /// * `validation_engine` - Existing Validation Engine checking the proposals; if `Some`, used
    ///   directly. To share the engine of the contracts the timelock administers, pass it here and
    ///   deploy the timelock from the engine's admin, before the admin moves to the timelock.
    /// * `validation_engine_owner` - Admin of the Validation Engine if a new one is deployed.
    #[allow(clippy::too_many_arguments)]
    pub fn __constructor(
        e: &Env,
        min_delay: u32,
        default_delay: u32,
        escape_delay: u32,
        grace_period: u32,
        proposers: Vec<Address>,
        executors: Vec<Address>,
        cancellers: Vec<Address>,
        configs: Vec<OperationConfig>,
        validation_engine_wasm_hash: Option<BytesN<32>>,
        validation_engine: Option<Address>,
        validation_engine_owner: Address,
    ) {
        // The timelock administers itself, for good (see `AccessControl` below)
        let admin_addr = e.current_contract_address();
        set_admin(e, &admin_addr);
        for proposer in proposers.iter() {
            grant_role_no_auth(e, &proposer, &PROPOSER_ROLE, &admin_addr);
            grant_role_no_auth(e, &proposer, &CANCELLER_ROLE, &admin_addr);
        }
        for executor in executors.iter() {
            grant_role_no_auth(e, &executor, &EXECUTOR_ROLE, &admin_addr);
        }
        for canceller in cancellers.iter() {
            grant_role_no_auth(e, &canceller, &CANCELLER_ROLE, &admin_addr);
        }
        set_min_delay(e, min_delay);

        store_default_delay(e, 0, default_delay);
        if escape_delay < default_delay {
            panic_with_error!(e, TrustlinedTimelockError::InvalidEscapeDelay);
        }
        e.storage()
            .instance()
            .set(&DataKey::EscapeDelay, &escape_delay);
        EscapeDelayChanged {
            old_delay: 0,
            new_delay: escape_delay,
        }
        .publish(e);
        store_grace_period(e, 0, grace_period);
        for config in configs.iter() {
            set_config(
                e,
                &config.target,
                &config.function,
                config.delay,
                config.trustline_required,
            );
        }
        init_validation_engine(
            e,
            validation_engine_wasm_hash,
            validation_engine,
            &validation_engine_owner,
        );
        bump_instance(e);
    }

    pub fn validation_engine(e: &Env) -> Address {
        read_validation_engine(e)
    }

    /// Delay of operations on the timelock itself.
    pub fn get_default_delay(e: &Env) -> u32 {
        default_delay(e)
    }

    /// Delay from which an operation can be scheduled without a Trustline proof.
    pub fn get_escape_delay(e: &Env) -> u32 {
        escape_delay(e)
    }

    /// Time a ready operation can still be executed before it expires, in ledgers, for the operations
    /// scheduled from now on (see `get_expiration` for one already scheduled).
    pub fn get_grace_period(e: &Env) -> u32 {
        grace_period(e)
    }

    /// Last ledger at which a scheduled operation can be executed; 0 if it is not pending.
    pub fn get_expiration(e: &Env, operation_id: BytesN<32>) -> u32 {
        if is_operation_pending(e, &operation_id) && !is_expired(e, &operation_id) {
            expiration(e, &operation_id)
        } else {
            0
        }
    }

    /// Configuration of `function` on `target`, or `None` when the operation is not allowed.
    pub fn get_operation_config(
        e: &Env,
        target: Address,
        function: Symbol,
    ) -> Option<OperationRequirements> {
        e.storage()
            .instance()
            .get(&DataKey::Config(target, function))
    }

    /// Minimum delay and Trustline requirement to schedule `function(args)` on `target`, below the
    /// escape delay. With at least `max(delay, get_escape_delay())`, no Trustline proof is needed.
    /// Fails with `OperationNotConfigured` if the operation is neither configured nor on the timelock
    /// itself.
    pub fn get_operation_requirements(
        e: &Env,
        target: Address,
        function: Symbol,
        args: Vec<Val>,
    ) -> OperationRequirements {
        requirements(e, &target, &function, &args)
    }

    /// Allows `function` on `target`, or changes its delay and Trustline requirement. Only through the
    /// timelock; operations on the timelock itself cannot be configured.
    pub fn set_operation_config(
        e: &Env,
        target: Address,
        function: Symbol,
        delay: u32,
        trustline_required: bool,
    ) {
        only_self(e);
        set_config(e, &target, &function, delay, trustline_required);
        bump_instance(e);
    }

    /// Takes `function` on `target` off the allowed operations: it can no longer be scheduled. Only
    /// through the timelock.
    pub fn clear_operation_config(e: &Env, target: Address, function: Symbol) {
        only_self(e);
        e.storage()
            .instance()
            .remove(&DataKey::Config(target.clone(), function.clone()));
        OperationConfigCleared { target, function }.publish(e);
        bump_instance(e);
    }

    /// Sets the delay of operations on the timelock itself. Only through the timelock; at least
    /// `MIN_DEFAULT_DELAY` and `get_min_delay`, at most `get_escape_delay`.
    pub fn set_default_delay(e: &Env, new_delay: u32) {
        only_self(e);
        if new_delay > escape_delay(e) {
            panic_with_error!(e, TrustlinedTimelockError::InvalidEscapeDelay);
        }
        store_default_delay(e, default_delay(e), new_delay);
        bump_instance(e);
    }

    /// Sets the delay from which scheduling needs no Trustline proof. Only through the timelock, with
    /// at least the current escape delay; at least `get_default_delay`.
    pub fn set_escape_delay(e: &Env, new_delay: u32) {
        only_self(e);
        if new_delay < default_delay(e) {
            panic_with_error!(e, TrustlinedTimelockError::InvalidEscapeDelay);
        }
        EscapeDelayChanged {
            old_delay: escape_delay(e),
            new_delay,
        }
        .publish(e);
        e.storage()
            .instance()
            .set(&DataKey::EscapeDelay, &new_delay);
        bump_instance(e);
    }

    /// Sets the grace period of the operations scheduled from now on. Only through the timelock; at
    /// least `MIN_GRACE_PERIOD`.
    pub fn set_grace_period(e: &Env, new_period: u32) {
        only_self(e);
        store_grace_period(e, grace_period(e), new_period);
        bump_instance(e);
    }

    /// Runs `function(args)` on `target` right away, without scheduling it, if the operation is
    /// configured with a zero delay and `get_min_delay` is zero: the same as scheduling it with a zero
    /// delay and executing it at once, in one call. Returns the call's return value.
    ///
    /// The caller must be a proposer, and an executor if executors are set. It needs a Trustline proof
    /// if the operation requires one, as for scheduling it. Operations on the timelock itself must
    /// always be scheduled: their delay is never zero (`MIN_DEFAULT_DELAY`).
    #[only_role(proposer, "proposer")]
    pub fn execute_now(
        e: &Env,
        target: Address,
        function: Symbol,
        args: Vec<Val>,
        proposer: Address,
    ) -> Val {
        let required = requirements(e, &target, &function, &args);
        if required.delay != 0 {
            panic_with_error!(e, TrustlinedTimelockError::OperationNotImmediate);
        }
        if get_role_member_count(e, &EXECUTOR_ROLE) != 0 {
            ensure_role(e, &EXECUTOR_ROLE, &proposer);
        }
        if required.trustline_required {
            let env = e.clone();
            require_trustline!(env, proposer, 0, "execute_now"(target, function, args));
        }
        bump_instance(e);
        let result: Val = e.invoke_contract(&target, &function, args.clone());
        CallExecutedNow {
            target,
            function,
            args,
        }
        .publish(e);
        result
    }
}

#[contractimpl(contracttrait)]
impl Timelock for TrustlinedTimelock {
    /// An expired operation is `Unset`: it can no longer be executed, and the same operation can be
    /// scheduled again, with its full delay. `get_operation_ledger` still returns the ledger at which it
    /// was ready.
    fn get_operation_state(e: &Env, operation_id: BytesN<32>) -> OperationState {
        if is_expired(e, &operation_id) {
            return OperationState::Unset;
        }
        get_operation_state(e, &operation_id)
    }

    /// Also requires `delay` to cover the operation's delay, and a Trustline proof for the proposer
    /// unless the operation is configured without one or `delay` reaches the escape delay.
    #[allow(clippy::too_many_arguments)]
    #[only_role(proposer, "proposer")]
    fn schedule(
        e: &Env,
        target: Address,
        function: Symbol,
        args: Vec<Val>,
        predecessor: BytesN<32>,
        salt: BytesN<32>,
        delay: u32,
        proposer: Address,
    ) -> BytesN<32> {
        let required = requirements(e, &target, &function, &args);
        if delay < required.delay {
            panic_with_error!(e, TrustlinedTimelockError::DelayTooShort);
        }
        if required.trustline_required && delay < escape_delay(e) {
            let env = e.clone();
            require_trustline!(
                env,
                proposer,
                0,
                "schedule"(target, function, args, predecessor, salt, delay)
            );
        }
        bump_instance(e);
        let operation = Operation {
            target,
            function,
            args,
            predecessor,
            salt,
        };
        drop_if_expired(e, &hash_operation(e, &operation));
        let id = schedule_operation(e, &operation, delay);
        // Saturates, so that a huge grace period means no expiration
        let expiration = get_operation_ledger(e, &id).saturating_add(grace_period(e));
        e.storage()
            .persistent()
            .set(&DataKey::Expiration(id.clone()), &expiration);
        id
    }

    fn execute(
        e: &Env,
        target: Address,
        function: Symbol,
        args: Vec<Val>,
        predecessor: BytesN<32>,
        salt: BytesN<32>,
        executor: Option<Address>,
    ) -> Val {
        if get_role_member_count(e, &EXECUTOR_ROLE) != 0 {
            let executor = executor.expect("to be present");
            ensure_role(e, &EXECUTOR_ROLE, &executor);
            executor.require_auth();
        }
        bump_instance(e);
        let operation = Operation {
            target,
            function,
            args,
            predecessor,
            salt,
        };
        drop_if_expired(e, &hash_operation(e, &operation));
        execute_operation(e, &operation)
    }

    #[only_role(canceller, "canceller")]
    fn cancel(e: &Env, operation_id: BytesN<32>, canceller: Address) {
        drop_if_expired(e, &operation_id);
        cancel_operation(e, &operation_id);
    }

    /// Only through the timelock; the floor cannot exceed the default delay.
    fn update_delay(e: &Env, new_delay: u32, _operator: Address) {
        only_self(e);
        if new_delay > default_delay(e) {
            panic_with_error!(e, TrustlinedTimelockError::InvalidDefaultDelay);
        }
        set_min_delay(e, new_delay);
    }
}

/// Roles change through scheduled operations (`grant_role`, `revoke_role`, with the timelock's
/// authorization). The admin itself stays the timelock: otherwise one operation on the default delay
/// would hand roles, or the admin, to an account that then acts without any delay.
#[contractimpl(contracttrait)]
impl AccessControl for TrustlinedTimelock {
    fn transfer_admin_role(e: &Env, _new_admin: Address, _live_until_ledger: u32) {
        panic_with_error!(e, TrustlinedTimelockError::AdminLocked)
    }

    fn set_role_admin(e: &Env, _role: Symbol, _admin_role: Symbol) {
        panic_with_error!(e, TrustlinedTimelockError::AdminLocked)
    }

    fn renounce_admin(e: &Env) {
        panic_with_error!(e, TrustlinedTimelockError::AdminLocked)
    }
}

/// The settings need the timelock's own authorization, not the admin's: its `__check_auth` accepts
/// the call only if the matching operation is ready.
fn only_self(e: &Env) {
    e.current_contract_address().require_auth();
}

fn default_delay(e: &Env) -> u32 {
    e.storage().instance().get(&DataKey::DefaultDelay).unwrap()
}

fn escape_delay(e: &Env) -> u32 {
    e.storage().instance().get(&DataKey::EscapeDelay).unwrap()
}

fn grace_period(e: &Env) -> u32 {
    e.storage().instance().get(&DataKey::GracePeriod).unwrap()
}

fn store_default_delay(e: &Env, old_delay: u32, new_delay: u32) {
    if new_delay < MIN_DEFAULT_DELAY.max(get_min_delay(e)) {
        panic_with_error!(e, TrustlinedTimelockError::InvalidDefaultDelay);
    }
    DefaultDelayChanged {
        old_delay,
        new_delay,
    }
    .publish(e);
    e.storage()
        .instance()
        .set(&DataKey::DefaultDelay, &new_delay);
}

fn store_grace_period(e: &Env, old_period: u32, new_period: u32) {
    if new_period < MIN_GRACE_PERIOD {
        panic_with_error!(e, TrustlinedTimelockError::InvalidGracePeriod);
    }
    GracePeriodChanged {
        old_period,
        new_period,
    }
    .publish(e);
    e.storage()
        .instance()
        .set(&DataKey::GracePeriod, &new_period);
}

fn set_config(e: &Env, target: &Address, function: &Symbol, delay: u32, trustline_required: bool) {
    if *target == e.current_contract_address() {
        panic_with_error!(e, TrustlinedTimelockError::SelfOperationNotConfigurable);
    }
    e.storage().instance().set(
        &DataKey::Config(target.clone(), function.clone()),
        &OperationRequirements {
            delay,
            trustline_required,
        },
    );
    OperationConfigChanged {
        target: target.clone(),
        function: function.clone(),
        delay,
        trustline_required,
    }
    .publish(e);
}

/// Current delay of an operation; the default delay for one not allowed yet, so that allowing it is an
/// operation on the timelock like any other.
fn delay_of(e: &Env, target: &Address, function: &Symbol) -> u32 {
    e.storage()
        .instance()
        .get::<_, OperationRequirements>(&DataKey::Config(target.clone(), function.clone()))
        .map(|c| c.delay)
        .unwrap_or_else(|| default_delay(e))
}

fn requirements(
    e: &Env,
    target: &Address,
    function: &Symbol,
    args: &Vec<Val>,
) -> OperationRequirements {
    if *target == e.current_contract_address() {
        let mut delay = default_delay(e);
        // Changing the escape delay needs at least the escape delay
        if *function == Symbol::new(e, "set_escape_delay") {
            delay = delay.max(escape_delay(e));
        }
        // Reconfiguring an operation needs at least its current delay
        if *function == Symbol::new(e, "set_operation_config")
            || *function == Symbol::new(e, "clear_operation_config")
        {
            let (config_target, config_function) = config_args(e, args);
            delay = delay.max(delay_of(e, &config_target, &config_function));
        }
        return OperationRequirements {
            delay,
            trustline_required: true,
        };
    }
    match e
        .storage()
        .instance()
        .get::<_, OperationRequirements>(&DataKey::Config(target.clone(), function.clone()))
    {
        None => panic_with_error!(e, TrustlinedTimelockError::OperationNotConfigured),
        Some(config) => OperationRequirements {
            delay: config.delay.max(get_min_delay(e)),
            trustline_required: config.trustline_required,
        },
    }
}

fn config_args(e: &Env, args: &Vec<Val>) -> (Address, Symbol) {
    let target = args.get(0).and_then(|v| Address::try_from_val(e, &v).ok());
    let function = args.get(1).and_then(|v| Symbol::try_from_val(e, &v).ok());
    match (target, function) {
        (Some(target), Some(function)) => (target, function),
        _ => panic_with_error!(e, TrustlinedTimelockError::InvalidConfigArgs),
    }
}

/// Last ledger at which a scheduled operation can be executed.
fn expiration(e: &Env, operation_id: &BytesN<32>) -> u32 {
    let key = DataKey::Expiration(operation_id.clone());
    e.storage().persistent().get(&key).unwrap()
}

/// Whether an operation stayed ready for more than its grace period without being executed.
fn is_expired(e: &Env, operation_id: &BytesN<32>) -> bool {
    get_operation_state(e, operation_id) == OperationState::Ready
        && e.ledger().sequence() > expiration(e, operation_id)
}

/// Forgets an expired operation, so that it counts as never scheduled.
fn drop_if_expired(e: &Env, operation_id: &BytesN<32>) {
    if is_expired(e, operation_id) {
        e.storage()
            .persistent()
            .remove(&TimelockStorageKey::OperationLedger(operation_id.clone()));
    }
}

fn bump_instance(e: &Env) {
    let max = e.storage().max_ttl();
    let week = 120_960u32;
    e.storage()
        .instance()
        .extend_ttl(max.saturating_sub(week), max);
}

#[cfg(test)]
mod test;
