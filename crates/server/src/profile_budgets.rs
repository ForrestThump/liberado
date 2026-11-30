//! Install per-profile face turn ceilings on the chat face.
//!
//! Built once at boot from the loaded config, including disabled profiles, so a session that
//! still names a draft keeps the ceiling. A profile rename lives in the data-dir ledger, and
//! the session grant stores that live name, so the boot map is re-keyed before it is installed.
//! Each turn looks the name up again.

use std::collections::HashMap;

use liberado_bootstrap::Config;
use liberado_main_agent::ChatSessions;

pub(crate) fn attach(
    sessions: ChatSessions,
    config: &Config,
    renames: &[(String, String)],
) -> ChatSessions {
    let budgets = ceiling_map(config, renames);
    if budgets.is_empty() {
        return sessions;
    }
    tracing::info!(profiles = budgets.len(), "chat: profile turn ceilings");
    sessions.with_profile_max_turns(budgets)
}

/// Topology name → ceiling, then each recorded rename moves the key to the live name.
fn ceiling_map(config: &Config, renames: &[(String, String)]) -> HashMap<String, u32> {
    let budgets = config
        .topology
        .session_profiles
        .iter()
        .filter_map(|profile| profile.max_turns.map(|turns| (profile.name.clone(), turns)))
        .collect();
    liberado_main_agent::ceilings_for_live_names(budgets, renames)
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::*;

    fn config() -> Config {
        Config::from_str(
            r#"
[topology]
vault_path = "/tmp/vault"

[[topology.session_profiles]]
name = "budget-bot"
max_turns = 4

[[topology.session_profiles]]
name = "coding"
max_turns = 12

[[policy.grants]]
component = "budget-bot"
capabilities = []

[[policy.grants]]
component = "coding"
capabilities = []
"#,
        )
        .unwrap()
    }

    #[test]
    fn a_recorded_rename_keys_the_ceiling_by_the_live_name() {
        let map = ceiling_map(
            &config(),
            &[("budget-bot".to_string(), "builder".to_string())],
        );
        assert_eq!(map.get("builder").copied(), Some(4));
        assert!(!map.contains_key("budget-bot"));
        assert_eq!(map.get("coding").copied(), Some(12));
    }

    #[test]
    fn an_unrenamed_profile_keeps_the_topology_name() {
        let map = ceiling_map(&config(), &[]);
        assert_eq!(map.get("budget-bot").copied(), Some(4));
        assert_eq!(map.get("coding").copied(), Some(12));
    }
}
