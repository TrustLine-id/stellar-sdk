extern crate std;

use mock_validation_engine::{MockValidationEngine, MockValidationEngineClient};
use soroban_sdk::{
    auth::{Context, ContractContext},
    contract, contractimpl, contracttype,
    testutils::{Address as _, BytesN as _, Events as _, Ledger, MockAuth, MockAuthInvoke},
    vec, Address, BytesN, Env, Error, Event as _, IntoVal, Symbol, Val, Vec,
};
use stellar_access::access_control::AccessControlStorageKey;
use stellar_governance::timelock::{OperationState, TimelockError};

use crate::{
    CallExecutedNow, OperationConfig, OperationMeta, OperationRequirements, TrustlinedTimelock,
    TrustlinedTimelockClient, TrustlinedTimelockError, MIN_DEFAULT_DELAY, MIN_GRACE_PERIOD,
};

const MIN: u32 = 10;
const DEFAULT: u32 = 34_560;
const SHORT: u32 = 20;
const ESCAPE: u32 = 120_960;
const GRACE: u32 = 518_400;

#[contracttype]
enum TargetKey {
    Admin,
    Paused,
    Value,
}

/// Stand-in for an administered contract (e.g. a Validation Engine) whose admin is the timelock.
#[contract]
pub struct Target;

#[contractimpl]
impl Target {
    pub fn __constructor(e: &Env, admin: Address) {
        e.storage().instance().set(&TargetKey::Admin, &admin);
        e.storage().instance().set(&TargetKey::Paused, &true);
    }

    pub fn unpause(e: &Env) {
        Self::admin(e).require_auth();
        e.storage().instance().set(&TargetKey::Paused, &false);
    }

    pub fn set_value(e: &Env, value: u32) {
        Self::admin(e).require_auth();
        e.storage().instance().set(&TargetKey::Value, &value);
    }

    pub fn paused(e: &Env) -> bool {
        e.storage().instance().get(&TargetKey::Paused).unwrap()
    }

    pub fn value(e: &Env) -> u32 {
        e.storage().instance().get(&TargetKey::Value).unwrap_or(0)
    }

    fn admin(e: &Env) -> Address {
        e.storage().instance().get(&TargetKey::Admin).unwrap()
    }
}

struct Setup {
    e: Env,
    proposer: Address,
    executor: Address,
    canceller: Address,
    engine: MockValidationEngineClient<'static>,
    target: TargetClient<'static>,
    timelock: TrustlinedTimelockClient<'static>,
}

fn sym(e: &Env, s: &str) -> Symbol {
    Symbol::new(e, s)
}

fn zero(e: &Env) -> BytesN<32> {
    BytesN::from_array(e, &[0u8; 32])
}

fn contract_error(error: TrustlinedTimelockError) -> Error {
    Error::from_contract_error(error as u32)
}

fn setup(configs: impl Fn(&Env, &Address) -> Vec<OperationConfig>) -> Setup {
    setup_with(MIN, DEFAULT, false, configs)
}

/// `open_execution`: no executors, so anyone can execute.
fn setup_with(
    min: u32,
    default: u32,
    open_execution: bool,
    configs: impl Fn(&Env, &Address) -> Vec<OperationConfig>,
) -> Setup {
    let e = Env::default();
    e.mock_all_auths();
    use_mainnet_entry_lifetime(&e);
    let proposer = Address::generate(&e);
    let executor = Address::generate(&e);
    let canceller = Address::generate(&e);
    let engine_id = e.register(MockValidationEngine, (true,));
    let timelock_id = Address::generate(&e);
    let target_id = e.register(Target, (timelock_id.clone(),));
    e.register_at(
        &timelock_id,
        TrustlinedTimelock,
        (
            min,
            default,
            ESCAPE,
            GRACE,
            vec![&e, proposer.clone()],
            if open_execution {
                Vec::new(&e)
            } else {
                vec![&e, executor.clone()]
            },
            vec![&e, canceller.clone()],
            configs(&e, &target_id),
            None::<BytesN<32>>,
            Some(engine_id.clone()),
            Address::generate(&e),
        ),
    );
    Setup {
        engine: MockValidationEngineClient::new(&e, &engine_id),
        target: TargetClient::new(&e, &target_id),
        timelock: TrustlinedTimelockClient::new(&e, &timelock_id),
        e,
        proposer,
        executor,
        canceller,
    }
}

fn no_configs(e: &Env, _target: &Address) -> Vec<OperationConfig> {
    Vec::new(e)
}

/// `set_value` is allowed with the default delay and a proof.
fn set_value_config(e: &Env, target: &Address) -> Vec<OperationConfig> {
    vec![
        e,
        OperationConfig {
            target: target.clone(),
            function: sym(e, "set_value"),
            delay: DEFAULT,
            trustline_required: true,
        },
    ]
}

