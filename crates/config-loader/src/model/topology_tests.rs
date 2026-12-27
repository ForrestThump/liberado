//! Unit and property tests for topology configuration models.

use std::path::Path;

use liberado_common::Consequence;

use super::topology_compaction::pct_of_window;
use super::topology_profiles::default_project_write_class;
use super::topology_providers::{default_content_arg, default_path_arg};
use super::*;

#[cfg(test)]
mod model_token_prices {
    use super::*;
    use liberado_common::ModelTier;

    /// D1: optional per-million rates load from `[[models]]` flat keys; absence means unpriced.
    #[test]
    fn loads_optional_rates_from_models_table() {
        let doc = r#"
            vault_path = "/tmp/vault"
            [[models]]
            name = "priced"
            tool_calling = true
            structured_output = true
            context_window = 128000
            tier = "control_plane"
            input = 0.14
            output = 0.28
            cached_input = 0.014

            [[models]]
            name = "unpriced"
            tool_calling = true
            structured_output = false
            context_window = 64000
            tier = "work_plane"
        "#;
        let topo: Topology = toml::from_str(doc).unwrap();
        assert_eq!(topo.models.len(), 2);

        let priced = topo.models.iter().find(|m| m.name == "priced").unwrap();
        assert_eq!(priced.prices.input, Some(0.14));
        assert_eq!(priced.prices.output, Some(0.28));
        assert_eq!(priced.prices.cached_input, Some(0.014));
        assert!(priced.prices.is_priced());
        assert_eq!(priced.tier, ModelTier::ControlPlane);

        let unpriced = topo.models.iter().find(|m| m.name == "unpriced").unwrap();
        assert!(unpriced.prices.is_empty());
        assert!(!unpriced.prices.is_priced());
        // Relative `cost` hint is unrelated and still absent.
        assert!(unpriced.cost.is_none());
    }

    /// Partial rates still parse; callers treat a model with any rate as participating in pricing.
    #[test]
    fn partial_rates_are_still_priced_presence() {
        let doc = r#"
            vault_path = "/tmp/vault"
            [[models]]
            name = "input-only"
            tool_calling = true
            structured_output = false
            context_window = 32000
            tier = "work_plane"
            input = 1.0
        "#;
        let topo: Topology = toml::from_str(doc).unwrap();
        let m = &topo.models[0];
        assert_eq!(m.prices.input, Some(1.0));
        assert!(m.prices.output.is_none());
        assert!(m.prices.is_priced());
    }
}

#[cfg(test)]
mod webui_config {
    use super::*;

