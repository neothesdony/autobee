#![allow(unsafe_code)]

use std::env;
use std::sync::Mutex;

use autobees::agent::perception::{HttpJudge, Judge};
use autobees::agent::runtime::build_judge;
use autobees::config::Config;

static ENV: Mutex<()> = Mutex::new(());

fn set(key: &str, value: &str) {
    unsafe { env::set_var(key, value) };
}

fn unset(key: &str) {
    unsafe { env::remove_var(key) };
}

fn clear() {
    for key in [
        "MODE",
        "DRY_RUN",
        "LIVE_ACK",
        "AGENT_LIVE_ACK",
        "AGENT_PROVIDER",
        "LMSTUDIO_BASE_URL",
        "LMSTUDIO_MODEL",
        "LMSTUDIO_TIMEOUT_MS",
        "LMSTUDIO_API_KEY",
    ] {
        unset(key);
    }
}

#[test]
fn lmstudio_defaults_are_portable() {
    let _guard = ENV.lock().unwrap();
    clear();

    let cfg = Config::from_env().unwrap();

    assert_eq!(cfg.lmstudio_base_url, "http://127.0.0.1:1234");
    assert_eq!(cfg.lmstudio_model, "laya-beebots-futures");
    assert_eq!(cfg.lmstudio_timeout_ms, 10_000);
    assert!(cfg.lmstudio_api_key.is_none());
    assert_eq!(
        cfg.agent_provider, "laya",
        "the default provider must not move"
    );
}

#[test]
fn lmstudio_reads_its_own_block() {
    let _guard = ENV.lock().unwrap();
    clear();
    set("LMSTUDIO_BASE_URL", "http://192.168.200.123:1234");
    set("LMSTUDIO_MODEL", "laya-beebots-futures");
    set("LMSTUDIO_TIMEOUT_MS", "30000");
    set("LMSTUDIO_API_KEY", "local-key");

    let cfg = Config::from_env().unwrap();

    assert_eq!(cfg.lmstudio_base_url, "http://192.168.200.123:1234");
    assert_eq!(cfg.lmstudio_model, "laya-beebots-futures");
    assert_eq!(cfg.lmstudio_timeout_ms, 30_000);
    assert_eq!(cfg.lmstudio_api_key.as_deref(), Some("local-key"));
}

#[test]
fn a_bad_lmstudio_timeout_is_refused() {
    let _guard = ENV.lock().unwrap();
    clear();
    set("LMSTUDIO_TIMEOUT_MS", "soon");

    let message = Config::from_env().unwrap_err().to_string();

    assert!(message.contains("LMSTUDIO_TIMEOUT_MS"), "{message}");
}

#[test]
fn an_unreachable_host_still_builds_a_judge() {
    // Construction performs no I/O; a dead endpoint is a per-call failure
    // that `perceive` turns into NO JUDGEMENT, never a boot failure.
    let judge = HttpJudge::new("http://127.0.0.1:1", None, "laya-beebots-futures", 1_000).unwrap();
    let as_trait: &dyn Judge = &judge;
    let _ = as_trait;
}

#[test]
fn the_lmstudio_provider_builds_a_judge() {
    let _guard = ENV.lock().unwrap();
    clear();
    set("AGENT_PROVIDER", "lmstudio");

    let cfg = Config::from_env().unwrap();

    assert!(
        build_judge(&cfg).is_some(),
        "AGENT_PROVIDER=lmstudio must build a judge, not fall through to none"
    );
}

#[test]
fn the_alias_builds_the_same_judge() {
    let _guard = ENV.lock().unwrap();
    clear();
    set("AGENT_PROVIDER", "systemone-lmstudio");

    let cfg = Config::from_env().unwrap();

    assert!(
        build_judge(&cfg).is_some(),
        "the documented alias must work"
    );
}

#[test]
fn an_unknown_provider_builds_no_judge() {
    let _guard = ENV.lock().unwrap();
    clear();
    set("AGENT_PROVIDER", "nonsense");

    let cfg = Config::from_env().unwrap();

    assert!(build_judge(&cfg).is_none());
}