fn unpause_config(e: &Env, target: &Address) -> Vec<OperationConfig> {
    vec![
        e,
        OperationConfig {
            target: target.clone(),
            function: sym(e, "set_value"),
            delay: DEFAULT,
            trustline_required: true,
        },
        OperationConfig {
            target: target.clone(),
            function: sym(e, "unpause"),
            delay: SHORT,
            trustline_required: false,
        },
    ]
}

/// Mainnet's minimum lifetime of persistent entries (about 120 days), longer than the delays and the grace period;
/// the test environment's default is much shorter.
fn use_mainnet_entry_lifetime(e: &Env) {
    e.ledger().set_min_persistent_entry_ttl(2_073_600);
}

fn advance(e: &Env, ledgers: u32) {
    e.ledger().with_mut(|l| l.sequence_number += ledgers);
}

#[test]
fn an_operation_that_is_not_configured_is_refused_even_on_the_escape_delay() {
    let s = setup(unpause_config);
    let e = &s.e;
    let (t, f) = (s.target.address.clone(), sym(e, "pause"));

    assert_eq!(
        s.timelock
            .try_get_operation_requirements(&t, &f, &Vec::new(e))
            .err(),
        Some(Ok(contract_error(
            TrustlinedTimelockError::OperationNotConfigured
        )))
    );
    for delay in [DEFAULT, ESCAPE] {
        assert_eq!(
            s.timelock
                .try_schedule(
                    &t,
                    &f,
                    &Vec::new(e),
                    &zero(e),
                    &zero(e),
                    &delay,
                    &s.proposer
                )
                .err(),
            Some(Ok(contract_error(
                TrustlinedTimelockError::OperationNotConfigured
            )))
        );
    }
}

#[test]
fn an_operation_is_allowed_and_taken_off_through_the_timelock_on_the_default_delay() {
    let s = setup(no_configs);
    let e = &s.e;
    let self_ = s.timelock.address.clone();
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "set_value"),
        vec![e, 5u32.into_val(e)],
    );
    let not_configured = Some(Ok(contract_error(
        TrustlinedTimelockError::OperationNotConfigured,
    )));
    assert_eq!(
        s.timelock
            .try_schedule(&t, &f, &args, &zero(e), &zero(e), &ESCAPE, &s.proposer)
            .err(),
        not_configured
    );

    let (allow, allow_args) = (
        sym(e, "set_operation_config"),
        vec![
            e,
            t.into_val(e),
            f.into_val(e),
            SHORT.into_val(e),
            true.into_val(e),
        ],
    );
    assert_eq!(
        s.timelock
            .get_operation_requirements(&self_, &allow, &allow_args),
        OperationRequirements {
            delay: DEFAULT,
            trustline_required: true
        }
    );
    s.timelock.schedule(
        &self_,
        &allow,
        &allow_args,
        &zero(e),
        &zero(e),
        &DEFAULT,
        &s.proposer,
    );
    advance(e, DEFAULT);
    // Executed with the timelock's authorization (see `__check_auth`); all auths are mocked here
    s.timelock.set_operation_config(&t, &f, &SHORT, &true);
    s.timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &SHORT, &s.proposer);

    // Taking it off needs its current delay (at least the default delay, as any operation on the
    // timelock)
    let (disallow, disallow_args) = (
        sym(e, "clear_operation_config"),
        vec![e, t.into_val(e), f.into_val(e)],
    );
    assert_eq!(
        s.timelock
            .get_operation_requirements(&self_, &disallow, &disallow_args)
            .delay,
        DEFAULT
    );
    s.timelock.clear_operation_config(&t, &f);
    assert_eq!(
        s.timelock
            .try_schedule(
                &t,
                &f,
                &args,
                &zero(e),
                &BytesN::random(e),
                &ESCAPE,
                &s.proposer
            )
            .err(),
        not_configured
    );
}

#[test]
fn a_configured_operation_needs_a_proof_and_its_delay() {
    let s = setup(set_value_config);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "set_value"),
        vec![e, 42u32.into_val(e)],
    );

    assert_eq!(
        s.timelock.get_operation_requirements(&t, &f, &args),
        OperationRequirements {
            delay: DEFAULT,
            trustline_required: true
        }
    );
    assert_eq!(
        s.timelock.try_schedule(
            &t,
            &f,
            &args,
            &zero(e),
            &zero(e),
            &(DEFAULT - 1),
            &s.proposer
        ),
        Err(Ok(contract_error(TrustlinedTimelockError::DelayTooShort)))
    );

    s.engine.set_should_pass(&false);
    assert!(s
        .timelock
        .try_schedule(&t, &f, &args, &zero(e), &zero(e), &DEFAULT, &s.proposer)
        .is_err());

    s.engine.set_should_pass(&true);
    s.timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &DEFAULT, &s.proposer);
    advance(e, DEFAULT);
    s.timelock
        .execute(&t, &f, &args, &zero(e), &zero(e), &Some(s.executor.clone()));
    assert_eq!(s.target.value(), 42);
}

