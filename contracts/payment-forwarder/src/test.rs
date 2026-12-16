use mock_validation_engine::{MockValidationEngine, MockValidationEngineClient};
use soroban_sdk::{
    contract, contractimpl,
    testutils::{Address as _, AuthorizedFunction},
    token::{StellarAssetClient, TokenClient},
    vec, Address, Bytes, BytesN, Env, Symbol, Vec,
};
use trustline_sdk::encode_intent;

use crate::{PaymentForwarder, PaymentForwarderClient};

struct Setup {
    env: Env,
    forwarder: PaymentForwarderClient<'static>,
    token: TokenClient<'static>,
    sender: Address,
    destination: Address,
}

/// A payment forwarder using `engine`, and a sender who holds 1000 units of `token`.
fn setup(env: Env, engine: &Address) -> Setup {
    env.mock_all_auths();
    let (sender, destination) = (Address::generate(&env), Address::generate(&env));
    let token = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    StellarAssetClient::new(&env, &token).mint(&sender, &1_000);
    let owner = Address::generate(&env);
    let forwarder = env.register(
        PaymentForwarder,
        (None::<BytesN<32>>, Some(engine.clone()), owner),
    );
    Setup {
        forwarder: PaymentForwarderClient::new(&env, &forwarder),
        token: TokenClient::new(&env, &token),
        sender,
        destination,
        env,
    }
}

#[test]
fn payments_need_a_proof() {
    let env = Env::default();
    let engine = env.register(MockValidationEngine, (false,));
    let s = setup(env, &engine);
    let token = &s.token.address;

    let native = s
        .forwarder
        .try_pay_native(&s.sender, token, &s.destination, &10);
    assert!(native.is_err());
    let tokens = s
        .forwarder
        .try_pay_tokens(&s.sender, &s.destination, token, &10);
    assert!(tokens.is_err());
    assert_eq!(s.token.balance(&s.destination), 0);

    MockValidationEngineClient::new(&s.env, &engine).set_should_pass(&true);
    s.forwarder
        .pay_native(&s.sender, token, &s.destination, &10);
    s.forwarder.pay_tokens(&s.sender, &s.destination, token, &5);
    assert_eq!(s.token.balance(&s.destination), 15);
    assert_eq!(s.token.balance(&s.sender), 985);
}

#[test]
fn the_sender_signs_the_call_of_the_forwarder() {
    let env = Env::default();
    let engine = env.register(MockValidationEngine, (true,));
    let s = setup(env, &engine);
    let token = &s.token.address;
    // Not only the transfer it makes, which the token asks for anyway
    let assert_signed = |function: &str| {
        let (account, call) = s.env.auths().first().cloned().expect("nobody signed");
        let AuthorizedFunction::Contract((contract, name, _)) = call.function else {
            panic!("not a contract call");
        };
        let expected = (
            s.sender.clone(),
            s.forwarder.address.clone(),
            Symbol::new(&s.env, function),
        );
        assert_eq!((account, contract, name), expected);
    };

    s.forwarder
        .pay_native(&s.sender, token, &s.destination, &10);
    assert_signed("pay_native");
    s.forwarder
        .pay_tokens(&s.sender, &s.destination, token, &10);
    assert_signed("pay_tokens");
}

#[test]
fn zero_and_negative_amounts_are_refused() {
    let env = Env::default();
    let engine = env.register(MockValidationEngine, (true,));
    let s = setup(env, &engine);
    let token = &s.token.address;
    for amount in [0, -1] {
        let native = s
            .forwarder
            .try_pay_native(&s.sender, token, &s.destination, &amount);
        assert!(native.is_err());
        let tokens = s
            .forwarder
            .try_pay_tokens(&s.sender, &s.destination, token, &amount);
        assert!(tokens.is_err());
    }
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

    pub fn last(env: Env) -> (Address, Address, i128, Bytes, Vec<Address>) {
        env.storage().instance().get(&0).unwrap()
    }
}

#[test]
fn the_proof_covers_the_token_the_destination_and_the_amount() {
    let env = Env::default();
    let engine = env.register(RecordingEngine, ());
    let s = setup(env, &engine);
    let (env, token, to) = (&s.env, &s.token.address, &s.destination);
    let engine = RecordingEngineClient::new(env, &engine);
    let assert_received = |value: i128, data: Bytes| {
        let addresses = vec![env, to.clone(), token.clone()];
        let expected = (
            s.forwarder.address.clone(),
            s.sender.clone(),
            value,
            data,
            addresses,
        );
        assert_eq!(engine.last(), expected);
    };

    s.forwarder.pay_native(&s.sender, token, to, &10);
    let args = (token.clone(), to.clone(), 10i128);
    assert_received(10, encode_intent(env, "pay_native", args));

    s.forwarder.pay_tokens(&s.sender, to, token, &20);
    let args = (to.clone(), token.clone(), 20i128);
    assert_received(0, encode_intent(env, "pay_tokens", args));
}
