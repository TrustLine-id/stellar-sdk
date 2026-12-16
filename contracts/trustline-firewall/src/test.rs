use mock_validation_engine::{MockValidationEngine, MockValidationEngineClient};
use protected_counter::{ProtectedCounter, ProtectedCounterClient};
use soroban_sdk::{
    contract, contractimpl, symbol_short, testutils::Address as _, vec, Address, Bytes, BytesN,
    Env, IntoVal, Symbol, Val, Vec,
};
use trustline_sdk::encode_intent;

use crate::{TrustlineFirewall, TrustlineFirewallClient};

const BUMP: Symbol = symbol_short!("bump");

struct Setup {
    env: Env,
    engine: MockValidationEngineClient<'static>,
    /// Target of the firewall, which is its admin
    counter: ProtectedCounterClient<'static>,
    firewall: TrustlineFirewallClient<'static>,
    owner: Address,
    operator: Address,
}

/// `public_forward` is off and the engine accepts every request.
fn setup() -> Setup {
    let env = Env::default();
    let engine = env.register(MockValidationEngine, (true,));
    setup_with(env, &engine)
}

fn setup_with(env: Env, engine: &Address) -> Setup {
    env.mock_all_auths();
    let (owner, operator) = (Address::generate(&env), Address::generate(&env));
    let counter = env.register(ProtectedCounter, (&owner,));
    let firewall = env.register(
        TrustlineFirewall,
        (
            &counter,
            None::<BytesN<32>>,
            Some(engine.clone()),
            &owner,
            Some(operator.clone()),
            false,
        ),
    );
    let counter = ProtectedCounterClient::new(&env, &counter);
    counter.set_admin(&firewall);
    Setup {
        engine: MockValidationEngineClient::new(&env, engine),
        counter,
        firewall: TrustlineFirewallClient::new(&env, &firewall),
        owner,
        operator,
        env,
    }
}

/// The account whose signature the last call required, `None` if it required none.
fn signer(env: &Env) -> Option<Address> {
    env.auths().first().map(|(account, _)| account.clone())
}

#[test]
fn forward_calls_the_target_only_with_a_proof() {
    let s = setup();
    let args = Vec::<Val>::new(&s.env);

    s.engine.set_should_pass(&false);
    assert!(s.firewall.try_forward(&s.operator, &BUMP, &args).is_err());
    assert_eq!(s.counter.count(), 0);

    s.engine.set_should_pass(&true);
    s.firewall.forward(&s.operator, &BUMP, &args);
    assert_eq!(signer(&s.env), Some(s.operator));
    assert_eq!(s.counter.count(), 1);
}

#[test]
fn only_operators_forward_unless_it_is_public() {
    let s = setup();
    let args = Vec::<Val>::new(&s.env);
    let visitor = Address::generate(&s.env);
    let can_forward = |who: &Address| s.firewall.try_forward(who, &BUMP, &args).is_ok();

    assert!(can_forward(&s.operator));
    assert!(!can_forward(&visitor));
    assert!(!can_forward(&s.owner), "the owner is not an operator");

    s.firewall.set_operator(&s.operator, &false);
    assert!(!can_forward(&s.operator));

    s.firewall.set_public_forward(&true);
    assert!(can_forward(&visitor));
    assert_eq!(signer(&s.env), Some(visitor.clone()));
    s.firewall.set_public_forward(&false);
    assert!(!can_forward(&visitor));
}

#[test]
fn the_configuration_needs_the_signature_of_the_owner() {
    let s = setup();
    let (account, new_owner) = (Address::generate(&s.env), Address::generate(&s.env));

    s.firewall.set_target(&account);
    assert_eq!(signer(&s.env), Some(s.owner.clone()));
    s.firewall.set_operator(&account, &true);
    assert_eq!(signer(&s.env), Some(s.owner.clone()));
    s.firewall.set_public_forward(&true);
    assert_eq!(signer(&s.env), Some(s.owner.clone()));
    s.firewall.set_owner(&new_owner);
    assert_eq!(signer(&s.env), Some(s.owner.clone()));

    s.firewall.set_public_forward(&false);
    assert_eq!(signer(&s.env), Some(new_owner));
}

#[test]
fn the_configuration_needs_a_proof() {
    let s = setup();
    let account = Address::generate(&s.env);
    s.engine.set_should_pass(&false);

    assert!(s.firewall.try_set_target(&account).is_err());
    assert!(s.firewall.try_set_owner(&account).is_err());
    assert!(s.firewall.try_set_operator(&account, &true).is_err());
    assert!(s.firewall.try_set_public_forward(&true).is_err());

    assert_eq!(s.firewall.target(), s.counter.address);
    assert_eq!(s.firewall.owner(), s.owner);
    assert!(!s.firewall.is_operator(&account));
    assert!(!s.firewall.public_forward());
}

/// Engine that keeps the last request: `(protocol, sender, value, data)`.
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
        let request = (protocol, sender, value, data);
        env.storage().instance().set(&0, &request);
    }

    pub fn last(env: Env) -> (Address, Address, i128, Bytes) {
        env.storage().instance().get(&0).unwrap()
    }
}

#[test]
fn the_proof_covers_the_function_and_its_arguments() {
    let env = Env::default();
    let engine = env.register(RecordingEngine, ());
    let s = setup_with(env, &engine);
    let engine = RecordingEngineClient::new(&s.env, &engine);
    let account = Address::generate(&s.env);
    let assert_received = |sender: &Address, data: Bytes| {
        let expected = (s.firewall.address.clone(), sender.clone(), 0, data);
        assert_eq!(engine.last(), expected);
    };

    let function = Symbol::new(&s.env, "set_admin");
    let args: Vec<Val> = vec![&s.env, account.into_val(&s.env)];
    s.firewall.forward(&s.operator, &function, &args);
    let data = encode_intent(&s.env, "forward", (function, args));
    assert_received(&s.operator, data);

    s.firewall.set_public_forward(&true);
    let data = encode_intent(&s.env, "set_public_forward", true);
    assert_received(&s.owner, data);
    s.firewall.set_operator(&account, &true);
    let data = encode_intent(&s.env, "set_operator", (account.clone(), true));
    assert_received(&s.owner, data);
    s.firewall.set_target(&account);
    let data = encode_intent(&s.env, "set_target", account.clone());
    assert_received(&s.owner, data);
    s.firewall.set_owner(&account);
    let data = encode_intent(&s.env, "set_owner", account.clone());
    assert_received(&s.owner, data);
}

/// The Validation Engine published on mainnet (WASM hash
/// e7b1c3c2c3c1d131385f45b6bc01b591f43db6dd9121a69794cc5993e84069c1).
const VALIDATION_ENGINE_WASM: &[u8] = include_bytes!("../../../testdata/trustline_oracle_ve.wasm");

#[test]
fn deploys_its_own_engine_with_the_owner_as_admin() {
    let env = Env::default();
    env.mock_all_auths();
    let wasm_hash = env
        .deployer()
        .upload_contract_wasm(Bytes::from_slice(&env, VALIDATION_ENGINE_WASM));
    let owner = Address::generate(&env);
    let counter = env.register(ProtectedCounter, (&owner,));
    let firewall = env.register(
        TrustlineFirewall,
        (
            &counter,
            Some(wasm_hash),
            None::<Address>,
            &owner,
            None::<Address>,
            false,
        ),
    );
    let engine = TrustlineFirewallClient::new(&env, &firewall).validation_engine();
    assert_eq!(
        trustline_sdk::ValidationEngineClient::new(&env, &engine).admin(),
        owner
    );
}
