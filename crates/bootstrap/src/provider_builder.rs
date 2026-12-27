//! Kind-aware provider construction shared by every config-driven composition root.
//!
//! A `[[topology.providers]]` entry with `kind = "openai-compat"` builds the generic client from
//! its API key env; `kind = "free-router"` builds the in-process ranked router from its own
//! provider-key environment instead. Keeping the dispatch here means the daemon, coding pack,
//! session profiles, and ACP bridge cannot disagree about what a declared provider is.

use std::sync::Arc;

use liberado_config::{Config, ProviderKind, ProviderProfile, RoleOverride};
use liberado_provider::{Provider, SpendGuard};
use liberado_provider_free_proxy::FreeRouterProvider;
use liberado_provider_openai_compat::OpenAiCompatibleProvider;

/// Why a declared provider profile could not be constructed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderBuildError {
    #[error("API key '{env}' is unset for provider '{name}'")]
    MissingApiKey { env: String, name: String },
    #[error("free-router provider '{name}' is unavailable: {detail}")]
    FreeRouterUnavailable { name: String, detail: String },
}

impl ProviderBuildError {
    /// Human-readable availability reason for session-profile routing. Keeps the historical
    /// `"no credentials: ..."` prefix while naming the provider kind and missing variable/key set.
    pub fn unavailable_reason(&self) -> String {
        match self {
            Self::MissingApiKey { env, name } => format!(
                "no credentials: environment variable '{env}' is unset for provider '{name}' (kind = \"openai-compat\")"
            ),
            Self::FreeRouterUnavailable { name, detail } => format!(
                "no credentials: free-router provider '{name}' (kind = \"free-router\") has no usable upstream API key: {detail}"
            ),
        }
    }
}

/// Whether the selected provider honours per-role model slugs. A free router chooses its own
/// free model from the ranking; role model overrides are ignored, while role temperature and
/// reasoning still apply.
pub fn provider_binds_role_models(config: &Config) -> bool {
    match super::resolve_provider_profile(config, &config.topology.provider) {
        Some(profile) => profile.kind == ProviderKind::OpenAiCompat,
        None => true,
    }
}

/// Check that `profile` has what it needs to construct, without wiring a daemon. Used by factories
/// that want to fail early and by session-profile routing to explain why a backend is absent.
pub fn check_profile_available(profile: &ProviderProfile) -> Result<(), ProviderBuildError> {
    match profile.kind {
        ProviderKind::OpenAiCompat => {
            std::env::var(&profile.api_key_env)
                .map(|_| ())
                .map_err(|_| ProviderBuildError::MissingApiKey {
                    env: profile.api_key_env.clone(),
                    name: profile.name.clone(),
                })
        }
        ProviderKind::FreeRouter => {
            FreeRouterProvider::from_env(profile.model_env.as_deref(), &profile.default_model)
                .map(|_| ())
                .map_err(|error| ProviderBuildError::FreeRouterUnavailable {
                    name: profile.name.clone(),
                    detail: error.to_string(),
                })
        }
    }
}

/// Build the provider declared by `profile`, applying a per-role override when supplied.
///
/// For `OpenAiCompat`, the role's model/temperature/reasoning override is applied and the
/// configured cross-provider fallback is attached. For `FreeRouter`, the role's model is ignored
/// (`None` below) so the router's `auto` selection/ranking wins, while temperature and reasoning
/// are still forwarded.
pub fn build_provider(
    config: &Config,
    profile: &ProviderProfile,
    role_override: Option<&RoleOverride>,
) -> Result<Arc<dyn Provider>, ProviderBuildError> {
    let guard = if config.topology.spend_limits.is_empty() {
        None
    } else {
        Some(super::spend::build_spend_guard(config, &super::data_dir()))
    };
    build_provider_with_spend_guard(config, profile, role_override, guard.as_ref())
}

/// Same as [`build_provider`], attaching a caller-owned shared [`SpendGuard`] so every role,
/// profile, and tool surfacer counts toward the same monthly bucket.
pub fn build_provider_with_spend_guard(
    config: &Config,
    profile: &ProviderProfile,
    role_override: Option<&RoleOverride>,
    spend_guard: Option<&Arc<SpendGuard>>,
) -> Result<Arc<dyn Provider>, ProviderBuildError> {
    match profile.kind {
        ProviderKind::OpenAiCompat => {
            let provider = OpenAiCompatibleProvider::from_env(
                &profile.api_key_env,
                profile.model_env.as_deref(),
                &profile.default_model,
                &profile.base_url,
                profile.extra_client_error_status.clone(),
            )
            .map_err(|_| ProviderBuildError::MissingApiKey {
                env: profile.api_key_env.clone(),
                name: profile.name.clone(),
            })?;
            let provider = if let Some(ov) = role_override {
                provider.with_overrides(
                    ov.model.clone(),
                    ov.temperature,
                    ov.reasoning.map(|r| r.as_str().to_string()),
                )
            } else {
                provider
            };
            let provider = super::fallback_builder::attach_fallback(config, profile, provider);
            Ok(super::spend::wrap_openai_provider(
                Arc::new(provider),
                profile,
                spend_guard,
            ))
        }
        ProviderKind::FreeRouter => {
            let provider =
                FreeRouterProvider::from_env(profile.model_env.as_deref(), &profile.default_model)
                    .map_err(|error| ProviderBuildError::FreeRouterUnavailable {
                        name: profile.name.clone(),
                        detail: error.to_string(),
                    })?;
            let provider = if let Some(ov) = role_override {
                // The free router chooses the model from the ranking; only tuning is a role-level
                // override here.
                provider.with_overrides(
                    None,
                    ov.temperature,
                    ov.reasoning.map(|r| r.as_str().to_string()),
                )
            } else {
                provider
            };
            let provider = match spend_guard {
                Some(guard) => provider.with_spend_guard(Arc::clone(guard)),
                None => provider,
            };
            Ok(Arc::new(provider))
        }
    }
}
