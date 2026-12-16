#![cfg(test)]

use soroban_sdk::{
    bytesn,
    testutils::{Address as _, Ledger},
    Address, Bytes, BytesN, Env,
};

use crate::{encode_call_data, encode_intent, final_tx_id, intent_id, ValidationMode};

#[test]
fn intent_id_is_deterministic() {
    let env = Env::default();
    let sender = Address::generate(&env);
    let protocol = Address::generate(&env);
    let data = Bytes::from_slice(&env, b"pay");

    let a = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 42, &data);
    let b = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 42, &data);
    assert_eq!(a, b);
}

#[test]
fn intent_id_changes_when_inputs_change() {
    let env = Env::default();
    let sender = Address::generate(&env);
    let protocol = Address::generate(&env);
    let other_protocol = Address::generate(&env);
    let data = Bytes::from_slice(&env, b"pay");
    let other_data = Bytes::from_slice(&env, b"transfer");

    let base = intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 42, &data);

    assert_ne!(
        base,
        intent_id(&env, ValidationMode::Dapp, &sender, &protocol, 43, &data)
    );
    assert_ne!(
        base,
        intent_id(
            &env,
            ValidationMode::Dapp,
            &sender,
            &protocol,
            42,
            &other_data
        )
    );
    assert_ne!(
        base,
        intent_id(
            &env,
            ValidationMode::Dapp,
            &sender,
            &other_protocol,
            42,
            &data
        )
    );
    assert_ne!(
        base,
        intent_id(
            &env,
            ValidationMode::Dapp,
            &Address::generate(&env),
            &protocol,
            42,
            &data
        )
    );
}

/// Ids computed outside this crate, with `@stellar/stellar-sdk` and the formula documented on
/// `intent_id`. The backend and the deployed engines rely on them: a change here breaks every proof.
#[test]
fn ids_match_a_fixed_vector() {
    let env = Env::default();
    let testnet = Bytes::from_slice(&env, b"Test SDF Network ; September 2015");
    env.ledger()
        .set_network_id(env.crypto().sha256(&testnet).to_array());
    let address = |strkey| Address::from_str(&env, strkey);
    let sender = address("GAAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQDZ7H");
    let protocol = address("CABAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAFNSZ");
    let destination = address("CABQGAYDAMBQGAYDAMBQGAYDAMBQGAYDAMBQGAYDAMBQGAYDAMBQGCK3");
    let amount: i128 = 10_000_000;

    let data = encode_intent(&env, "pay", (destination, amount));
    let id = intent_id(
        &env,
        ValidationMode::Dapp,
        &sender,
        &protocol,
        amount,
        &data,
    );
    assert_eq!(
        id,
        bytesn!(
            &env,
            0xa414fea716fd4a4ed91f9972826cce43ea93c17d6d34a4490deb1659bfb8a43e
        )
    );
    assert_eq!(
        final_tx_id(&env, &id, 1_700_000_000),
        bytesn!(
            &env,
            0x87b65a9a5d9dfc92fbca82c342148ba68ddfe859d0d36122ee1ccc8c6d60cf88
        )
    );
}

#[test]
fn final_tx_id_is_deterministic() {
    let env = Env::default();
    let id = BytesN::from_array(&env, &[7u8; 32]);
    let timestamp = 1_700_000_000u64;

    let a = final_tx_id(&env, &id, timestamp);
    let b = final_tx_id(&env, &id, timestamp);
    assert_eq!(a, b);
}

#[test]
fn final_tx_id_changes_when_id_or_timestamp_changes() {
    let env = Env::default();
    let id = BytesN::from_array(&env, &[7u8; 32]);
    let other_id = BytesN::from_array(&env, &[8u8; 32]);
    let timestamp = 1_700_000_000u64;

    let base = final_tx_id(&env, &id, timestamp);
    assert_ne!(base, final_tx_id(&env, &id, timestamp + 1));
    assert_ne!(base, final_tx_id(&env, &other_id, timestamp));
}

#[test]
fn encode_call_data_is_deterministic() {
    let env = Env::default();
    let args = Bytes::from_slice(&env, b"\x01\x02");

    let a = encode_call_data(&env, "pay_native", &args);
    let b = encode_call_data(&env, "pay_native", &args);
    assert_eq!(a, b);
}

#[test]
fn encode_call_data_changes_when_name_or_args_change() {
    let env = Env::default();
    let args = Bytes::from_slice(&env, b"\x01\x02");
    let other_args = Bytes::from_slice(&env, b"\x03\x04");

    let base = encode_call_data(&env, "pay_native", &args);
    assert_ne!(base, encode_call_data(&env, "pay_tokens", &args));
    assert_ne!(base, encode_call_data(&env, "pay_native", &other_args));
}

#[test]
fn encode_intent_matches_manual_xdr_tuple() {
    use soroban_sdk::xdr::ToXdr;

    let env = Env::default();
    let a = Address::generate(&env);
    let b = Address::generate(&env);
    let amount: i128 = 10_000_000;

    let via_helper = encode_intent(&env, "pay_native", (a.clone(), b.clone(), amount));
    let manual = encode_call_data(&env, "pay_native", &(a, b, amount).to_xdr(&env));
    assert_eq!(via_helper, manual);
}
