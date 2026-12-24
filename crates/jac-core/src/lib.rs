pub mod agent;
pub mod config;
pub mod desktop;
pub mod dfp;
pub mod job;
pub mod mcp;
pub mod microchip;
pub mod pcb_rules;
pub mod pdf;
pub mod relay;
pub mod search;
pub mod sleep;
pub mod storage;
pub mod strata;
pub mod types;
pub mod voice;
pub mod win_native;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::PanelId;

    #[test]
    fn all_panels_resolve() {
        assert_eq!(PanelId::ALL.len(), 18);
        for &p in PanelId::ALL {
            assert_eq!(PanelId::from_name(p.label()), Some(p), "failed for {:?}", p);
        }
    }

    #[test]
    fn voice_prompt_includes_local_tools_and_history() {
        let hist = vec![
            serde_json::json!({"role": "user", "content": "hey plato"}),
            serde_json::json!({"role": "assistant", "content": "hey cliff"}),
        ];
        let tools = vec![types::ToolDecl {
            name: "jac__list_dir".into(),
            description: "List entries".into(),
            parameters: serde_json::json!({"type": "object"}),
        }];
        let p = voice::build_voice_system_prompt("/home/blackmamba", &[PanelId::Pcb], &hist, &tools);
        assert!(p.contains("Black Mamba"));
        assert!(p.contains("<tools>"));
        assert!(p.contains("jac__list_dir"));
        assert!(p.contains("User: hey plato"));
        assert!(p.len() < 1500, "voice prompt should stay compact, got {} chars", p.len());
        assert_eq!(voice::parse_voice_status("listening"), types::VoiceStatus::Listening);
        assert_eq!(voice::parse_voice_status("speaking"), types::VoiceStatus::Speaking);
    }

    #[test]
    fn config_roundtrip_and_strata_discovery() {
        let cfg = config::JacConfig::load();
        let json = serde_json::to_string(&cfg).expect("serialize config");
        let back: config::JacConfig = serde_json::from_str(&json).expect("deserialize config");
        assert_eq!(cfg.editor_theme, back.editor_theme);
        assert_eq!(cfg.strata_model_path, back.strata_model_path);

        if let Some((engine, pack, tok_dir, vision)) = cfg.resolve_strata_files() {
            println!(
                "Strata discovery OK:\n  engine={}\n  pack={}\n  tok_dir={}\n  vision={:?}",
                engine.display(),
                pack.display(),
                tok_dir.display(),
                vision.as_ref().map(|p| p.display().to_string()),
            );
        } else {
            println!("Strata discovery: files not all present on default paths");
        }
    }

    #[test]
    fn turn1_effort_router_sanity() {
        assert!(matches!(strata::classify_turn1_effort("hey"), "none" | "low"));
        let complex = strata::classify_turn1_effort(
            "architect a distributed lock-free raft consensus engine in Rust with formal proof of linearizability",
        );
        assert!(matches!(complex, "medium" | "high" | "max"), "got {complex}");
    }
}
