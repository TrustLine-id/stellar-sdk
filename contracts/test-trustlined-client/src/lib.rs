#![no_std]

//! Test harness contract exercising Trustline SDK guard helpers.

use soroban_sdk::{contract, contractimpl, Address, Bytes, BytesN, Env};
use trustline_sdk::{
    check_trustline_status, encode_call_data, init_validation_engine, require_trustline,
    require_trustline_addrs, validation_engine as read_validation_engine,
};

#[contract]
pub struct TestTrustlinedClient;

#[contractimpl]
impl TestTrustlinedClient {
    /// Deploys a new Validation Engine from `validation_engine_wasm_hash`, or adopts
    /// `validation_engine`.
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

    /// Guard with no arguments; `sender` must authorize the call.
    pub fn guarded_no_args(env: Env, sender: Address) {
        sender.require_auth();
        require_trustline!(env, sender, 0, "guarded_no_args"());
    }

    /// Guard with an additional target address (screened via `addresses`, not intent `data`).
    pub fn guarded_with_address(env: Env, sender: Address, target: Address) {
        sender.require_auth();
        require_trustline_addrs!(env, sender, 0, "guarded_with_address"(), [target]);
    }

    /// Returns whether the call would pass validation without aborting.
    pub fn can_pass_no_args(env: Env, sender: Address) -> bool {
        let data = encode_call_data(&env, "guarded_no_args", &Bytes::new(&env));
        check_trustline_status(&env, &sender, 0, &data)
    }
}

#[cfg(test)]
mod test;
