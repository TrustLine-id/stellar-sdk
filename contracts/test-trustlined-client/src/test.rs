#![cfg(test)]

//! Integration tests for `require_trustline!` / `check_trustline_status` wiring.
//!
//! Integrators pass an existing Validation Engine instance via
//! `set_validation_engine` (see `uses_provided_validation_engine_directly`).

use mock_validation_engine::{MockValidationEngine, MockValidationEngineClient};
use protected_counter::ProtectedCounter;
use soroban_sdk::{contract, contractimpl, testutils::Address as _, vec, Address, Bytes, Env, Vec};
use trustline_sdk::{
    encode_intent, require_trustline, require_trustline_addrs, require_trustline_adv,
    set_validation_engine, ValidationMode,
};

use super::TestTrustlinedClient;
use super::TestTrustlinedClientClient;

fn deploy_mock_ve(env: &Env, should_pass: bool) -> Address {
    env.register(MockValidationEngine, (should_pass,))
}

fn deploy_client(env: &Env, validation_engine: &Address) -> TestTrustlinedClientClient<'static> {
    let id = env.register(TestTrustlinedClient, (validation_engine,));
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

#[test]
#[should_panic]
fn rejects_non_validation_engine_at_runtime() {
    let env = Env::default();
    env.mock_all_auths();

    let sender = Address::generate(&env);
    let bad_id = env.register(ProtectedCounter, (&Address::generate(&env),));
    let client = deploy_client(&env, &bad_id);

    client.guarded_no_args(&sender);
}

/// Engine that keeps the last request: `(protocol, sender, value, data, addresses)`.
#[contract]
struct RecordingEngine;

#[contractimpl]
impl RecordingEngine {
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
