#![no_std]

//! Payment Forwarder example.
//!
//! Guards native / SEP-41 transfers with Trustline `require_trustline_addrs!`.

use soroban_sdk::{contract, contractimpl, token, Address, BytesN, Env};
use trustline_sdk::{
    init_validation_engine, require_trustline_addrs, validation_engine as read_validation_engine,
};

#[contract]
pub struct PaymentForwarder;

#[contractimpl]
impl PaymentForwarder {
    /// * `validation_engine_wasm_hash` - Validation Engine WASM hash (used if `validation_engine` is
    ///   `None` to deploy a new engine).
    /// * `validation_engine` - Existing Validation Engine; if `Some`, used directly (deploy from its
    ///   admin).
    /// * `validation_engine_owner` - Admin of the Validation Engine if a new one is deployed.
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

    pub fn validation_engine(env: Env) -> Address {
        read_validation_engine(&env)
    }

    /// Pay via a Stellar Asset Contract (typically the native XLM SAC).
    ///
    /// Intent `data` binds `native_token` into the proof (native amount is an
    /// explicit argument, not ambient call value).
    pub fn pay_native(
        env: Env,
        sender: Address,
        native_token: Address,
        destination: Address,
        amount: i128,
    ) {
        sender.require_auth();
        assert!(amount > 0, "Invalid amount");

        require_trustline_addrs!(
            env,
            sender,
            amount,
            "pay_native"(native_token, destination, amount),
            [destination, native_token],
        );

        token::Client::new(&env, &native_token).transfer(&sender, &destination, &amount);
    }

    /// Pay SEP-41 tokens.
    pub fn pay_tokens(
        env: Env,
        sender: Address,
        destination: Address,
        token: Address,
        amount: i128,
    ) {
        sender.require_auth();
        assert!(amount > 0, "Invalid amount");

        require_trustline_addrs!(
            env,
            sender,
            0,
            "pay_tokens"(destination, token, amount),
            [destination, token],
        );

        token::Client::new(&env, &token).transfer(&sender, &destination, &amount);
    }
}

#[cfg(test)]
mod test;
