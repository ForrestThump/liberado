//! `ProviderKind` schema/dispatch validation.

use super::{Config, ProviderProfile, SessionProfile};
use crate::{ProviderFallback, ProviderKind};

fn free_profile(name: &str) -> ProviderProfile {
    ProviderProfile {
        name: name.into(),
        kind: ProviderKind::FreeRouter,
        base_url: String::new(),
        default_model: "auto".into(),
        api_key_env: String::new(),
        model_env: None,
        extra_client_error_status: Vec::new(),
        fallback: None,
    }
}

fn openai_profile(name: &str) -> ProviderProfile {
    ProviderProfile {
        name: name.into(),
        kind: ProviderKind::OpenAiCompat,
        base_url: "https://example.test/v1".into(),
        default_model: "paid-model".into(),
        api_key_env: "EXAMPLE_API_KEY".into(),
        model_env: None,
        extra_client_error_status: Vec::new(),
        fallback: None,
    }
}

fn config_with(selected: &str, profiles: Vec<ProviderProfile>) -> Config {
    let mut cfg = Config::default();
    cfg.topology.vault_path = std::path::PathBuf::from("/tmp/vault");
    cfg.topology.provider = selected.into();
    cfg.topology.providers = profiles;
    cfg
}

#[test]
fn a_free_router_profile_needs_neither_base_url_nor_api_key_env() {
    let cfg = config_with("free", vec![free_profile("free")]);
    cfg.validate()
        .expect("free-router profile is complete without OpenAI fields");
}

#[test]
fn free_router_rejects_openai_only_fields() {
    let mut profile = free_profile("free");
    profile.base_url = "http://127.0.0.1:8788/v1".into();
    let err = config_with("free", vec![profile])
        .validate()
        .unwrap_err()
        .to_string();
    assert!(err.contains("kind = \"free-router\" does not use"), "{err}");

    let mut profile = free_profile("free");
    profile.api_key_env = "OPENROUTER_API_KEY".into();
    let err = config_with("free", vec![profile])
        .validate()
        .unwrap_err()
        .to_string();
    assert!(err.contains("kind = \"free-router\" does not use"), "{err}");
}

#[test]
fn openai_compat_still_requires_credentials_fields() {
    let mut profile = openai_profile("paid");
    profile.base_url.clear();
    let err = config_with("paid", vec![profile])
        .validate()
        .unwrap_err()
        .to_string();
    assert!(err.contains("has no credentials/config"), "{err}");

    let mut profile = openai_profile("paid");
    profile.api_key_env = "  ".into();
    let err = config_with("paid", vec![profile])
        .validate()
        .unwrap_err()
        .to_string();
    assert!(err.contains("has no credentials/config"), "{err}");
}

#[test]
fn free_router_does_not_accept_cross_provider_fallback() {
    let mut profile = free_profile("free");
    profile.fallback = Some(ProviderFallback {
        provider: "paid".into(),
        model: None,
        on_status: vec![429],
    });
    let err = config_with("free", vec![profile, openai_profile("paid")])
        .validate()
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("fallback is not supported for kind = \"free-router\""),
        "{err}"
    );
}

#[test]
fn a_fallback_target_must_be_openai_compat() {
    let mut primary = openai_profile("paid");
    primary.fallback = Some(ProviderFallback {
        provider: "free".into(),
        model: None,
        on_status: vec![429],
    });
    let err = config_with("paid", vec![primary, free_profile("free")])
        .validate()
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("fallback.provider 'free' must be kind = \"openai-compat\""),
        "{err}"
    );
}

#[test]
fn a_session_profile_may_route_to_a_free_router_without_openai_fields() {
    let mut cfg = config_with("free", vec![free_profile("free")]);
    let mut session = SessionProfile::empty("free-session");
    session.provider = Some("free".into());
    cfg.topology.session_profiles = vec![session];
    cfg.validate_profile_providers()
        .expect("profile provider validation skips openai credential check");
}
