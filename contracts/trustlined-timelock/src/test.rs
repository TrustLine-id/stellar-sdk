extern crate std;

use mock_validation_engine::{MockValidationEngine, MockValidationEngineClient};
use soroban_sdk::{
    auth::{Context, ContractContext},
    contract, contractimpl, contracttype,
    testutils::{Address as _, BytesN as _, Ledger},
    vec, Address, BytesN, Env, Error, IntoVal, Symbol, Val, Vec,
};
use stellar_governance::timelock::{OperationState, TimelockError};

use crate::{
    OperationConfig, OperationMeta, OperationRequirements, TrustlinedTimelock,
    TrustlinedTimelockClient, TrustlinedTimelockError,
};

const MIN: u32 = 10;
const DEFAULT: u32 = 100;
const SHORT: u32 = 20;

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
    let e = Env::default();
    e.mock_all_auths();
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
            MIN,
            DEFAULT,
            vec![&e, proposer.clone()],
            vec![&e, executor.clone()],
            vec![&e, canceller.clone()],
            None::<Address>,
            configs(&e, &target_id),
            engine_id.clone(),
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

fn unpause_config(e: &Env, target: &Address) -> Vec<OperationConfig> {
    vec![
        e,
        OperationConfig {
            target: target.clone(),
            function: sym(e, "unpause"),
            delay: SHORT,
            trustline_required: false,
        },
    ]
}

fn advance(e: &Env, ledgers: u32) {
    e.ledger().with_mut(|l| l.sequence_number += ledgers);
}

#[test]
fn unconfigured_operation_needs_a_proof_and_the_default_delay() {
    let s = setup(no_configs);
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
fn operations_on_the_timelock_always_need_a_proof_and_the_default_delay() {
    let s = setup(no_configs);
    let e = &s.e;
    let (t, f, args) = (
        s.timelock.address.clone(),
        sym(e, "set_default_delay"),
        vec![e, 50u32.into_val(e)],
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
            Vec::<Address>::new(&e),
            Vec::<Address>::new(&e),
            Vec::<Address>::new(&e),
            None::<Address>,
            configs,
            engine,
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
                delay: 700,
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
            delay: 700,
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
        .schedule(&self_, &f, &lower, &zero(e), &zero(e), &700, &s.proposer);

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
    let s = setup(no_configs);
    let e = &s.e;
    let self_ = s.timelock.address.clone();
    let f = sym(e, "set_default_delay");
    let args = vec![e, 50u32.into_val(e)];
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
    let s = setup(no_configs);
    let e = &s.e;
    e.set_auths(&[]);
    assert!(s.timelock.try_set_default_delay(&50).is_err());
    assert!(s
        .timelock
        .try_set_operation_config(&s.target.address, &sym(e, "set_value"), &0, &false)
        .is_err());
    assert!(s
        .timelock
        .try_clear_operation_config(&s.target.address, &sym(e, "unpause"))
        .is_err());
    assert!(s.timelock.try_update_delay(&0, &s.proposer).is_err());
}

#[test]
fn proposers_cancel_without_trustline_and_strangers_cannot_schedule() {
    let s = setup(no_configs);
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
    let s = setup(no_configs);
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

#[test]
fn default_delay_and_floor_stay_ordered() {
    let e = Env::default();
    let engine = e.register(MockValidationEngine, (true,));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        e.register(
            TrustlinedTimelock,
            (
                DEFAULT,
                MIN,
                Vec::<Address>::new(&e),
                Vec::<Address>::new(&e),
                Vec::<Address>::new(&e),
                None::<Address>,
                Vec::<OperationConfig>::new(&e),
                engine.clone(),
            ),
        )
    }));
    assert!(result.is_err());
}
