//! Install per-profile inference backends on the chat face.
//!
//! The map is built once at boot from the loaded config. Each turn looks the
//! session's profile name up again, so a process started with an edited profile
//! sends an already-pinned model to the new provider.

use std::sync::Arc;

use liberado_bootstrap::Config;
use liberado_main_agent::ChatSessions;
use liberado_provider::SpendGuard;

pub(crate) fn attach(
    sessions: ChatSessions,
    config: &Config,
    spend_guard: Option<&Arc<SpendGuard>>,
) -> ChatSessions {
    let sessions = sessions.with_profile_workspaces(workspace_flags(config));
    let wired =
        liberado_bootstrap::profile_providers_from_config_with_spend_guard(config, spend_guard);
    if wired.routes.is_empty() {
        return sessions;
    }
    tracing::info!(
        profiles = wired.routes.len(),
        unavailable = wired.unavailable.len(),
        "chat: profile provider routes"
    );
    sessions.with_profile_providers(wired.routes, wired.backends, wired.unavailable)
}

fn workspace_flags(config: &Config) -> std::collections::HashMap<String, bool> {
    config
        .topology
        .session_profiles
        .iter()
        .map(|profile| (profile.name.clone(), profile.workspace))
        .collect()
}
