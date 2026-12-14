use crossbeam_channel::Sender;
use jac_core::config::JacConfig;
use jac_core::types::{McpServerStatus, ModelEntry, PanelId, UiCommand};
use jac_ui::theme::JacPalette;
use parking_lot::RwLock;
use std::sync::Arc;

pub struct PanelContext<'a> {
    pub pal: &'a JacPalette,
    pub cfg: &'a Arc<RwLock<JacConfig>>,
    pub cmd_tx: &'a Sender<UiCommand>,
    pub mcp_statuses: &'a [McpServerStatus],
    pub local_models: &'a [ModelEntry],
    pub strata_loaded: bool,
    pub strata_tok_s: Option<f32>,
    pub open_panel: Option<PanelId>,
    pub open_file: Option<std::path::PathBuf>,
    pub seed_chat: Option<String>,
    pub theme_changed: Option<String>,
    pub pcb_revision: u64,
    pub cross_probe_ref: &'a mut Option<String>,
}