#[test]
fn configured_operation_without_trustline_uses_its_own_delay() {
    let s = setup(unpause_config);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "unpause"),
        Vec::<Val>::new(e),
    );

    // Works while the engine rejects every proof (e.g. paused)
    s.engine.set_should_pass(&false);
    assert_eq!(
        s.timelock.get_operation_requirements(&t, &f, &args),
        OperationRequirements {
            delay: SHORT,
            trustline_required: false
        }
    );
    s.timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &SHORT, &s.proposer);
    advance(e, SHORT);
    s.timelock
        .execute(&t, &f, &args, &zero(e), &zero(e), &Some(s.executor.clone()));
    assert!(!s.target.paused());
}

#[test]
fn a_ready_operation_expires_when_it_is_not_executed_within_the_grace_period() {
    let s = setup(unpause_config);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "unpause"),
        Vec::<Val>::new(e),
    );
    let executor = Some(s.executor.clone());
    let wrong_state = Error::from_contract_error(TimelockError::InvalidOperationState as u32);
    assert_eq!(s.timelock.get_grace_period(), GRACE);

    // Expired: neither executed nor cancelled any more, as if it had never been scheduled
    let id = s
        .timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &SHORT, &s.proposer);
    assert_eq!(
        s.timelock.get_expiration(&id),
        e.ledger().sequence() + SHORT + GRACE
    );
    advance(e, SHORT + GRACE + 1);
    assert_eq!(s.timelock.get_operation_state(&id), OperationState::Unset);
    assert_eq!(s.timelock.get_expiration(&id), 0);
    assert_eq!(
        s.timelock
            .try_execute(&t, &f, &args, &zero(e), &zero(e), &executor)
            .err(),
        Some(Ok(wrong_state))
    );
    assert_eq!(
        s.timelock.try_cancel(&id, &s.proposer).err(),
        Some(Ok(wrong_state))
    );
    assert!(s.target.paused());

    // It can be scheduled again, with its delay, and executed until the end of the grace period
    assert_eq!(
        s.timelock
            .schedule(&t, &f, &args, &zero(e), &zero(e), &SHORT, &s.proposer),
        id
    );
    assert_eq!(
        s.timelock
            .try_execute(&t, &f, &args, &zero(e), &zero(e), &executor)
            .err(),
        Some(Ok(wrong_state))
    );
    advance(e, SHORT + GRACE);
    assert_eq!(s.timelock.get_operation_state(&id), OperationState::Ready);
    s.timelock
        .execute(&t, &f, &args, &zero(e), &zero(e), &executor);
    assert!(!s.target.paused());

    // An executed operation stays done
    advance(e, 2 * GRACE);
    assert_eq!(s.timelock.get_operation_state(&id), OperationState::Done);
}

#[test]
fn the_grace_period_changes_for_the_operations_scheduled_afterwards_only() {
    let s = setup(unpause_config);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "unpause"),
        Vec::<Val>::new(e),
    );
    let schedule = |n: u8| {
        let salt = BytesN::from_array(e, &[n; 32]);
        s.timelock
            .schedule(&t, &f, &args, &zero(e), &salt, &SHORT, &s.proposer)
    };
    assert_eq!(
        s.timelock.get_operation_requirements(
            &s.timelock.address,
            &sym(e, "set_grace_period"),
            &vec![e, (2 * GRACE).into_val(e)]
        ),
        OperationRequirements {
            delay: DEFAULT,
            trustline_required: true
        }
    );

    // Lengthening it does not revive an expired operation
    let expired = schedule(1);
    advance(e, SHORT + GRACE + 1);
    s.timelock.set_grace_period(&(2 * GRACE));
    assert_eq!(s.timelock.get_grace_period(), 2 * GRACE);
    assert_eq!(
        s.timelock.get_operation_state(&expired),
        OperationState::Unset
    );

    // Shortening it does not shorten an operation already scheduled
    let before = schedule(2);
    s.timelock.set_grace_period(&MIN_GRACE_PERIOD);
    let after = schedule(3);
    let ready = e.ledger().sequence() + SHORT;
    assert_eq!(s.timelock.get_expiration(&before), ready + 2 * GRACE);
    assert_eq!(s.timelock.get_expiration(&after), ready + MIN_GRACE_PERIOD);
    advance(e, SHORT + MIN_GRACE_PERIOD + 1);
    assert_eq!(
        s.timelock.get_operation_state(&before),
        OperationState::Ready
    );
    assert_eq!(
        s.timelock.get_operation_state(&after),
        OperationState::Unset
    );

    // Too short, it could block the timelock for good
    assert_eq!(
        s.timelock
            .try_set_grace_period(&(MIN_GRACE_PERIOD - 1))
            .err(),
        Some(Ok(contract_error(
            TrustlinedTimelockError::InvalidGracePeriod
        )))
    );

    // Huge, it means no expiration
    s.timelock.set_grace_period(&u32::MAX);
    let forever = schedule(4);
    assert_eq!(s.timelock.get_expiration(&forever), u32::MAX);
    advance(e, SHORT);
    assert_eq!(
        s.timelock.get_operation_state(&forever),
        OperationState::Ready
    );
}

