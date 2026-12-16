#![no_std]

//! # Trustline Soroban SDK
//!
//! Thin integration layer for Trustline's Validation Engine on Soroban:
//! types, intent hashing, and CPI helpers with Stellar-native auth and storage.

pub mod client;
pub mod intent;
pub mod trustlined;
pub mod types;

pub use client::ValidationEngineClient;
pub use intent::{final_tx_id, intent_id};
pub use trustlined::{
    check_status_addrs, check_trustline_status, deploy_validation_engine, encode_call_data,
    encode_intent, init_validation_engine, require_trustline_addrs_raw, require_trustline_adv_raw,
    require_trustline_raw, set_validation_engine, validation_engine, TrustlineError,
    ValidationEngineAdopted, ValidationEngineDeployed, DEFAULT_AUTO_VALIDITY_SECS,
    DEFAULT_MANUAL_VALIDITY_SECS, DEFAULT_MAX_SKEW_SECS, VE_KEY,
};
pub use types::ValidationMode;

#[cfg(test)]
mod test;