    /// The TOML spellings are the operator-facing contract. Renaming a variant without a `rename`
    /// would silently stop matching an existing `topology.toml`, and serde's failure here is a
    /// parse error the operator sees as "unknown variant" long after they wrote the line.
    #[test]
    fn both_spellings_parse_from_toml() {
        let send: WebUiConfig = toml::from_str(r#"enter_key = "send""#).unwrap();
        assert_eq!(send.enter_key, EnterKey::Send);
        let newline: WebUiConfig = toml::from_str(r#"enter_key = "newline""#).unwrap();
        assert_eq!(newline.enter_key, EnterKey::Newline);
    }

    /// An absent `[webui]` table, and an empty one, must both mean the behaviour installs already
    /// had. A config knob that changes what an existing deployment does on upgrade is a bug.
    #[test]
    fn absent_or_empty_means_send() {
        assert_eq!(WebUiConfig::default().enter_key, EnterKey::Send);
        let empty: WebUiConfig = toml::from_str("").unwrap();
        assert_eq!(empty.enter_key, EnterKey::Send);
        assert!(empty.enter_sends());
    }

    /// The whole point of the setting: exactly one of the two behaviours, never both. This asserts
    /// the mapping the wire carries is a true partition of the enum.
    #[test]
    fn enter_sends_is_exactly_the_send_variant() {
        for (key, expected) in [(EnterKey::Send, true), (EnterKey::Newline, false)] {
            assert_eq!(WebUiConfig { enter_key: key }.enter_sends(), expected);
        }
    }

    /// `[webui]` is reachable from a whole topology document, not just the sub-table in isolation —
    /// the field could parse alone and still be unwired from `Topology`.
    #[test]
    fn reachable_from_a_topology_document() {
        let doc = r#"
            vault_path = "/tmp/vault"
            [webui]
            enter_key = "newline"
        "#;
        let topo: Topology = toml::from_str(doc).unwrap();
        assert_eq!(topo.webui.enter_key, EnterKey::Newline);
        assert!(!topo.webui.enter_sends());

        // ...and a document that never mentions it still lands on Send.
        let bare: Topology = toml::from_str(r#"vault_path = "/tmp/vault""#).unwrap();
        assert!(bare.webui.enter_sends());
    }
}

#[cfg(test)]
mod compaction_proptest {
    use super::*;
    use liberado_common::ModelTier;
    use proptest::prelude::*;

    fn model(name: &str, window: u32) -> ModelProfile {
        ModelProfile {
            name: name.into(),
            tool_calling: true,
            structured_output: false,
            context_window: window,
            tier: ModelTier::WorkPlane,
            cost: None,
            prices: Default::default(),
        }
    }

    proptest! {
        #[test]
        fn proptest_pct_of_window_bounds(
            (window, pct) in (0u32..100000, 0.0f32..1.0),
        ) {
            let result = pct_of_window(window, pct);
            prop_assert!(result >= 1);
            prop_assert!(result <= window.max(1));
        }

        #[test]
        fn proptest_trigger_resolution_never_panics(
            face_model in proptest::option::of("[a-z/-]{1,20}"),
            window in 1000u32..200000,
            global_pct in 0.0f32..1.0,
            global_abs in proptest::option::of(1u32..100000),
        ) {
            let c = CompactionSettings {
                trigger_pct: global_pct,
                trigger_tokens: global_abs,
                ..CompactionSettings::default()
            };
            let models = if let Some(ref name) = face_model {
                vec![model(name, window)]
            } else {
                vec![]
            };
            let result = c.resolve_trigger_tokens(face_model.as_deref(), &models);
            prop_assert!(result >= 1);
        }

        #[test]
        fn proptest_trigger_with_source_priority(
            face_name in "[a-z]{1,10}",
            window in 1000u32..200000,
            per_abs in proptest::option::of(1u32..100000),
            per_pct in proptest::option::of(0.0f32..1.0),
            global_abs in proptest::option::of(1u32..100000),
            global_pct in 0.0f32..1.0,
        ) {
            let mut settings = CompactionSettings {
                trigger_pct: global_pct,
                trigger_tokens: global_abs,
                ..CompactionSettings::default()
            };
            if let Some(pct) = per_pct {
                settings.models.insert(
                    face_name.clone(),
                    ModelCompactionSettings {
                        trigger_pct: Some(pct),
                        trigger_tokens: per_abs,
                    },
                );
            } else if let Some(abs) = per_abs {
                settings.models.insert(
                    face_name.clone(),
                    ModelCompactionSettings {
                        trigger_pct: None,
                        trigger_tokens: Some(abs),
                    },
                );
            }
            let models = vec![model(&face_name, window)];
            let (tokens, _source) = settings
                .resolve_trigger_tokens_with_source(Some(&face_name), &models);
            prop_assert!(tokens >= 1);
        }
    }
}

#[cfg(test)]
mod zone_resolution_tests {
    use super::*;

    fn mcp_with(default_zone: Option<&str>, tools: Vec<ToolImpact>) -> McpConfig {
        McpConfig {
            name: "test-mcp".into(),
            enabled: true,
            description: "test".into(),
            consequence: Consequence::Reversible,
            transport: McpTransport::Managed,
            default_zone: default_zone.map(String::from),
            tools,
            zone_from_arg: None,
            write_tools: Vec::new(),
            read_tools: Vec::new(),
            vault_wide_writes: Vec::new(),
            admin_tools: Vec::new(),
            write_path_args: std::collections::BTreeMap::new(),
            writes_vault: None,
        }
    }

    #[test]
    fn unlisted_tool_inherits_the_mcp_default_zone() {
        let mcp = mcp_with(Some("tasks"), Vec::new());
        assert_eq!(
            resolve_declared_zone(&mcp, "write"),
            Some("tasks".to_string())
        );
    }

    #[test]
    fn listed_tool_overrides_the_default_zone() {
        let mcp = mcp_with(
            Some("tasks"),
            vec![ToolImpact {
                name: "write_review".into(),
                zone: Some("reviews".into()),
            }],
        );
        assert_eq!(
            resolve_declared_zone(&mcp, "write_review"),
            Some("reviews".to_string())
        );
        // An unlisted tool on the same MCP still inherits the default.
        assert_eq!(
            resolve_declared_zone(&mcp, "write"),
            Some("tasks".to_string())
        );
    }

    #[test]
    fn listed_tool_with_no_zone_explicitly_overrides_to_not_a_write() {
        // Even though the MCP has a default_zone, explicitly listing a tool with no `zone`
        // declares it as NOT a zone write (e.g. the one read tool in an otherwise all-write MCP).
        let mcp = mcp_with(
            Some("tasks"),
            vec![ToolImpact {
                name: "search".into(),
                zone: None,
            }],
        );
        assert_eq!(resolve_declared_zone(&mcp, "search"), None);
    }

    #[test]
    fn no_default_zone_and_unlisted_tool_resolves_to_none() {
        // An MCP that hasn't opted into zone tracking at all -- every one of its tools is "not a
        // zone-write concern," not a fail-safe-restricted unknown.
        let mcp = mcp_with(None, Vec::new());
        assert_eq!(resolve_declared_zone(&mcp, "anything"), None);
    }
}

#[cfg(test)]
mod managed_binary_path_tests {
    use super::*;

    #[test]
    fn joins_install_dir_name_bin_and_platform_suffix() {
        let path = managed_binary_path(Path::new("/opt/liberado/mcp-bin"), "liberado-weather-mcp");
        let expected = PathBuf::from("/opt/liberado/mcp-bin")
            .join("liberado-weather-mcp")
            .join("bin")
            .join(format!(
                "liberado-weather-mcp{}",
                std::env::consts::EXE_SUFFIX
            ));
        assert_eq!(path, expected);
    }
}

#[cfg(test)]
mod compaction_trigger_resolve_tests {
    use super::*;
    use liberado_common::ModelTier;

    fn model(name: &str, window: u32) -> ModelProfile {
        ModelProfile {
            name: name.into(),
            tool_calling: true,
            structured_output: false,
            context_window: window,
            tier: ModelTier::WorkPlane,
            cost: None,
            prices: Default::default(),
        }
    }

    #[test]
    fn fallback_when_no_model_and_no_absolute() {
        let c = CompactionSettings::default();
        assert_eq!(
            c.resolve_trigger_tokens(Some("unknown"), &[]),
            COMPACTION_TRIGGER_TOKENS_FALLBACK
        );
        assert_eq!(
            c.resolve_trigger_tokens(None, &[]),
            COMPACTION_TRIGGER_TOKENS_FALLBACK
        );
    }

    #[test]
    fn global_pct_times_declared_window() {
        let c = CompactionSettings {
            trigger_pct: 0.75,
            ..CompactionSettings::default()
        };
        let models = vec![model("deepseek-chat", 64_000)];
        assert_eq!(
            c.resolve_trigger_tokens(Some("deepseek-chat"), &models),
            48_000
        );
    }

    #[test]
    fn global_absolute_overrides_pct() {
        let c = CompactionSettings {
            trigger_pct: 0.75,
            trigger_tokens: Some(12_000),
            ..CompactionSettings::default()
        };
        let models = vec![model("deepseek-chat", 64_000)];
        assert_eq!(
            c.resolve_trigger_tokens(Some("deepseek-chat"), &models),
            12_000
        );
    }

    #[test]
    fn per_model_pct_overrides_global_pct() {
        let mut c = CompactionSettings {
            trigger_pct: 0.75,
            ..CompactionSettings::default()
        };
        c.models.insert(
            "big".into(),
            ModelCompactionSettings {
                trigger_pct: Some(0.5),
                trigger_tokens: None,
            },
        );
        let models = vec![model("big", 128_000), model("small", 32_000)];
        assert_eq!(c.resolve_trigger_tokens(Some("big"), &models), 64_000);
        // Unlisted model still uses global pct.
        assert_eq!(c.resolve_trigger_tokens(Some("small"), &models), 24_000);
    }

    #[test]
    fn per_model_absolute_wins_over_everything() {
        let mut c = CompactionSettings {
            trigger_pct: 0.9,
            trigger_tokens: Some(99_000),
            ..CompactionSettings::default()
        };
        c.models.insert(
            "face".into(),
            ModelCompactionSettings {
                trigger_pct: Some(0.1),
                trigger_tokens: Some(7_777),
            },
        );
        let models = vec![model("face", 200_000)];
        assert_eq!(c.resolve_trigger_tokens(Some("face"), &models), 7_777);
    }

    #[test]
    fn different_models_resolve_independently() {
        let mut c = CompactionSettings::default();
        c.models.insert(
            "a".into(),
            ModelCompactionSettings {
                trigger_tokens: Some(10_000),
                trigger_pct: None,
            },
        );
        c.models.insert(
            "b".into(),
            ModelCompactionSettings {
                trigger_pct: Some(0.5),
                trigger_tokens: None,
            },
        );
        let models = vec![model("a", 64_000), model("b", 100_000)];
        assert_eq!(c.resolve_trigger_tokens(Some("a"), &models), 10_000);
        assert_eq!(c.resolve_trigger_tokens(Some("b"), &models), 50_000);
    }

    #[test]
    fn toml_round_trip_per_model_table() {
        let raw = r#"
enabled = true
trigger_pct = 0.8
trigger_tokens = 50000

[models."deepseek-chat"]
trigger_pct = 0.7

[models."openai/gpt-4o"]
trigger_tokens = 100000
"#;
        let c: CompactionSettings = toml::from_str(raw).expect("parse");
        assert!((c.trigger_pct - 0.8).abs() < f32::EPSILON);
        assert_eq!(c.trigger_tokens, Some(50_000));
        assert_eq!(
            c.models.get("deepseek-chat").and_then(|m| m.trigger_pct),
            Some(0.7)
        );
        assert_eq!(
            c.models.get("openai/gpt-4o").and_then(|m| m.trigger_tokens),
            Some(100_000)
        );
    }

    #[test]
    fn slug_mismatch_with_configured_models_is_fallback_source() {
        let c = CompactionSettings::default();
        let models = vec![model("deepseek-chat", 64_000)];
        // Live provider often returns a prefixed slug that does not equal [[models]].name.
        let (tokens, source) =
            c.resolve_trigger_tokens_with_source(Some("deepseek/deepseek-chat"), &models);
        assert_eq!(tokens, COMPACTION_TRIGGER_TOKENS_FALLBACK);
        assert_eq!(source, CompactionTriggerSource::Fallback);
    }

    #[test]
    fn matching_slug_is_global_pct_not_fallback() {
        let c = CompactionSettings {
            trigger_pct: 0.75,
            ..CompactionSettings::default()
        };
        let models = vec![model("deepseek-chat", 64_000)];
        let (tokens, source) = c.resolve_trigger_tokens_with_source(Some("deepseek-chat"), &models);
        assert_eq!(tokens, 48_000);
        assert_eq!(source, CompactionTriggerSource::GlobalPct);
    }
}

#[cfg(test)]
mod proptest_tests {
    use super::*;
    use liberado_common::catalog::{McpDescriptor, resolve_zone};
    use proptest::prelude::*;

    // ── Generation primitives ─────────────────────────────────────────────

    /// A tool name as it appears in `tool_zones` / `write_tools` / `McpConfig::tools` keys.
    const TOOL_NAME: &str = "[a-zA-Z0-9_/-]{1,20}";

    /// A vault zone name: a plain 1–20 char alphanumeric string.
    const ZONE_NAME: &str = "[a-zA-Z0-9]{1,20}";

    /// One logical zone declaration, generated once and projected into both representations:
    /// the common crate's `McpDescriptor` (what the runtime catalog sees) and config-loader's
    /// `McpConfig` (what the operator declares). `zone_from_arg`/`write_tools` don't participate
    /// in zone-name resolution, but they're carried through so the generated structs stay faithful
    /// to the real shapes.
    #[derive(Debug, Clone)]
    struct ZoneDeclaration {
        default_zone: Option<String>,
        tool_zones: Vec<(String, Option<String>)>,
        zone_from_arg: Option<String>,
        write_tools: Vec<String>,
    }

    fn arb_zone_declaration() -> impl Strategy<Value = ZoneDeclaration> {
        (
            // `None` (no zone tracking) or a named zone — most MCPs aren't vault writers at all.
            prop_oneof![1 => Just(None::<String>), 2 => ZONE_NAME.prop_map(Some)],
            // Per-tool overrides. A listed tool with `zone: None` explicitly declares "not a zone
            // write" even when `default_zone` is set — the case the unit tests pin separately.
            proptest::collection::vec(
                (
                    TOOL_NAME,
                    prop_oneof![1 => Just(None::<String>), 2 => ZONE_NAME.prop_map(Some)],
                ),
                0..3,
            ),
            // Path-addressed style (`write_target`'s branch), usually absent for fixed-zone MCPs.
            prop_oneof![2 => Just(None::<String>), 1 => "[a-zA-Z0-9_-]{1,20}".prop_map(Some)],
            // Only `write_target` consults this; kept for shape fidelity.
            proptest::collection::vec(TOOL_NAME, 0..5),
        )
            .prop_map(|(default_zone, tool_zones, zone_from_arg, write_tools)| {
                ZoneDeclaration {
                    default_zone,
                    tool_zones,
                    zone_from_arg,
                    write_tools,
                }
            })
    }

    /// Project one logical declaration into both representations, plus a tool name to query —
    /// biased toward names actually listed in `tool_zones` so the per-tool override path (not
    /// just the `default_zone` inheritance path) is exercised, not merely sampled by chance.
    fn projected_pair() -> impl Strategy<Value = (McpDescriptor, McpConfig, String)> {
        (
            arb_zone_declaration(),
            "[a-zA-Z0-9_-]{1,20}",  // name
            "[a-zA-Z0-9_ -]{0,40}", // description
        )
            .prop_flat_map(|(declaration, name, description)| {
                let listed: Vec<String> = declaration
                    .tool_zones
                    .iter()
                    .map(|(tool, _)| tool.clone())
                    .collect();
                let tool = if listed.is_empty() {
                    TOOL_NAME.boxed()
                } else {
                    prop_oneof![
                        2 => TOOL_NAME,                         // unlisted: inherits default_zone
                        3 => proptest::sample::select(listed), // listed: hits the override
                    ]
                    .boxed()
                };
                tool.prop_map(move |tool| {
                    let descriptor = McpDescriptor {
                        name: name.clone(),
                        description: description.clone(),
                        consequence: Consequence::Reversible,
                        provenance: None,
                        default_zone: declaration.default_zone.clone(),
                        tool_zones: declaration.tool_zones.clone(),
                        zone_from_arg: declaration.zone_from_arg.clone(),
                        write_tools: declaration.write_tools.clone(),
                        ..Default::default()
                    };
                    let config = McpConfig {
                        name: name.clone(),
                        enabled: true,
                        description: description.clone(),
                        consequence: Consequence::Reversible,
                        transport: McpTransport::Managed,
                        default_zone: declaration.default_zone.clone(),
                        tools: declaration
                            .tool_zones
                            .iter()
                            .map(|(name, zone)| ToolImpact {
                                name: name.clone(),
                                zone: zone.clone(),
                            })
                            .collect(),
                        zone_from_arg: declaration.zone_from_arg.clone(),
                        write_tools: declaration.write_tools.clone(),
                        read_tools: Vec::new(),
                        vault_wide_writes: Vec::new(),
                        admin_tools: Vec::new(),
                        write_path_args: std::collections::BTreeMap::new(),
                        writes_vault: None,
                    };
                    (descriptor, config, tool)
                })
            })
    }

    // ── The mirror property ──────────────────────────────────────────────

    /// `resolve_zone`'s doc comment claims it "Mirrors `resolve_declared_zone` exactly." Both are
    /// the same algorithm — first match in the per-tool overrides, else `default_zone` — but they
    /// read different structs (`McpDescriptor` vs `McpConfig`). This property feeds both the same
    /// logical declaration and asserts they never disagree.
    fn zone_mirrors_agree(desc: McpDescriptor, mcp_config: McpConfig, tool: String) -> bool {
        let from_descriptor = resolve_zone(&desc, &tool);
        let from_config = resolve_declared_zone(&mcp_config, &tool);
        from_descriptor == from_config
    }

    proptest! {
        #[test]
        fn proptest_zone_resolution_mirrors_agree(
            (desc, config, tool) in projected_pair(),
        ) {
            prop_assert!(zone_mirrors_agree(desc, config, tool));
        }
    }
}

#[cfg(test)]
mod session_profile_tests {
    use super::SessionProfile;

    #[test]
    fn empty_has_no_domain_no_authority() {
        let p = SessionProfile::empty("basic");
        assert_eq!(p.name, "basic");
        assert!(p.enabled);
        assert!(p.domain.is_none());
        assert!(!p.declares_authority());
    }

    #[test]
    fn component_key_falls_back_to_name() {
        let p = SessionProfile {
            component: None,
            ..SessionProfile::empty("my-profile")
        };
        assert_eq!(p.component_key(), "my-profile");
    }

    #[test]
    fn component_key_uses_explicit_value() {
        let p = SessionProfile {
            component: Some("grant-x".into()),
            ..SessionProfile::empty("my-profile")
        };
        assert_eq!(p.component_key(), "grant-x");
    }

    #[test]
    fn declares_authority_when_mcps_or_read_or_write_present() {
        let p = SessionProfile {
            mcps: vec![super::McpGrant::Whole("spider".into())],
            ..SessionProfile::empty("p")
        };
        assert!(p.declares_authority());

        let p = SessionProfile {
            read: vec!["z1".into()],
            ..SessionProfile::empty("p")
        };
        assert!(p.declares_authority());

        let p = SessionProfile {
            write: vec!["z2".into()],
            ..SessionProfile::empty("p")
        };
        assert!(p.declares_authority());
    }

    #[test]
    fn declared_capabilities_returns_empty_when_no_authority() {
        let p = SessionProfile::empty("p");
        assert!(!p.declares_authority());
        let caps = p.declared_capabilities();
        assert_eq!(caps.capabilities.len(), 0);
    }

    #[test]
    fn default_path_arg_is_path_string() {
        assert_eq!(super::default_path_arg(), "path");
    }

    #[test]
    fn default_content_arg_is_content_string() {
        assert_eq!(super::default_content_arg(), "content");
    }

    #[test]
    fn default_true_is_true() {
        assert!(super::default_true());
    }

    #[test]
    fn workspace_defaults_on_and_parses_true_and_false() {
        let omitted: SessionProfile = toml::from_str("name = \"budget-bot\"\n").expect("name only");
        assert!(omitted.workspace);
        let on: SessionProfile =
            toml::from_str("name = \"budget-bot\"\nworkspace = true\n").expect("workspace true");
        assert!(on.workspace);
        let off: SessionProfile =
            toml::from_str("name = \"budget-bot\"\nworkspace = false\n").expect("workspace false");
        assert!(!off.workspace);
        assert!(SessionProfile::empty("budget-bot").workspace);
    }

    #[test]
    fn default_project_write_class_is_agent_writable() {
        let wc = super::default_project_write_class();
        assert_eq!(wc, liberado_common::WriteClass::AgentWritable);
    }
}

#[cfg(test)]
mod preflight_profile_tests {
    use super::*;

    #[test]
    fn interactive_payload_comes_from_that_profile_not_ship() {
        let project: ProjectConfig = toml::from_str(
            r#"
name = "x"
root = "/tmp/x"
[preflight.ship]
steps = [{ name = "full", run = "echo ship" }]
[preflight.interactive]
steps = [{ name = "light", run = "echo interactive" }]
"#,
        )
        .expect("parse");
        let interactive = project
            .interactive_preflight_payload()
            .expect("interactive");
        assert_eq!(interactive["profile"], "interactive");
        assert_eq!(interactive["steps"][0]["name"], "light");
        assert_eq!(interactive["steps"][0]["run"], "echo interactive");
        let ship = project.ship_preflight_payload().expect("ship");
        assert_eq!(ship["profile"], "ship");
        assert_eq!(ship["steps"][0]["name"], "full");
    }

    #[test]
    fn missing_interactive_profile_is_none() {
        let project: ProjectConfig = toml::from_str(
            r#"
name = "x"
root = "/tmp/x"
[preflight.ship]
steps = [{ name = "full", run = "echo ship" }]
"#,
        )
        .expect("parse");
        assert!(project.interactive_preflight_payload().is_none());
        assert!(project.ship_preflight_payload().is_some());
    }

    #[test]
    fn empty_interactive_steps_are_none() {
        let project: ProjectConfig = toml::from_str(
            r#"
name = "x"
root = "/tmp/x"
[preflight.interactive]
steps = []
"#,
        )
        .expect("parse");
        assert!(project.interactive_preflight_payload().is_none());
    }
}