#[test]
fn an_operation_waiting_for_an_expired_one_cannot_be_executed() {
    let s = setup(unpause_config);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "unpause"),
        Vec::<Val>::new(e),
    );
    let first = s
        .timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &SHORT, &s.proposer);
    advance(e, SHORT + GRACE + 1);
    s.timelock
        .schedule(&t, &f, &args, &first, &zero(e), &SHORT, &s.proposer);
    advance(e, SHORT);
    assert_eq!(
        s.timelock
            .try_execute(&t, &f, &args, &first, &zero(e), &Some(s.executor.clone()))
            .err(),
        Some(Ok(Error::from_contract_error(
            TimelockError::UnexecutedPredecessor as u32
        )))
    );
}

#[test]
fn configured_delay_never_goes_below_the_floor() {
    let s = setup(|e, t| {
        vec![
            e,
            OperationConfig {
                target: t.clone(),
                function: sym(e, "unpause"),
                delay: 0,
                trustline_required: false,
            },
        ]
    });
    let e = &s.e;
    assert_eq!(
        s.timelock
            .get_operation_requirements(&s.target.address, &sym(e, "unpause"), &Vec::new(e))
            .delay,
        MIN
    );
}

#[test]
fn operations_on_the_timelock_need_a_proof_and_the_default_delay() {
    let s = setup(set_value_config);
    let e = &s.e;
    let (t, f, args) = (
        s.timelock.address.clone(),
        sym(e, "set_default_delay"),
        vec![e, MIN_DEFAULT_DELAY.into_val(e)],
    );

    assert_eq!(
        s.timelock.get_operation_requirements(&t, &f, &args),
        OperationRequirements {
            delay: DEFAULT,
            trustline_required: true
        }
    );
    s.engine.set_should_pass(&false);
    assert!(s
        .timelock
        .try_schedule(&t, &f, &args, &zero(e), &zero(e), &DEFAULT, &s.proposer)
        .is_err());
    s.engine.set_should_pass(&true);
    s.timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &DEFAULT, &s.proposer);
}

#[test]
#[should_panic(expected = "Error(Contract, #5002)")]
fn the_timelock_cannot_be_configured_for_itself() {
    let e = Env::default();
    let engine = e.register(MockValidationEngine, (true,));
    let timelock = Address::generate(&e);
    let configs = vec![
        &e,
        OperationConfig {
            target: timelock.clone(),
            function: sym(&e, "grant_role"),
            delay: 0,
            trustline_required: false,
        },
    ];
    e.register_at(
        &timelock,
        TrustlinedTimelock,
        (
            MIN,
            DEFAULT,
            ESCAPE,
            GRACE,
            Vec::<Address>::new(&e),
            Vec::<Address>::new(&e),
            Vec::<Address>::new(&e),
            configs,
            None::<BytesN<32>>,
            Some(engine),
            Address::generate(&e),
        ),
    );
}

#[test]
fn reconfiguring_an_operation_needs_its_current_delay() {
    let s = setup(|e, t| {
        vec![
            e,
            OperationConfig {
                target: t.clone(),
                function: sym(e, "set_value"),
                delay: 50_000,
                trustline_required: true,
            },
        ]
    });
    let e = &s.e;
    let self_ = s.timelock.address.clone();
    let lower = vec![
        e,
        s.target.address.into_val(e),
        sym(e, "set_value").into_val(e),
        SHORT.into_val(e),
        false.into_val(e),
    ];
    let f = sym(e, "set_operation_config");

    assert_eq!(
        s.timelock.get_operation_requirements(&self_, &f, &lower),
        OperationRequirements {
            delay: 50_000,
            trustline_required: true
        }
    );
    assert_eq!(
        s.timelock.try_schedule(
            &self_,
            &f,
            &lower,
            &zero(e),
            &zero(e),
            &DEFAULT,
            &s.proposer
        ),
        Err(Ok(contract_error(TrustlinedTimelockError::DelayTooShort)))
    );
    s.timelock
        .schedule(&self_, &f, &lower, &zero(e), &zero(e), &50_000, &s.proposer);

    // Malformed arguments are refused instead of falling back to the default delay
    let garbage = vec![e, 1u32.into_val(e)];
    assert_eq!(
        s.timelock
            .try_get_operation_requirements(&self_, &f, &garbage),
        Err(Ok(contract_error(
            TrustlinedTimelockError::InvalidConfigArgs
        )))
    );
}

