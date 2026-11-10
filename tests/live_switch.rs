#![allow(unsafe_code)]

use std::env;
use std::io::Write as _;
use std::sync::Mutex;

use autobees::config::Config;
use autobees::exchange::rate_limit::RateLimiter;
use autobees::exec::build_executor;
use ed25519_dalek::pkcs8::EncodePrivateKey as _;

static ENV: Mutex<()> = Mutex::new(());

fn set(key: &str, value: &str) {
    unsafe { env::set_var(key, value) };
}

fn unset(key: &str) {
    unsafe { env::remove_var(key) };
}

fn clear_live() {
    for key in [
        "MODE",
        "DRY_RUN",
        "LIVE_ACK",
        "AGENT_LIVE_ACK",
        "QUEEN_BINANCE_API_KEY",
        "QUEEN_BINANCE_API_SECRET",
        "QUEEN_BINANCE_API_KEY_TYPE",
        "QUEEN_BINANCE_PRIVATE_KEY_PATH",
    ] {
        unset(key);
    }
}

#[test]
fn live_without_ack_errors() {
    let _guard = ENV.lock().unwrap();
    clear_live();
    set("MODE", "live");
    set("DRY_RUN", "false");
    set("LIVE_ACK", "I-ACCEPT-REAL-MONEY-RISK");

    let err = Config::from_env().unwrap_err();
    assert!(err.to_string().contains("AGENT_LIVE_ACK"));

    clear_live();
}

#[test]
fn live_with_all_acks_builds_executor() {
    let _guard = ENV.lock().unwrap();
    clear_live();
    set("MODE", "live");
    set("DRY_RUN", "false");
    set("LIVE_ACK", "I-ACCEPT-REAL-MONEY-RISK");
    set("AGENT_LIVE_ACK", "QUEEN-OWNS-THE-DECISION");
    set("QUEEN_BINANCE_API_KEY", "key");
    set("QUEEN_BINANCE_API_SECRET", "secret");

    let cfg = Config::from_env().unwrap();
    let exec = build_executor(
        &cfg,
        None,
        std::collections::HashMap::new(),
        std::sync::Arc::new(RateLimiter::unlimited()),
    )
    .unwrap();
    assert_eq!(exec.kind(), "binance");

    clear_live();
}

#[test]
fn live_with_a_private_key_file_builds_an_asymmetric_signer() {
    let _guard = ENV.lock().unwrap();
    clear_live();
    set("MODE", "live");
    set("DRY_RUN", "false");
    set("LIVE_ACK", "I-ACCEPT-REAL-MONEY-RISK");
    set("AGENT_LIVE_ACK", "QUEEN-OWNS-THE-DECISION");
    set("QUEEN_BINANCE_API_KEY", "key");
    set("QUEEN_BINANCE_API_KEY_TYPE", "ed25519");

    let key = ed25519_dalek::SigningKey::from_bytes(&[3_u8; 32]);
    let pem = key
        .to_pkcs8_pem(rsa::pkcs8::LineEnding::LF)
        .expect("encode test key");
    let mut file = tempfile::NamedTempFile::new().expect("temp key file");
    file.write_all(pem.as_bytes()).expect("write test key");
    set(
        "QUEEN_BINANCE_PRIVATE_KEY_PATH",
        file.path().to_str().expect("utf-8 path"),
    );

    let cfg = Config::from_env().unwrap();
    let exec = build_executor(
        &cfg,
        None,
        std::collections::HashMap::new(),
        std::sync::Arc::new(RateLimiter::unlimited()),
    )
    .unwrap();
    assert_eq!(exec.kind(), "binance");

    clear_live();
}

#[test]
fn an_unknown_api_key_type_is_refused() {
    let _guard = ENV.lock().unwrap();
    clear_live();
    set("QUEEN_BINANCE_API_KEY_TYPE", "ecdsa");

    let err = Config::from_env().unwrap_err();
    let message = err.to_string();
    assert!(message.contains("QUEEN_BINANCE_API_KEY_TYPE"), "{message}");
    assert!(message.contains("ed25519"), "{message}");

    clear_live();
}

#[test]
fn dry_builds_sim_executor() {
    let _guard = ENV.lock().unwrap();
    clear_live();
    set("DRY_RUN", "true");

    let cfg = Config::from_env().unwrap();
    let exec = build_executor(
        &cfg,
        None,
        std::collections::HashMap::new(),
        std::sync::Arc::new(RateLimiter::unlimited()),
    )
    .unwrap();
    assert_eq!(exec.kind(), "sim");

    clear_live();
}
