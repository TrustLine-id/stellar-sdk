#![cfg(test)]

//! Integration tests for `require_trustline!` / `check_trustline_status` wiring.
//!
//! Integrators pass an existing Validation Engine instance via
//! `set_validation_engine` (see `uses_provided_validation_engine_directly`).

extern crate std;

use mock_validation_engine::{MockValidationEngine, MockValidationEngineClient};
use protected_counter::ProtectedCounter;
use soroban_sdk::{
    contract, contractimpl, testutils::Address as _, vec, Address, Bytes, BytesN, Env, Vec,
};
use soroban_sdk::{testutils::Events as _, Event as _};
use trustline_sdk::{
    deploy_validation_engine, encode_intent, require_trustline, require_trustline_addrs,
    require_trustline_adv, set_validation_engine, validation_engine, TrustlineError,
    ValidationEngineAdopted, ValidationEngineClient, ValidationEngineDeployed, ValidationMode,
};

use super::TestTrustlinedClient;
use super::TestTrustlinedClientClient;

fn deploy_mock_ve(env: &Env, should_pass: bool) -> Address {
    env.register(MockValidationEngine, (should_pass,))
}

fn deploy_client(env: &Env, validation_engine: &Address) -> TestTrustlinedClientClient<'static> {
    let owner = Address::generate(env);
    let id = env.register(
        TestTrustlinedClient,
        (None::<BytesN<32>>, Some(validation_engine.clone()), owner),
    );
    TestTrustlinedClientClient::new(env, &id)
}

#[test]
fn uses_provided_validation_engine_directly() {
    let env = Env::default();
    env.mock_all_auths();

    let sender = Address::generate(&env);
    let target = Address::generate(&env);
    let mock_id = deploy_mock_ve(&env, true);
    let client = deploy_client(&env, &mock_id);

    assert_eq!(client.validation_engine(), mock_id);
    client.guarded_no_args(&sender);
    client.guarded_with_address(&sender, &target);
}

#[test]
#[should_panic(expected = "Not compliant")]
fn guarded_fails_when_engine_rejects() {
    let env = Env::default();
    env.mock_all_auths();

    let sender = Address::generate(&env);
    let mock_id = deploy_mock_ve(&env, true);
    let client = deploy_client(&env, &mock_id);

    MockValidationEngineClient::new(&env, &mock_id).set_should_pass(&false);
    client.guarded_no_args(&sender);
}

#[test]
fn check_trustline_status_reflects_engine() {
    let env = Env::default();
    env.mock_all_auths();

    let sender = Address::generate(&env);
    let mock_id = deploy_mock_ve(&env, true);
    let client = deploy_client(&env, &mock_id);
    let mock = MockValidationEngineClient::new(&env, &mock_id);

    assert!(client.can_pass_no_args(&sender));

    mock.set_should_pass(&false);
    assert!(!client.can_pass_no_args(&sender));
}

/// The error of a call that fails, as the host reports it; `None` if the call goes through.
fn failure(call: impl FnOnce()) -> Option<std::string::String> {
    let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)).err()?;
    Some(
        payload
            .downcast_ref::<std::string::String>()
            .cloned()
            .unwrap_or_default(),
    )
}

/// Checks that the call fails with this numbered error: a panic message would be lost in WASM.
fn assert_fails_with(error: TrustlineError, call: impl FnOnce()) {
    let failure = failure(call).expect("the call went through");
    let code = std::format!("Error(Contract, #{})", error as u32);
    assert!(failure.contains(&code), "{code} expected, got: {failure}");
}

#[test]
fn binding_needs_a_validation_engine() {
    let env = Env::default();
    env.mock_all_auths();
    let deploy = |engine: &Address| {
        env.register(
            TestTrustlinedClient,
            (
                None::<BytesN<32>>,
                Some(engine.clone()),
                Address::generate(&env),
            ),
        );
    };

    // Another contract, a missing contract, an account
    for not_an_engine in [
        env.register(ProtectedCounter, (&Address::generate(&env),)),
        Address::generate(&env),
        Address::from_str(
            &env,
            "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF",
        ),
    ] {
        assert_fails_with(TrustlineError::InvalidValidationEngine, || {
            deploy(&not_an_engine)
        });
    }
    deploy(&deploy_mock_ve(&env, true));
}