#[test]
fn self_administration_runs_once_the_operation_is_ready() {
    let s = setup(set_value_config);
    let e = &s.e;
    let self_ = s.timelock.address.clone();
    let f = sym(e, "set_default_delay");
    let args = vec![e, MIN_DEFAULT_DELAY.into_val(e)];
    let meta = vec![
        e,
        OperationMeta {
            predecessor: zero(e),
            salt: zero(e),
            executor: Some(s.executor.clone()),
        },
    ];
    let contexts = vec![
        e,
        Context::Contract(ContractContext {
            contract: self_.clone(),
            fn_name: f.clone(),
            args: args.clone(),
        }),
    ];

    // Not scheduled: refused
    assert!(e
        .try_invoke_contract_check_auth::<TimelockError>(
            &self_,
            &BytesN::random(e),
            meta.clone().into_val(e),
            &contexts
        )
        .is_err());

    // Expired: refused too
    s.timelock
        .schedule(&self_, &f, &args, &zero(e), &zero(e), &DEFAULT, &s.proposer);
    advance(e, DEFAULT + GRACE + 1);
    assert!(e
        .try_invoke_contract_check_auth::<TimelockError>(
            &self_,
            &BytesN::random(e),
            meta.clone().into_val(e),
            &contexts
        )
        .is_err());

    let id = s
        .timelock
        .schedule(&self_, &f, &args, &zero(e), &zero(e), &DEFAULT, &s.proposer);
    advance(e, DEFAULT);
    e.try_invoke_contract_check_auth::<TimelockError>(
        &self_,
        &BytesN::random(e),
        meta.into_val(e),
        &contexts,
    )
    .unwrap();
    assert_eq!(s.timelock.get_operation_state(&id), OperationState::Done);
}

#[test]
fn admin_functions_cannot_be_called_outside_the_timelock() {
    let s = setup(set_value_config);
    let e = &s.e;
    e.set_auths(&[]);
    assert!(s
        .timelock
        .try_set_default_delay(&MIN_DEFAULT_DELAY)
        .is_err());
    assert!(s
        .timelock
        .try_set_operation_config(&s.target.address, &sym(e, "set_value"), &0, &false)
        .is_err());
    assert!(s
        .timelock
        .try_clear_operation_config(&s.target.address, &sym(e, "unpause"))
        .is_err());
    assert!(s.timelock.try_update_delay(&0, &s.proposer).is_err());
    assert!(s.timelock.try_set_escape_delay(&ESCAPE).is_err());
    assert!(s.timelock.try_set_grace_period(&GRACE).is_err());
}

#[test]
fn proposers_cancel_without_trustline_and_strangers_cannot_schedule() {
    let s = setup(set_value_config);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "set_value"),
        vec![e, 7u32.into_val(e)],
    );
    let stranger = Address::generate(e);

    assert!(s
        .timelock
        .try_schedule(&t, &f, &args, &zero(e), &zero(e), &DEFAULT, &stranger)
        .is_err());

    let id = s
        .timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &DEFAULT, &s.proposer);
    s.engine.set_should_pass(&false);
    s.timelock.cancel(&id, &s.proposer);
    assert_eq!(s.timelock.get_operation_state(&id), OperationState::Unset);
}

#[test]
fn a_canceller_vetoes_but_cannot_schedule() {
    let s = setup(set_value_config);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "set_value"),
        vec![e, 7u32.into_val(e)],
    );

    assert!(s
        .timelock
        .try_schedule(&t, &f, &args, &zero(e), &zero(e), &DEFAULT, &s.canceller)
        .is_err());

    let id = s
        .timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &DEFAULT, &s.proposer);
    s.timelock.cancel(&id, &s.canceller);
    assert_eq!(s.timelock.get_operation_state(&id), OperationState::Unset);
}

fn deploy_with_delays(e: &Env, min: u32, default: u32, escape: u32, grace: u32) -> bool {
    let engine = e.register(MockValidationEngine, (true,));
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        e.register(
            TrustlinedTimelock,
            (
                min,
                default,
                escape,
                grace,
                Vec::<Address>::new(e),
                Vec::<Address>::new(e),
                Vec::<Address>::new(e),
                Vec::<OperationConfig>::new(e),
                None::<BytesN<32>>,
                Some(engine.clone()),
                Address::generate(e),
            ),
        )
    }))
    .is_ok()
}

#[test]
fn the_default_delay_is_at_least_one_day_and_the_floor() {
    let e = Env::default();
    assert!(!deploy_with_delays(&e, 0, 0, ESCAPE, GRACE));
    assert!(!deploy_with_delays(
        &e,
        0,
        MIN_DEFAULT_DELAY - 1,
        ESCAPE,
        GRACE
    ));
    assert!(deploy_with_delays(&e, 0, MIN_DEFAULT_DELAY, ESCAPE, GRACE));
    assert!(!deploy_with_delays(&e, DEFAULT, DEFAULT - 1, ESCAPE, GRACE));
    assert!(deploy_with_delays(&e, DEFAULT, DEFAULT, ESCAPE, GRACE));

    let s = setup(set_value_config);
    let refused = Err(Ok(contract_error(
        TrustlinedTimelockError::InvalidDefaultDelay,
    )));
    for delay in [0, MIN_DEFAULT_DELAY - 1] {
        assert_eq!(s.timelock.try_set_default_delay(&delay), refused);
    }
    s.timelock.update_delay(&DEFAULT, &s.proposer);
    assert_eq!(
        s.timelock.try_set_default_delay(&MIN_DEFAULT_DELAY),
        refused
    );
    s.timelock.update_delay(&0, &s.proposer);
    s.timelock.set_default_delay(&MIN_DEFAULT_DELAY);
    assert_eq!(s.timelock.get_default_delay(), MIN_DEFAULT_DELAY);
}

#[test]
fn the_grace_period_is_at_least_its_minimum_at_deployment() {
    let e = Env::default();
    assert!(!deploy_with_delays(
        &e,
        MIN,
        DEFAULT,
        ESCAPE,
        MIN_GRACE_PERIOD - 1
    ));
    assert!(deploy_with_delays(
        &e,
        MIN,
        DEFAULT,
        ESCAPE,
        MIN_GRACE_PERIOD
    ));
}

#[test]
fn escape_delay_stays_at_least_the_default_delay() {
    let e = Env::default();
    assert!(!deploy_with_delays(&e, MIN, DEFAULT, DEFAULT - 1, GRACE));
    assert!(deploy_with_delays(&e, MIN, DEFAULT, DEFAULT, GRACE));

    let s = setup(set_value_config);
    assert_eq!(s.timelock.get_escape_delay(), ESCAPE);
    assert_eq!(
        s.timelock.try_set_default_delay(&(ESCAPE + 1)),
        Err(Ok(contract_error(
            TrustlinedTimelockError::InvalidEscapeDelay
        )))
    );
    assert_eq!(
        s.timelock.try_set_escape_delay(&(DEFAULT - 1)),
        Err(Ok(contract_error(
            TrustlinedTimelockError::InvalidEscapeDelay
        )))
    );
    s.timelock.set_escape_delay(&DEFAULT);
    assert_eq!(s.timelock.get_escape_delay(), DEFAULT);
}

#[test]
fn the_escape_delay_schedules_without_a_proof() {
    let s = setup(set_value_config);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "set_value"),
        vec![e, 9u32.into_val(e)],
    );

    // The engine rejects every proof (e.g. paused, or its registry gone)
    s.engine.set_should_pass(&false);
    assert!(s
        .timelock
        .try_schedule(
            &t,
            &f,
            &args,
            &zero(e),
            &zero(e),
            &(ESCAPE - 1),
            &s.proposer
        )
        .is_err());
    s.timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &ESCAPE, &s.proposer);
    advance(e, ESCAPE);
    s.timelock
        .execute(&t, &f, &args, &zero(e), &zero(e), &Some(s.executor.clone()));
    assert_eq!(s.target.value(), 9);

    // Only proposers use it
    let stranger = Address::generate(e);
    assert!(s
        .timelock
        .try_schedule(
            &t,
            &f,
            &args,
            &zero(e),
            &BytesN::random(e),
            &ESCAPE,
            &stranger
        )
        .is_err());
}

#[test]
fn a_canceller_vetoes_an_escape_operation() {
    let s = setup(set_value_config);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "set_value"),
        vec![e, 9u32.into_val(e)],
    );
    s.engine.set_should_pass(&false);
    let id = s
        .timelock
        .schedule(&t, &f, &args, &zero(e), &zero(e), &ESCAPE, &s.proposer);
    s.timelock.cancel(&id, &s.canceller);
    advance(e, ESCAPE);
    assert!(s
        .timelock
        .try_execute(&t, &f, &args, &zero(e), &zero(e), &Some(s.executor.clone()))
        .is_err());
    assert_eq!(s.target.value(), 0);
}

#[test]
fn a_configured_delay_above_the_escape_delay_still_applies() {
    let s = setup(|e, t| {
        vec![
            e,
            OperationConfig {
                target: t.clone(),
                function: sym(e, "set_value"),
                delay: 2 * ESCAPE,
                trustline_required: true,
            },
        ]
    });
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "set_value"),
        vec![e, 9u32.into_val(e)],
    );
    s.engine.set_should_pass(&false);
    assert_eq!(
        s.timelock
            .try_schedule(&t, &f, &args, &zero(e), &zero(e), &ESCAPE, &s.proposer),
        Err(Ok(contract_error(TrustlinedTimelockError::DelayTooShort)))
    );
    s.timelock.schedule(
        &t,
        &f,
        &args,
        &zero(e),
        &zero(e),
        &(2 * ESCAPE),
        &s.proposer,
    );
}