#[test]
fn binding_needs_the_engine_admins_authorization() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let engine = deploy_mock_ve(&env, true);
    MockValidationEngineClient::new(&env, &engine).set_admin(&admin);

    // The engine's admin signs the deployment
    let client = deploy_client(&env, &engine);
    assert_eq!(env.auths()[0].0, admin);
    assert_eq!(client.validation_engine(), engine);

    // Without its signature, adopting it is refused; with it, accepted
    for (signed, accepted) in [(false, false), (true, true)] {
        let unbound = env.register(RecordingEngine, ());
        if signed {
            env.mock_all_auths();
        } else {
            env.set_auths(&[]);
        }
        let adopted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            env.as_contract(&unbound, || set_validation_engine(&env, &engine))
        }));
        assert_eq!(adopted.is_ok(), accepted);
    }
}

/// The Validation Engine published on mainnet (WASM hash
/// e7b1c3c2c3c1d131385f45b6bc01b591f43db6dd9121a69794cc5993e84069c1), whose constructor
/// `deploy_validation_engine` calls.
const VALIDATION_ENGINE_WASM: &[u8] = include_bytes!("../../../testdata/trustline_oracle_ve.wasm");

#[test]
fn deploys_its_own_validation_engine() {
    let env = Env::default();
    env.mock_all_auths();
    let wasm_hash = env
        .deployer()
        .upload_contract_wasm(Bytes::from_slice(&env, VALIDATION_ENGINE_WASM));
    let owner = Address::generate(&env);
    let id = env.register(
        TestTrustlinedClient,
        (Some(wasm_hash.clone()), None::<Address>, owner.clone()),
    );
    let events = env.events().all().filter_by_contract(&id);

    // Deployed from the contract's own address: nobody signs
    assert!(env.auths().is_empty());
    let engine = TestTrustlinedClientClient::new(&env, &id).validation_engine();
    let expected = env.as_contract(&id, || {
        env.deployer()
            .with_current_contract(BytesN::from_array(&env, &[0; 32]))
            .deployed_address()
    });
    assert_eq!(engine, expected);
    assert_eq!(ValidationEngineClient::new(&env, &engine).admin(), owner);

    let deployed = ValidationEngineDeployed {
        client: id.clone(),
        engine,
        wasm_hash,
        initial_owner: owner,
    };
    assert!(events.events().contains(&deployed.to_xdr(&env, &id)));
}

#[test]
fn an_engine_passed_in_takes_precedence_over_the_wasm_hash() {
    let env = Env::default();
    env.mock_all_auths();
    let wasm_hash = env
        .deployer()
        .upload_contract_wasm(Bytes::from_slice(&env, VALIDATION_ENGINE_WASM));
    let engine = deploy_mock_ve(&env, true);
    let id = env.register(
        TestTrustlinedClient,
        (
            Some(wasm_hash),
            Some(engine.clone()),
            Address::generate(&env),
        ),
    );
    let events = env.events().all().filter_by_contract(&id);
    assert_eq!(
        TestTrustlinedClientClient::new(&env, &id).validation_engine(),
        engine
    );

    let adopted = ValidationEngineAdopted {
        client: id.clone(),
        engine,
    };
    assert!(events.events().contains(&adopted.to_xdr(&env, &id)));
}

#[test]
fn a_contract_gets_one_engine_once() {
    // Each attempt in its own environment: a failed call leaves the test host unusable
    type Call = fn(&Env, &Address, &Address, &BytesN<32>);
    let in_new_env = |call: Call| {
        let env = Env::default();
        env.mock_all_auths();
        let engine = deploy_mock_ve(&env, true);
        let client = deploy_client(&env, &engine).address;
        let wasm_hash = env
            .deployer()
            .upload_contract_wasm(Bytes::from_slice(&env, VALIDATION_ENGINE_WASM));
        move || call(&env, &client, &engine, &wasm_hash)
    };

    // Neither a WASM hash nor an engine
    assert_fails_with(
        TrustlineError::InvalidValidationEngine,
        in_new_env(|env, _, _, _| {
            env.register(
                TestTrustlinedClient,
                (None::<BytesN<32>>, None::<Address>, Address::generate(env)),
            );
        }),
    );
    // Already bound: neither adopted nor deployed again
    assert_fails_with(
        TrustlineError::AlreadyInitialized,
        in_new_env(|env, client, engine, _| {
            env.as_contract(client, || set_validation_engine(env, engine))
        }),
    );
    assert_fails_with(
        TrustlineError::AlreadyInitialized,
        in_new_env(|env, client, _, wasm_hash| {
            env.as_contract(client, || {
                deploy_validation_engine(env, wasm_hash, &Address::generate(env));
            })
        }),
    );
    // Not bound: no engine to ask
    assert_fails_with(
        TrustlineError::ValidationEngineNotSet,
        in_new_env(|env, _, _, _| {
            let unbound = env.register(RecordingEngine, ());
            env.as_contract(&unbound, || {
                validation_engine(env);
            })
        }),
    );
    // The same calls on an unbound contract go through
    let adopt = in_new_env(|env, _, engine, _| {
        let unbound = env.register(RecordingEngine, ());
        env.as_contract(&unbound, || set_validation_engine(env, engine))
    });
    assert_eq!(failure(adopt), None);
    let deploy = in_new_env(|env, _, _, wasm_hash| {
        let unbound = env.register(RecordingEngine, ());
        env.as_contract(&unbound, || {
            deploy_validation_engine(env, wasm_hash, &Address::generate(env));
        })
    });
    assert_eq!(failure(deploy), None);
}