#[test]
fn the_timelock_itself_can_be_changed_on_the_escape_delay() {
    let s = setup(set_value_config);
    let e = &s.e;
    let self_ = s.timelock.address.clone();
    s.engine.set_should_pass(&false);

    // E.g. replacing a proposer who lost access to Trustline
    let grant = sym(e, "grant_role");
    let args = vec![
        e,
        Address::generate(e).into_val(e),
        sym(e, "proposer").into_val(e),
        self_.into_val(e),
    ];
    s.timelock.schedule(
        &self_,
        &grant,
        &args,
        &zero(e),
        &zero(e),
        &ESCAPE,
        &s.proposer,
    );

    // Shortening the escape delay needs at least the escape delay
    let f = sym(e, "set_escape_delay");
    let shorter = vec![e, DEFAULT.into_val(e)];
    assert_eq!(
        s.timelock.get_operation_requirements(&self_, &f, &shorter),
        OperationRequirements {
            delay: ESCAPE,
            trustline_required: true
        }
    );
    s.engine.set_should_pass(&true);
    assert_eq!(
        s.timelock.try_schedule(
            &self_,
            &f,
            &shorter,
            &zero(e),
            &zero(e),
            &DEFAULT,
            &s.proposer
        ),
        Err(Ok(contract_error(TrustlinedTimelockError::DelayTooShort)))
    );
}

#[test]
fn the_settings_need_the_timelocks_own_authorization() {
    let s = setup(set_value_config);
    let e = &s.e;
    let self_ = s.timelock.address.clone();
    let t = s.target.address.clone();

    // Whatever authorizes them, it is the timelock, i.e. a ready operation (see `__check_auth`)
    s.timelock
        .set_operation_config(&t, &sym(e, "set_value"), &SHORT, &false);
    assert_eq!(e.auths()[0].0, self_);
    s.timelock.clear_operation_config(&t, &sym(e, "set_value"));
    assert_eq!(e.auths()[0].0, self_);
    s.timelock.set_default_delay(&MIN_DEFAULT_DELAY);
    assert_eq!(e.auths()[0].0, self_);
    s.timelock.set_escape_delay(&ESCAPE);
    assert_eq!(e.auths()[0].0, self_);
    s.timelock.set_grace_period(&GRACE);
    assert_eq!(e.auths()[0].0, self_);
    s.timelock.update_delay(&MIN, &s.proposer);
    assert_eq!(e.auths()[0].0, self_);

    // Even an outside account holding the admin could not change them: a transfer of the admin
    // (refused, see below) would not shorten any delay
    let outsider = Address::generate(e);
    e.as_contract(&self_, || {
        e.storage()
            .instance()
            .set(&AccessControlStorageKey::Admin, &outsider)
    });
    assert_eq!(s.timelock.get_admin(), Some(outsider.clone()));
    let f = sym(e, "set_value");
    let calls: [(&str, Vec<Val>); 5] = [
        (
            "set_operation_config",
            vec![
                e,
                t.into_val(e),
                f.into_val(e),
                MIN.into_val(e),
                false.into_val(e),
            ],
        ),
        (
            "clear_operation_config",
            vec![e, t.into_val(e), f.into_val(e)],
        ),
        ("set_default_delay", vec![e, DEFAULT.into_val(e)]),
        ("set_escape_delay", vec![e, DEFAULT.into_val(e)]),
        (
            "update_delay",
            vec![e, 0u32.into_val(e), outsider.into_val(e)],
        ),
    ];
    for (fn_name, args) in calls {
        e.mock_auths(&[MockAuth {
            address: &outsider,
            invoke: &MockAuthInvoke {
                contract: &self_,
                fn_name,
                args: args.clone(),
                sub_invokes: &[],
            },
        }]);
        assert!(
            e.try_invoke_contract::<(), Error>(&self_, &sym(e, fn_name), args)
                .is_err(),
            "{fn_name}"
        );
    }
    assert_eq!(s.timelock.get_default_delay(), MIN_DEFAULT_DELAY);
    assert_eq!(s.timelock.get_escape_delay(), ESCAPE);
}

#[test]
fn the_admin_stays_the_timelock() {
    let s = setup(set_value_config);
    let e = &s.e;
    let self_ = s.timelock.address.clone();
    let outsider = Address::generate(e);
    let locked = Err(Ok(contract_error(TrustlinedTimelockError::AdminLocked)));
    assert_eq!(s.timelock.get_admin(), Some(self_.clone()));

    // A transfer can be scheduled on the default delay, but never runs: otherwise the new admin
    // would grant roles at once
    let live_until = e.ledger().sequence() + DEFAULT + 1_000;
    let args = vec![e, outsider.into_val(e), live_until.into_val(e)];
    s.timelock.schedule(
        &self_,
        &sym(e, "transfer_admin_role"),
        &args,
        &zero(e),
        &zero(e),
        &DEFAULT,
        &s.proposer,
    );
    advance(e, DEFAULT);
    assert_eq!(
        s.timelock.try_transfer_admin_role(&outsider, &live_until),
        locked
    );

    // Nor can the admin be renounced (the timelock would freeze its roles) or replaced per role
    assert_eq!(s.timelock.try_renounce_admin(), locked);
    assert_eq!(
        s.timelock
            .try_set_role_admin(&sym(e, "proposer"), &sym(e, "canceller")),
        locked
    );
    assert_eq!(s.timelock.get_admin(), Some(self_));
    assert_eq!(s.timelock.get_role_admin(&sym(e, "proposer")), None);
}

/// `set_value` acts at once, with a proof; `unpause` at once, without one.
fn immediate_configs(e: &Env, target: &Address) -> Vec<OperationConfig> {
    vec![
        e,
        OperationConfig {
            target: target.clone(),
            function: sym(e, "set_value"),
            delay: 0,
            trustline_required: true,
        },
        OperationConfig {
            target: target.clone(),
            function: sym(e, "unpause"),
            delay: 0,
            trustline_required: false,
        },
    ]
}

#[test]
fn execute_now_runs_an_operation_configured_with_a_zero_delay_with_a_proof() {
    let s = setup_with(0, DEFAULT, true, immediate_configs);
    let e = &s.e;
    let (t, f, args) = (
        s.target.address.clone(),
        sym(e, "set_value"),
        vec![e, 42u32.into_val(e)],
    );

    s.engine.set_should_pass(&false);
    assert!(s
        .timelock
        .try_execute_now(&t, &f, &args, &s.proposer)
        .is_err());
    assert_eq!(s.target.value(), 0);

    // Only the proposer signs: the target accepts the timelock as its direct caller
    s.engine.set_should_pass(&true);
    s.timelock
        .mock_auths(&[MockAuth {
            address: &s.proposer,
            invoke: &MockAuthInvoke {
                contract: &s.timelock.address,
                fn_name: "execute_now",
                args: (t.clone(), f.clone(), args.clone(), s.proposer.clone()).into_val(e),
                sub_invokes: &[],
            },
        }])
        .execute_now(&t, &f, &args, &s.proposer);
    let executed = CallExecutedNow {
        target: t.clone(),
        function: f.clone(),
        args: args.clone(),
    };
    assert!(e
        .events()
        .all()
        .filter_by_contract(&s.timelock.address)
        .events()
        .contains(&executed.to_xdr(e, &s.timelock.address)));
    assert_eq!(s.target.value(), 42);

    // Configured without a proof
    s.engine.set_should_pass(&false);
    s.timelock
        .execute_now(&t, &sym(e, "unpause"), &Vec::new(e), &s.proposer);
    assert!(!s.target.paused());
}

fn not_immediate<T>(result: Result<T, Result<Error, soroban_sdk::InvokeError>>) -> bool {
    result.err()
        == Some(Ok(contract_error(
            TrustlinedTimelockError::OperationNotImmediate,
        )))
}

#[test]
fn execute_now_refuses_operations_that_must_be_scheduled() {
    let s = setup_with(0, DEFAULT, true, |e, t| {
        vec![
            e,
            OperationConfig {
                target: t.clone(),
                function: sym(e, "unpause"),
                delay: SHORT,
                trustline_required: false,
            },
        ]
    });
    let e = &s.e;
    let t = s.target.address.clone();

    // Configured with a delay
    assert!(not_immediate(s.timelock.try_execute_now(
        &t,
        &sym(e, "unpause"),
        &Vec::new(e),
        &s.proposer
    )));
    // Not configured
    assert_eq!(
        s.timelock
            .try_execute_now(
                &t,
                &sym(e, "set_value"),
                &vec![e, 1u32.into_val(e)],
                &s.proposer
            )
            .err(),
        Some(Ok(contract_error(
            TrustlinedTimelockError::OperationNotConfigured
        )))
    );
    // The timelock itself
    assert!(not_immediate(s.timelock.try_execute_now(
        &s.timelock.address,
        &sym(e, "set_default_delay"),
        &vec![e, MIN_DEFAULT_DELAY.into_val(e)],
        &s.proposer
    )));
}

#[test]
fn execute_now_refuses_a_zero_delay_while_the_floor_is_above_zero() {
    let s = setup_with(MIN, DEFAULT, true, immediate_configs);
    let e = &s.e;
    assert!(not_immediate(s.timelock.try_execute_now(
        &s.target.address,
        &sym(e, "unpause"),
        &Vec::new(e),
        &s.proposer
    )));
}

#[test]
fn execute_now_needs_a_proposer_who_must_also_be_an_executor_when_executors_are_set() {
    let open = setup_with(0, DEFAULT, true, immediate_configs);
    let e = &open.e;
    let (t, f) = (open.target.address.clone(), sym(e, "unpause"));
    for account in [Address::generate(e), open.canceller.clone()] {
        assert!(open
            .timelock
            .try_execute_now(&t, &f, &Vec::new(e), &account)
            .is_err());
    }
    assert!(open.target.paused());

    let closed = setup_with(0, DEFAULT, false, immediate_configs);
    let e = &closed.e;
    let t = closed.target.address.clone();
    for account in [closed.proposer.clone(), closed.executor.clone()] {
        assert!(closed
            .timelock
            .try_execute_now(&t, &f, &Vec::new(e), &account)
            .is_err());
    }
    // Through a scheduled operation in practice; all auths are mocked here
    closed.timelock.grant_role(
        &closed.proposer,
        &sym(e, "executor"),
        &closed.timelock.address,
    );
    closed
        .timelock
        .execute_now(&t, &f, &Vec::new(e), &closed.proposer);
    assert!(!closed.target.paused());
}