/// Engine that keeps the last request: `(protocol, sender, value, data, addresses)`.
#[contract]
struct RecordingEngine;

#[contractimpl]
impl RecordingEngine {
    pub fn admin(env: Env) -> Address {
        env.current_contract_address()
    }

    pub fn trustline_oracle_enabled(_env: Env) -> bool {
        true
    }

    pub fn require_trustline(
        env: Env,
        protocol: Address,
        sender: Address,
        value: i128,
        data: Bytes,
    ) {
        let addresses = Vec::new(&env);
        Self::require_trustline_addrs(env, protocol, sender, value, data, addresses);
    }

    pub fn require_trustline_addrs(
        env: Env,
        protocol: Address,
        sender: Address,
        value: i128,
        data: Bytes,
        addresses: Vec<Address>,
    ) {
        let request = (protocol, sender, value, data, addresses);
        env.storage().instance().set(&0, &request);
    }

    pub fn require_trustline_adv(
        env: Env,
        protocol: Address,
        _mode: ValidationMode,
        sender: Address,
        value: i128,
        data: Bytes,
        addresses: Vec<Address>,
    ) {
        Self::require_trustline_addrs(env, protocol, sender, value, data, addresses);
    }

    pub fn last(env: Env) -> (Address, Address, i128, Bytes, Vec<Address>) {
        env.storage().instance().get(&0).unwrap()
    }
}

/// Every macro, and every number of arguments the macros encode differently.
#[contract]
struct Guarded;

#[contractimpl]
impl Guarded {
    pub fn __constructor(env: Env, validation_engine: Address) {
        set_validation_engine(&env, &validation_engine);
    }

    pub fn none(env: Env, sender: Address) {
        require_trustline!(env, sender, 1, "none"());
    }

    pub fn one(env: Env, sender: Address, to: Address) {
        require_trustline!(env, sender, 2, "one"(to));
    }

    pub fn two(env: Env, sender: Address, to: Address, amount: i128) {
        require_trustline!(env, sender, amount, "two"(to, amount));
    }

    pub fn addrs(env: Env, sender: Address, to: Address, amount: i128) {
        require_trustline_addrs!(env, sender, amount, "addrs"(to, amount), [to]);
    }

    pub fn adv(env: Env, sender: Address, to: Address, amount: i128) {
        let mode = ValidationMode::Dapp;
        require_trustline_adv!(env, mode, sender, amount, "adv"(to, amount), [to]);
    }
}

#[test]
fn the_engine_receives_the_whole_call() {
    let env = Env::default();
    env.mock_all_auths();
    let engine = RecordingEngineClient::new(&env, &env.register(RecordingEngine, ()));
    let client = GuardedClient::new(&env, &env.register(Guarded, (&engine.address,)));
    let (sender, to) = (Address::generate(&env), Address::generate(&env));
    let assert_received = |value: i128, data: Bytes, addresses: Vec<Address>| {
        let expected = (
            client.address.clone(),
            sender.clone(),
            value,
            data,
            addresses,
        );
        assert_eq!(engine.last(), expected);
    };

    client.none(&sender);
    assert_received(1, Bytes::from_slice(&env, b"none"), vec![&env]);
    client.one(&sender, &to);
    assert_received(2, encode_intent(&env, "one", to.clone()), vec![&env]);
    client.two(&sender, &to, &3);
    assert_received(
        3,
        encode_intent(&env, "two", (to.clone(), 3i128)),
        vec![&env],
    );
    client.addrs(&sender, &to, &4);
    assert_received(
        4,
        encode_intent(&env, "addrs", (to.clone(), 4i128)),
        vec![&env, to.clone()],
    );
    client.adv(&sender, &to, &5);
    assert_received(
        5,
        encode_intent(&env, "adv", (to.clone(), 5i128)),
        vec![&env, to.clone()],
    );
}
