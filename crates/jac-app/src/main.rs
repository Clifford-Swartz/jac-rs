#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, ResizeDirection, RichText,
    Shadow, Stroke, Vec2, ViewportCommand,
};
use egui_dock::{DockArea, DockState, TabIndex, TabViewer};
use jac_core::agent::{spawn_engine, JacEngineHandle};
use jac_core::config::JacConfig;
use jac_core::relay::{
    current_relay_status, spawn_relay_bridge_with_snapshot, timeline_item_to_wire, RelayAppAction,
    RelayBridgeHandle,
};
use jac_core::types::{EffortMode, McpServerStatus, PanelId, TimelineKind, UiCommand, UiEvent};
use jac_panels::{PanelContext, PanelDeck};
use jac_ui::chat::{ChatAction, ChatState};
use jac_ui::code_editor::{active_editor_theme, fuzzy_match_score, set_editor_theme, CodeTab, EditorThemeId};
use jac_ui::explorer::{ExplorerAction, ExplorerState};
use jac_ui::icons::{paint_icon, Icon};
use jac_ui::pdf_viewer::{PdfTab, PdfTabAction};
use jac_ui::theme::{install_system_fonts, JacPalette};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
enum RemoteCmd {
    OpenPanel(PanelId, bool),
    ClosePanel(PanelId),
    OpenFile(PathBuf),
    OpenPdf {
        path_or_device: String,
        page: Option<usize>,
        search_query: Option<String>,
        split: bool,
    },
    SetCodeScheme(String),
    QuickOpen(String),
    SimCodeMode,
    SimBuildFlash,
    SimBoardPicker,
    SimClickPicker,
    SimPartAdvisor(Option<String>),
    SimPowerBudget(Option<String>),
    SimSiliconInspector {
        device: Option<String>,
        tab: Option<String>,
        filter: Option<String>,
    },
    SimSelectBoard(String),
    SimSynthesizeChip(String),
    SimToPcb,
    FocusWindow,
    Quit,
    Restart(Option<PathBuf>),
    CrossProbe(String),
    PcbSync,
    PcbKicadDrc,
    PcbAutoRoute,
    PcbVerifyCopper { apply_to_sim: bool, restore_sim: bool },
    PcbView3d { enabled: bool, side: String },
    PcbEnclosureTest { height_mm: f32 },
    SendPrompt { prompt: String, new_chat: bool },
    NewChat,
    SelectModel(String),
    SetEffort(String),
    LoadConversation(String),
    Screenshot(Option<PathBuf>),
    Toast(String),
}

fn is_allowed_local_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"));
    let Some(authority) = rest else {
        return false;
    };
    if authority.is_empty() || authority.contains('@') || authority.contains('/') || authority.contains('?') || authority.contains('#') {
        return false;
    }
    let host = if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_bracket.split_once(']') else {
            return false;
        };
        if !tail.is_empty() && !tail.starts_with(':') {
            return false;
        }
        ipv6
    } else {
        authority.split(':').next().unwrap_or("")
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

fn spawn_control_server(
    port: u16,
    egui_ctx: egui::Context,
    state_snap: Arc<RwLock<serde_json::Value>>,
) -> crossbeam_channel::Receiver<RemoteCmd> {
    let (tx, rx) = crossbeam_channel::unbounded::<RemoteCmd>();
    std::thread::spawn(move || {
        let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) else {
            return;
        };
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            let mut reader = BufReader::new(stream);
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).is_err() {
                continue;
            }
            let mut parts = req_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("/");
            let mut content_len: usize = 0;
            let mut origin_header: Option<String> = None;
            loop {
                let mut hdr = String::new();
                if reader.read_line(&mut hdr).is_err() || hdr.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = hdr.split_once(':') {
                    let key = k.trim();
                    if key.eq_ignore_ascii_case("content-length") {
                        content_len = v.trim().parse().unwrap_or(0);
                    } else if key.eq_ignore_ascii_case("origin") {
                        origin_header = Some(v.trim().to_string());
                    }
                }
            }
            let origin_forbidden = origin_header
                .as_deref()
                .is_some_and(|orig| !is_allowed_local_origin(orig));
            let mut body_bytes = vec![0u8; content_len.min(512 * 1024)];
            if !origin_forbidden && content_len > 0 {
                let _ = reader.read_exact(&mut body_bytes);
            }
            let mut stream = reader.into_inner();
            let (status, resp_json) = if origin_forbidden {
                (
                    "403 Forbidden",
                    serde_json::json!({"ok": false, "error": "forbidden origin"}).to_string(),
                )
            } else if method == "OPTIONS" {
                ("204 No Content", String::new())
            } else if method == "GET" && (path == "/health" || path == "/state") {
                ("200 OK", state_snap.read().to_string())
            } else if method == "POST" && (path == "/cmd" || path == "/") {
                match serde_json::from_slice::<serde_json::Value>(&body_bytes) {
                    Ok(v) => {
                        let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("");
                        let parsed = match action {
                            "open_panel" => v
                                .get("panel")
                                .and_then(|x| x.as_str())
                                .and_then(PanelId::from_name)
                                .map(|pid| {
                                    let split = v.get("split").and_then(|x| x.as_bool()).unwrap_or(false);
                                    RemoteCmd::OpenPanel(pid, split)
                                }),
                            "close_panel" => v
                                .get("panel")
                                .and_then(|x| x.as_str())
                                .and_then(PanelId::from_name)
                                .map(RemoteCmd::ClosePanel),
                            "open_file" => v
                                .get("path")
                                .and_then(|x| x.as_str())
                                .map(|s| RemoteCmd::OpenFile(PathBuf::from(s))),
                            "open_pdf" => v
                                .get("path")
                                .or_else(|| v.get("device"))
                                .and_then(|x| x.as_str())
                                .map(|s| RemoteCmd::OpenPdf {
                                    path_or_device: s.to_string(),
                                    page: v.get("page").and_then(|x| x.as_u64()).map(|n| n.max(1) as usize),
                                    search_query: v.get("query").and_then(|x| x.as_str()).map(|q| q.to_string()),
                                    split: v.get("split").and_then(|x| x.as_bool()).unwrap_or(true),
                                }),
                            "set_code_scheme" => v
                                .get("scheme")
                                .and_then(|x| x.as_str())
                                .map(|s| RemoteCmd::SetCodeScheme(s.to_string())),
                            "quick_open" => Some(RemoteCmd::QuickOpen(
                                v.get("query")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                            )),
                            "sim_code_mode" => Some(RemoteCmd::SimCodeMode),
                            "sim_build_flash" => Some(RemoteCmd::SimBuildFlash),
                            "sim_board_picker" => Some(RemoteCmd::SimBoardPicker),
                            "sim_click_picker" => Some(RemoteCmd::SimClickPicker),
                            "sim_part_advisor" => Some(RemoteCmd::SimPartAdvisor(
                                v.get("device").and_then(|x| x.as_str()).map(|s| s.to_string()),
                            )),
                            "sim_power_budget" => Some(RemoteCmd::SimPowerBudget(
                                v.get("device").and_then(|x| x.as_str()).map(|s| s.to_string()),
                            )),
                            "sim_silicon_inspector" => Some(RemoteCmd::SimSiliconInspector {
                                device: v.get("device").and_then(|x| x.as_str()).map(|s| s.to_string()),
                                tab: v.get("tab").and_then(|x| x.as_str()).map(|s| s.to_string()),
                                filter: v.get("filter").and_then(|x| x.as_str()).map(|s| s.to_string()),
                            }),
                            "sim_select_board" => v
                                .get("board")
                                .and_then(|x| x.as_str())
                                .map(|s| RemoteCmd::SimSelectBoard(s.to_string())),
                            "sim_synthesize_chip" => v
                                .get("device")
                                .and_then(|x| x.as_str())
                                .map(|s| RemoteCmd::SimSynthesizeChip(s.to_string())),
                            "sim_to_pcb" => Some(RemoteCmd::SimToPcb),
                            "focus_window" => Some(RemoteCmd::FocusWindow),
                            "quit" => Some(RemoteCmd::Quit),
                            "restart" => Some(RemoteCmd::Restart(
                                v.get("path")
                                    .and_then(|x| x.as_str())
                                    .filter(|s| !s.trim().is_empty())
                                    .map(PathBuf::from),
                            )),
                            "cross_probe" => v
                                .get("refdes")
                                .and_then(|x| x.as_str())
                                .map(|s| RemoteCmd::CrossProbe(s.to_string())),
                            "pcb_sync" => Some(RemoteCmd::PcbSync),
                            "pcb_kicad_drc" => Some(RemoteCmd::PcbKicadDrc),
                            "pcb_auto_route" => Some(RemoteCmd::PcbAutoRoute),
                            "pcb_verify_copper" => Some(RemoteCmd::PcbVerifyCopper {
                                apply_to_sim: v.get("apply_to_sim").and_then(|x| x.as_bool()).unwrap_or(true),
                                restore_sim: v.get("restore_sim").and_then(|x| x.as_bool()).unwrap_or(false),
                            }),
                            "pcb_view_3d" => Some(RemoteCmd::PcbView3d {
                                enabled: v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true),
                                side: v.get("side").and_then(|x| x.as_str()).unwrap_or("iso").to_string(),
                            }),
                            "pcb_enclosure_test" => Some(RemoteCmd::PcbEnclosureTest {
                                height_mm: v.get("height_mm").and_then(|x| x.as_f64()).unwrap_or(15.0) as f32,
                            }),
                            "send_prompt" => v.get("prompt").and_then(|x| x.as_str()).map(|p| {
                                RemoteCmd::SendPrompt {
                                    prompt: p.to_string(),
                                    new_chat: v.get("new_chat").and_then(|x| x.as_bool()).unwrap_or(false),
                                }
                            }),
                            "new_chat" => Some(RemoteCmd::NewChat),
                            "select_model" => v
                                .get("model_id")
                                .and_then(|x| x.as_str())
                                .map(|s| RemoteCmd::SelectModel(s.to_string())),
                            "set_effort" => v
                                .get("effort")
                                .and_then(|x| x.as_str())
                                .map(|s| RemoteCmd::SetEffort(s.to_string())),
                            "load_conv" => v
                                .get("id")
                                .and_then(|x| x.as_str())
                                .filter(|s| !s.trim().is_empty())
                                .map(|s| RemoteCmd::LoadConversation(s.trim().to_string())),
                            "screenshot" => Some(RemoteCmd::Screenshot(
                                v.get("path")
                                    .and_then(|x| x.as_str())
                                    .filter(|s| !s.trim().is_empty())
                                    .map(PathBuf::from),
                            )),
                            "toast" => v
                                .get("message")
                                .and_then(|x| x.as_str())
                                .map(|s| RemoteCmd::Toast(s.to_string())),
                            _ => None,
                        };
                        if let Some(cmd) = parsed {
                            let _ = tx.send(cmd);
                            egui_ctx.request_repaint();
                            ("200 OK", serde_json::json!({"ok": true, "action": action}).to_string())
                        } else {
                            (
                                "400 Bad Request",
                                serde_json::json!({"ok": false, "error": format!("Invalid or unknown action: {action}")}).to_string(),
                            )
                        }
                    }
                    Err(e) => (
                        "400 Bad Request",
                        serde_json::json!({"ok": false, "error": format!("Invalid JSON: {e}")}).to_string(),
                    ),
                }
            } else {
                ("404 Not Found", serde_json::json!({"ok": false, "error": "not found"}).to_string())
            };
            let hdr = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                resp_json.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            if !resp_json.is_empty() {
                let _ = stream.write_all(resp_json.as_bytes());
            }
            let _ = stream.flush();
        }
    });
    rx
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum DockTab {
    Panel(PanelId),
    File(PathBuf),
    Pdf(PathBuf),
}

struct JacApp {
    engine: JacEngineHandle,
    pal: JacPalette,
    dock_state: DockState<DockTab>,
    chat: ChatState,
    explorer: ExplorerState,
    explorer_open: bool,
    panels: PanelDeck,
    open_files: HashMap<PathBuf, CodeTab>,
    open_pdfs: HashMap<PathBuf, PdfTab>,
    mcp_statuses: Vec<McpServerStatus>,
    current_conv_id: String,
    // Zero-wobble Activity Bar hover intent
    rail_expanded: bool,
    rail_hover_start: Option<Instant>,
    rail_leave_start: Option<Instant>,
    // Toasts
    toast: Option<(String, Instant)>,
    theme_applied: bool,
    last_code_scheme: EditorThemeId,
    // Multi-file VS Code polish: unsaved-close guard & Ctrl+P Quick Open palette
    confirm_close_file: Option<PathBuf>,
    quick_open_open: bool,
    quick_open_query: String,
    quick_open_selected: usize,
    quick_open_files: Vec<PathBuf>,
    quick_open_focus_req: bool,
    quick_open_loading: bool,
    quick_open_rx: Option<crossbeam_channel::Receiver<(u64, Vec<PathBuf>)>>,
    quick_open_gen: u64,
    // Live PCB / Schematic sync & cross-probing
    pcb_revision: u64,
    cross_probe_ref: Option<String>,
    // Localhost automation bridge (127.0.0.1:5055) + Outbound Remote Gateway (jaccode.org)
    ctrl_rx: crossbeam_channel::Receiver<RemoteCmd>,
    relay: RelayBridgeHandle,
    state_snap: Arc<RwLock<serde_json::Value>>,
    last_snap: Instant,
    snap_dirty: bool,
    last_snap_tab: Option<DockTab>,
    last_snap_msg_count: usize,
    last_snap_streaming: bool,
    pending_screenshot: Option<PathBuf>,
    last_screenshot_path: Option<String>,
    last_screenshot_ms: u64,
}

impl JacApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        install_system_fonts(&cc.egui_ctx);

        let wake_ctx = cc.egui_ctx.clone();
        let engine = spawn_engine(move || {
            wake_ctx.request_repaint();
        });

        let cfg = engine.config.read().clone();
        let pal = JacPalette::by_name(&cfg.editor_theme);
        pal.apply_to_ctx(&cc.egui_ctx);
        let initial_code_scheme = EditorThemeId::from_name(&cfg.code_color_scheme);
        set_editor_theme(initial_code_scheme);

        cc.egui_ctx.style_mut(|s| {
            s.spacing.item_spacing = Vec2::new(8.0, 6.0);
            s.spacing.button_padding = Vec2::new(8.0, 4.0);
            s.spacing.scroll.bar_width = 5.0;
            s.spacing.scroll.floating = true;
            s.interaction.tooltip_delay = 0.35;
        });

        let initial_model = cfg.active_model_id();
        let initial_effort = EffortMode::from_str(&cfg.strata_reasoning_effort);
        let initial_dir = resolve_initial_cwd(&cfg);
        let initial_cwd = initial_dir.display().to_string().replace('\\', "/");
        let explorer = ExplorerState::new(initial_dir);
        let dock_state = DockState::new(vec![DockTab::Panel(PanelId::Chat)]);
        let current_conv_id = new_conv_id();
        let mut chat = ChatState::new(initial_model.clone(), initial_effort);
        chat.local_models = jac_core::agent::discover_local_models_sync(&cfg);
        chat.cloud_models = jac_core::agent::default_cloud_models_seed(&cfg);
        chat.history_list = jac_core::storage::load_conversation_index();
        let ctrl_port: u16 = std::env::var("JAC_CONTROL_PORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(5055);
        let state_snap = Arc::new(RwLock::new(serde_json::json!({
            "ok": true,
            "app": "jac-rs",
            "control_port": ctrl_port,
            "active_panel": "Chat",
            "streaming": false,
            "active_model": initial_model,
            "effort": initial_effort.as_str(),
            "tok_s": 0.0,
            "strata_loaded": false,
        })));
        let initial_relay_snap = serde_json::json!({
            "cwd": initial_cwd,
            "activeModel": chat.active_model_id,
            "effort": chat.effort.as_str(),
            "strataLoaded": false,
            "strataTokS": 0.0,
            "streaming": false,
            "currentConvId": current_conv_id,
            "conversations": chat.history_list,
            "localModels": chat.local_models,
            "cloudModels": chat.cloud_models,
            "chatItems": [],
        });
        let ctrl_rx = spawn_control_server(ctrl_port, cc.egui_ctx.clone(), state_snap.clone());
        let relay_wake = cc.egui_ctx.clone();
        let relay = spawn_relay_bridge_with_snapshot(
            engine.config.clone(),
            initial_relay_snap,
            move || {
                relay_wake.request_repaint();
            },
        );

        Self {
            engine,
            pal,
            dock_state,
            chat,
            explorer,
            explorer_open: true,
            panels: PanelDeck::new(),
            open_files: HashMap::new(),
            open_pdfs: HashMap::new(),
            mcp_statuses: Vec::new(),
            current_conv_id,
            rail_expanded: false,
            rail_hover_start: None,
            rail_leave_start: None,
            toast: None,
            theme_applied: true,
            last_code_scheme: initial_code_scheme,
            confirm_close_file: None,
            quick_open_open: false,
            quick_open_query: String::new(),
            quick_open_selected: 0,
            quick_open_files: Vec::new(),
            quick_open_focus_req: false,
            quick_open_loading: false,
            quick_open_rx: None,
            quick_open_gen: 0,
            pcb_revision: 0,
            cross_probe_ref: None,
            ctrl_rx,
            relay,
            state_snap,
            last_snap: Instant::now() - Duration::from_secs(5),
            snap_dirty: true,
            last_snap_tab: None,
            last_snap_msg_count: 0,
            last_snap_streaming: false,
            pending_screenshot: None,
            last_screenshot_path: None,
            last_screenshot_ms: 0,
        }
    }

    fn set_theme(&mut self, ctx: &egui::Context, name: &str) {
        self.pal = JacPalette::by_name(name);
        self.pal.apply_to_ctx(ctx);
        let mut cfg = self.engine.config.read().clone();
        if cfg.editor_theme != self.pal.name {
            cfg.editor_theme = self.pal.name.to_string();
            let _ = self.engine.cmd_tx.send(UiCommand::SaveConfig(Box::new(cfg)));
        }
    }

    fn open_or_focus_tab(&mut self, tab: DockTab) {
        if let Some(loc) = self.dock_state.find_tab(&tab) {
            self.dock_state.set_active_tab(loc);
        } else {
            self.dock_state.push_to_focused_leaf(tab);
        }
    }

    /// Open a workspace panel or code file beside Chat (34% Chat left / 66% Workspace right)
    /// so users driving JAC from Chat never lose sight of the conversation.
    fn open_tab_beside_chat(&mut self, tab: DockTab) {
        if matches!(tab, DockTab::Panel(PanelId::Chat)) {
            self.open_or_focus_tab(tab);
            return;
        }
        if let Some(loc) = self.dock_state.find_tab(&tab) {
            self.dock_state.set_active_tab(loc);
            return;
        }
        let chat_loc = self.dock_state.find_tab(&DockTab::Panel(PanelId::Chat));
        let Some((chat_surf, chat_node, _)) = chat_loc else {
            self.open_or_focus_tab(tab);
            return;
        };
        // Look for an existing workspace leaf on the same surface that is NOT the Chat leaf
        let mut other_leaf: Option<egui_dock::NodeIndex> = None;
        for (idx, node) in self.dock_state[chat_surf].iter().enumerate() {
            let nidx = egui_dock::NodeIndex(idx);
            if nidx != chat_node && matches!(node, egui_dock::Node::Leaf { .. }) {
                other_leaf = Some(nidx);
                break;
            }
        }
        if let Some(target_node) = other_leaf {
            if let egui_dock::Node::Leaf { tabs, active, .. } = &mut self.dock_state[chat_surf][target_node] {
                tabs.push(tab);
                *active = TabIndex(tabs.len() - 1);
            }
        } else {
            self.dock_state[chat_surf].split_right(chat_node, 0.34, vec![tab]);
        }
    }

    /// Dock PCB / Schematic right beside the Simulator (50/50 split) so live Renode bench
    /// and live-probed KiCad copper stay simultaneously visible!
    fn open_tab_beside_sim(&mut self, tab: DockTab) {
        if let Some(loc) = self.dock_state.find_tab(&tab) {
            self.dock_state.set_active_tab(loc);
            return;
        }
        if let Some((sim_surf, sim_node, _)) = self.dock_state.find_tab(&DockTab::Panel(PanelId::Sim)) {
            self.dock_state[sim_surf].split_right(sim_node, 0.50, vec![tab]);
        } else {
            self.open_or_focus_tab(tab);
        }
    }

    fn is_pdf_path(path: &std::path::Path) -> bool {
        path.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    }

    fn open_pdf(
        &mut self,
        path: PathBuf,
        page: Option<usize>,
        search_query: Option<String>,
        beside_chat: bool,
    ) {
        let entry = self
            .open_pdfs
            .entry(path.clone())
            .or_insert_with(|| PdfTab::open(path.clone(), page));
        if let Some(p) = page {
            entry.jump_to_page(p);
        }
        if let Some(q) = search_query {
            entry.open_search_with(&q);
        }
        if beside_chat {
            self.open_tab_beside_chat(DockTab::Pdf(path));
        } else {
            self.open_or_focus_tab(DockTab::Pdf(path));
        }
    }

    fn open_file(&mut self, path: PathBuf) {
        if Self::is_pdf_path(&path) {
            self.open_pdf(path, None, None, false);
            return;
        }
        let reload = !self.open_files.get(&path).is_some_and(|t| t.dirty);
        if reload {
            self.open_files.insert(path.clone(), CodeTab::open(path.clone()));
        }
        self.open_or_focus_tab(DockTab::File(path));
    }

    fn open_file_beside_chat(&mut self, path: PathBuf) {
        if Self::is_pdf_path(&path) {
            self.open_pdf(path, None, None, true);
            return;
        }
        let reload = !self.open_files.get(&path).is_some_and(|t| t.dirty);
        if reload {
            self.open_files.insert(path.clone(), CodeTab::open(path.clone()));
        }
        self.open_tab_beside_chat(DockTab::File(path));
    }

    fn force_close_file(&mut self, path: &PathBuf) {
        self.open_files.remove(path);
        let target = DockTab::File(path.clone());
        if let Some(loc) = self.dock_state.find_tab(&target) {
            self.dock_state.remove_tab(loc);
        }
    }

    fn close_active_tab(&mut self) {
        let active = self
            .dock_state
            .find_active_focused()
            .map(|(_, tab)| tab.clone());
        let Some(tab) = active else { return };
        match tab {
            DockTab::Panel(PanelId::Chat) => {}
            DockTab::File(path) => {
                if self.open_files.get(&path).is_some_and(|f| f.dirty) {
                    self.confirm_close_file = Some(path);
                } else {
                    self.force_close_file(&path);
                }
            }
            DockTab::Pdf(path) => {
                self.open_pdfs.remove(&path);
                if let Some(loc) = self.dock_state.find_tab(&DockTab::Pdf(path)) {
                    self.dock_state.remove_tab(loc);
                }
            }
            DockTab::Panel(pid) => {
                if let Some(loc) = self.dock_state.find_tab(&DockTab::Panel(pid)) {
                    self.dock_state.remove_tab(loc);
                }
                if pid == PanelId::Sim {
                    self.panels.sim.on_tab_closed();
                }
            }
        }
    }

    fn cycle_tabs(&mut self, reverse: bool) {
        let Some((surface, node)) = self.dock_state.focused_leaf() else { return };
        let next = match &self.dock_state[surface][node] {
            egui_dock::Node::Leaf { tabs, active, .. } if tabs.len() > 1 => {
                let count = tabs.len();
                let cur = active.0;
                if reverse {
                    (cur + count - 1) % count
                } else {
                    (cur + 1) % count
                }
            }
            _ => return,
        };
        self.dock_state.set_active_tab((surface, node, TabIndex(next)));
    }

    fn open_quick_open(&mut self, query: String, egui_ctx: &egui::Context) {
        self.quick_open_open = true;
        self.quick_open_query = query;
        self.quick_open_selected = 0;
        self.quick_open_focus_req = true;

        // Immediately seed with open tabs so they are instantly reachable on frame 0
        let mut seed_files = Vec::new();
        let mut seed_seen = std::collections::HashSet::<PathBuf>::new();
        for p in self.open_files.keys() {
            if seed_seen.insert(p.clone()) {
                seed_files.push(p.clone());
            }
        }
        for p in self.open_pdfs.keys() {
            if seed_seen.insert(p.clone()) {
                seed_files.push(p.clone());
            }
        }
        self.quick_open_files = seed_files.clone();

        self.quick_open_gen = self.quick_open_gen.wrapping_add(1);
        let scan_gen = self.quick_open_gen;
        self.quick_open_loading = true;
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.quick_open_rx = Some(rx);

        let cwd = self.explorer.current_dir.clone();
        let wake = egui_ctx.clone();
        std::thread::spawn(move || {
            let mut seen = std::collections::HashSet::<PathBuf>::new();
            let mut files = Vec::new();
            for p in seed_files {
                if seen.insert(p.clone()) {
                    files.push(p);
                }
            }
            // Cached Microchip PDF datasheets (C:\pp\datasheets & ~/.jac/datasheets)
            for ds_dir in jac_core::pdf::datasheet_dirs() {
                if ds_dir.is_dir() {
                    collect_workspace_files(&ds_dir, 2, 3400, &mut seen, &mut files);
                }
            }
            // Workspace files under Explorer cwd
            collect_workspace_files(&cwd, 6, 3000, &mut seen, &mut files);
            // Saved Simulator C sketches (~/.jac/sketches)
            if let Some(home) = dirs::home_dir() {
                let sketches = home.join(".jac").join("sketches");
                if sketches.is_dir() {
                    collect_workspace_files(&sketches, 2, 3200, &mut seen, &mut files);
                }
            }
            let _ = tx.send((scan_gen, files));
            wake.request_repaint();
        });
    }

    fn poll_quick_open(&mut self) {
        if let Some(rx) = &self.quick_open_rx {
            if let Ok((scan_gen, files)) = rx.try_recv() {
                if scan_gen == self.quick_open_gen {
                    self.quick_open_files = files;
                    self.quick_open_loading = false;
                }
                self.quick_open_rx = None;
            }
        }
    }

    fn render_quick_open(&mut self, ctx: &egui::Context) {
        if !self.quick_open_open {
            return;
        }
        let pal = self.pal.clone();
        let root = self.explorer.current_dir.clone();

        // Build ranked candidate list: open files get a +35 recency boost
        let q = self.quick_open_query.clone();
        let mut ranked: Vec<(i32, PathBuf, String, bool, bool)> = Vec::new();
        for p in &self.quick_open_files {
            let rel = p
                .strip_prefix(&root)
                .map(|r| r.display().to_string())
                .unwrap_or_else(|_| p.display().to_string())
                .replace('\\', "/");
            if let Some(mut score) = fuzzy_match_score(&q, &rel) {
                let is_open = self.open_files.contains_key(p);
                let is_dirty = self.open_files.get(p).is_some_and(|f| f.dirty);
                if is_open {
                    score += 35;
                }
                ranked.push((score, p.clone(), rel, is_open, is_dirty));
            }
        }
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(&b.2)));
        ranked.truncate(14);

        if ranked.is_empty() {
            self.quick_open_selected = 0;
        } else if self.quick_open_selected >= ranked.len() {
            self.quick_open_selected = ranked.len() - 1;
        }

        // Keyboard navigation inside Quick Open
        let mut chosen: Option<PathBuf> = None;
        let mut close_me = false;
        ctx.input(|i| {
            if i.key_pressed(egui::Key::Escape) {
                close_me = true;
            } else if i.key_pressed(egui::Key::ArrowDown) && !ranked.is_empty() {
                self.quick_open_selected = (self.quick_open_selected + 1) % ranked.len();
            } else if i.key_pressed(egui::Key::ArrowUp) && !ranked.is_empty() {
                self.quick_open_selected =
                    (self.quick_open_selected + ranked.len() - 1) % ranked.len();
            } else if i.key_pressed(egui::Key::Enter) {
                if let Some((_, p, _, _, _)) = ranked.get(self.quick_open_selected) {
                    chosen = Some(p.clone());
                }
            }
        });

        // Subtle click-outside backdrop
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("quick_open_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let resp = ui.allocate_response(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha(if pal.is_light { 45 } else { 95 }),
                );
                if resp.clicked() {
                    close_me = true;
                }
            });

        let pal_w = 560.0_f32.min(screen.width() - 40.0);
        egui::Area::new(egui::Id::new("quick_open_palette"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 48.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                    .corner_radius(CornerRadius::same(8))
                    .shadow(Shadow {
                        offset: [0, 14],
                        blur: 32,
                        spread: 0,
                        color: Color32::from_black_alpha(150),
                    })
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(pal_w);

                        // Top Search Input Bar
                        egui::Frame::NONE
                            .fill(pal.bg)
                            .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.65)))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("❯").monospace().strong().size(12.5).color(pal.accent));
                                    let te = ui.add(
                                        egui::TextEdit::singleline(&mut self.quick_open_query)
                                            .hint_text("Go to file... (type filename or path, Enter to open)")
                                            .font(FontId::monospace(12.5))
                                            .frame(false)
                                            .desired_width(ui.available_width() - 46.0),
                                    );
                                    if self.quick_open_focus_req {
                                        te.request_focus();
                                        self.quick_open_focus_req = false;
                                    }
                                    ui.label(RichText::new("Ctrl+P").monospace().size(9.5).color(pal.dim));
                                });
                            });

                        ui.add_space(6.0);

                        if ranked.is_empty() {
                            ui.label(
                                RichText::new(if self.quick_open_loading {
                                    "Indexing workspace files..."
                                } else {
                                    "No matching files in workspace."
                                })
                                .size(11.5)
                                .color(pal.dim),
                            );
                        } else {
                            for (idx, (_, path, rel, is_open, is_dirty)) in ranked.iter().enumerate() {
                                let is_sel = idx == self.quick_open_selected;
                                let fname = path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or(rel.as_str());
                                let raw_dir = rel
                                    .rsplit_once('/')
                                    .map(|(d, _)| d)
                                    .unwrap_or("");
                                let max_dir_chars = 54usize.saturating_sub(fname.len()).max(18);
                                let dir_hint: String = if raw_dir.chars().count() > max_dir_chars {
                                    let tail: String = raw_dir
                                        .chars()
                                        .rev()
                                        .take(max_dir_chars.saturating_sub(1))
                                        .collect::<String>()
                                        .chars()
                                        .rev()
                                        .collect();
                                    format!("…{tail}")
                                } else {
                                    raw_dir.to_string()
                                };
                                let row_bg = if is_sel {
                                    pal.accent.gamma_multiply(0.20)
                                } else {
                                    Color32::TRANSPARENT
                                };
                                let row_resp = egui::Frame::NONE
                                    .fill(row_bg)
                                    .corner_radius(CornerRadius::same(5))
                                    .inner_margin(egui::Margin::symmetric(10, 5))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            if *is_dirty {
                                                ui.label(RichText::new("●").size(9.0).color(pal.amber));
                                            }
                                            ui.label(
                                                RichText::new(fname)
                                                    .strong()
                                                    .size(12.0)
                                                    .color(if is_sel { Color32::WHITE } else { pal.fg }),
                                            );
                                            if !dir_hint.is_empty() {
                                                ui.label(
                                                    RichText::new(dir_hint)
                                                        .monospace()
                                                        .size(10.5)
                                                        .color(pal.dim),
                                                );
                                            }
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                if *is_open {
                                                    ui.label(
                                                        RichText::new("open")
                                                            .monospace()
                                                            .size(9.5)
                                                            .color(pal.success),
                                                    );
                                                }
                                            });
                                        });
                                    })
                                    .response
                                    .interact(egui::Sense::click());
                                if row_resp.hovered() {
                                    self.quick_open_selected = idx;
                                }
                                if row_resp.clicked() {
                                    chosen = Some(path.clone());
                                }
                            }
                        }
                    });
            });

        if let Some(p) = chosen {
            self.quick_open_open = false;
            self.open_file(p);
        } else if close_me {
            self.quick_open_open = false;
        }
    }

    fn render_close_confirm(&mut self, ctx: &egui::Context) {
        let Some(path) = self.confirm_close_file.clone() else { return };
        let pal = self.pal.clone();
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();

        let mut do_save_close = false;
        let mut do_discard = false;
        let mut do_cancel = false;
        ctx.input(|i| {
            if i.key_pressed(egui::Key::Escape) {
                do_cancel = true;
            } else if i.key_pressed(egui::Key::Enter) {
                do_save_close = true;
            }
        });

        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("unsaved_confirm_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let r = ui.allocate_response(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(120));
                if r.clicked() {
                    do_cancel = true;
                }
            });

        egui::Area::new(egui::Id::new("unsaved_confirm_dialog"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(Shadow {
                        offset: [0, 12],
                        blur: 30,
                        spread: 0,
                        color: Color32::from_black_alpha(160),
                    })
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_width(390.0);
                        ui.label(
                            RichText::new(format!("Save changes to {fname}?"))
                                .strong()
                                .size(15.0)
                                .color(pal.fg),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(path.display().to_string())
                                .monospace()
                                .size(10.5)
                                .color(pal.dim),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Your changes will be lost if you close this tab without saving.")
                                .size(12.0)
                                .color(pal.dim),
                        );
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Save & Close").strong().color(Color32::WHITE),
                                    )
                                    .fill(pal.accent)
                                    .corner_radius(CornerRadius::same(5)),
                                )
                                .clicked()
                            {
                                do_save_close = true;
                            }
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("Don't Save").color(pal.error))
                                        .fill(pal.surface)
                                        .corner_radius(CornerRadius::same(5)),
                                )
                                .clicked()
                            {
                                do_discard = true;
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Cancel").clicked() {
                                    do_cancel = true;
                                }
                            });
                        });
                    });
            });

        if do_save_close {
            let saved_ok = if let Some(tab) = self.open_files.get_mut(&path) {
                tab.save();
                !tab.dirty
            } else {
                true
            };
            self.confirm_close_file = None;
            if saved_ok {
                self.force_close_file(&path);
                self.show_toast(format!("Saved & closed {fname}"));
            } else {
                self.show_toast(format!("Save failed for {fname} — tab kept open"));
            }
        } else if do_discard {
            self.confirm_close_file = None;
            self.force_close_file(&path);
        } else if do_cancel {
            self.confirm_close_file = None;
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn drain_remote_cmds(&mut self, ctx: &egui::Context) {
        while let Ok(cmd) = self.ctrl_rx.try_recv() {
            match cmd {
                RemoteCmd::OpenPanel(pid, split) => {
                    if split {
                        self.open_tab_beside_chat(DockTab::Panel(pid));
                    } else {
                        self.open_or_focus_tab(DockTab::Panel(pid));
                    }
                }
                RemoteCmd::ClosePanel(pid) => {
                    if let Some(loc) = self.dock_state.find_tab(&DockTab::Panel(pid)) {
                        self.dock_state.remove_tab(loc);
                    }
                    if pid == PanelId::Sim {
                        self.panels.sim.on_tab_closed();
                    }
                }
                RemoteCmd::OpenFile(path) => {
                    self.open_file(path);
                }
                RemoteCmd::OpenPdf {
                    path_or_device,
                    page,
                    search_query,
                    split,
                } => {
                    match jac_core::pdf::find_cached_datasheet(&path_or_device) {
                        Some(path) => {
                            self.open_pdf(path, page, search_query, split);
                        }
                        None => {
                            let p = PathBuf::from(&path_or_device);
                            if p.is_file() {
                                self.open_pdf(p, page, search_query, split);
                            } else {
                                self.show_toast(format!("Datasheet not cached yet: {path_or_device}"));
                            }
                        }
                    }
                }
                RemoteCmd::SetCodeScheme(scheme) => {
                    let id = EditorThemeId::from_name(&scheme);
                    set_editor_theme(id);
                }
                RemoteCmd::QuickOpen(query) => {
                    self.open_quick_open(query, ctx);
                }
                RemoteCmd::SimCodeMode => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.open_code_studio();
                }
                RemoteCmd::SimBuildFlash => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.open_code_studio();
                    self.panels.sim.trigger_build_and_flash(ctx.clone());
                }
                RemoteCmd::SimBoardPicker => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.open_board_picker();
                }
                RemoteCmd::SimClickPicker => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.open_click_picker(None);
                }
                RemoteCmd::SimPartAdvisor(dev) => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.open_part_advisor(dev);
                }
                RemoteCmd::SimPowerBudget(dev) => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.open_power_budget(dev);
                }
                RemoteCmd::SimSiliconInspector { device, tab, filter } => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.open_silicon_inspector(device, tab.as_deref(), filter);
                }
                RemoteCmd::SimSelectBoard(board_id) => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.select_board(ctx.clone(), &board_id);
                }
                RemoteCmd::SimSynthesizeChip(device) => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.synthesize_and_select_chip(ctx.clone(), &device);
                }
                RemoteCmd::SimToPcb => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Sim));
                    self.panels.sim.export_bench_to_pcb(ctx.clone());
                }
                RemoteCmd::FocusWindow => {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                RemoteCmd::Quit => {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                RemoteCmd::Restart(opt_path) => {
                    let target_exe = opt_path
                        .filter(|p| p.is_file())
                        .or_else(|| {
                            let cur = std::env::current_exe().ok()?;
                            let bin_name = if cfg!(windows) { "jac-rs.exe" } else { "jac-rs" };
                            let sibling = cur.parent()?.join(bin_name);
                            if sibling.is_file() {
                                Some(sibling)
                            } else {
                                Some(cur)
                            }
                        });
                    if let Some(exe) = target_exe {
                        #[cfg(windows)]
                        {
                            use std::os::windows::process::CommandExt;
                            let escaped = exe.display().to_string().replace('\'', "''");
                            let ps = format!(
                                "Start-Sleep -Milliseconds 700; Start-Process -FilePath '{escaped}'"
                            );
                            let _ = std::process::Command::new("powershell.exe")
                                .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
                                .creation_flags(0x08000000 | 0x00000200)
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .spawn();
                        }
                        #[cfg(not(windows))]
                        {
                            let escaped = exe.display().to_string().replace('\'', "'\\''");
                            let sh = format!("sleep 0.7 && '{escaped}' >/dev/null 2>&1 &");
                            let _ = std::process::Command::new("/bin/sh")
                                .args(["-c", &sh])
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .spawn();
                        }
                    }
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                RemoteCmd::CrossProbe(refdes) => {
                    self.cross_probe_ref = Some(refdes.clone());
                    self.show_toast(format!("Cross-probed {refdes}"));
                }
                RemoteCmd::PcbSync => {
                    self.pcb_revision = self.pcb_revision.wrapping_add(1);
                    self.panels.pcb.trigger_sync(ctx.clone());
                    self.panels.schematic.trigger_sync(ctx.clone());
                }
                RemoteCmd::PcbKicadDrc => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Pcb));
                    self.panels.pcb.trigger_kicad_drc(ctx.clone());
                }
                RemoteCmd::PcbAutoRoute => {
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Pcb));
                    self.panels.pcb.trigger_auto_route(ctx.clone());
                }
                RemoteCmd::PcbVerifyCopper { apply_to_sim, restore_sim } => {
                    self.open_tab_beside_sim(DockTab::Panel(PanelId::Pcb));
                    self.panels.pcb.trigger_verify_copper(ctx.clone(), apply_to_sim, restore_sim);
                }
                RemoteCmd::PcbView3d { enabled, side } => {
                    self.open_tab_beside_sim(DockTab::Panel(PanelId::Pcb));
                    self.panels.pcb.set_view_3d(ctx.clone(), enabled, &side);
                }
                RemoteCmd::PcbEnclosureTest { height_mm } => {
                    self.open_tab_beside_sim(DockTab::Panel(PanelId::Pcb));
                    self.panels.pcb.trigger_enclosure_test(ctx.clone(), height_mm);
                }
                RemoteCmd::SendPrompt { prompt, new_chat } => {
                    if new_chat {
                        self.handle_chat_action(ChatAction::NewChat);
                    }
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Chat));
                    self.handle_chat_action(ChatAction::Send {
                        prompt,
                        images: Vec::new(),
                    });
                }
                RemoteCmd::NewChat => {
                    self.handle_chat_action(ChatAction::NewChat);
                }
                RemoteCmd::SelectModel(model_id) => {
                    self.handle_chat_action(ChatAction::SelectModel(model_id));
                }
                RemoteCmd::SetEffort(eff) => {
                    self.handle_chat_action(ChatAction::CycleEffort(EffortMode::from_str(&eff)));
                }
                RemoteCmd::LoadConversation(id) => {
                    self.handle_chat_action(ChatAction::LoadConversation(id));
                }
                RemoteCmd::Screenshot(opt_path) => {
                    let out_path = opt_path.unwrap_or_else(|| {
                        jac_core::config::jac_home_dir()
                            .join("screenshots")
                            .join("jac_snap.png")
                    });
                    self.pending_screenshot = Some(out_path);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                        egui::UserData::default(),
                    ));
                    ctx.request_repaint();
                }
                RemoteCmd::Toast(msg) => {
                    self.show_toast(msg);
                }
            }
            self.snap_dirty = true;
            self.last_snap = Instant::now() - Duration::from_secs(5);
        }
    }

    fn refresh_state_snapshot(&mut self, active_tab: Option<&DockTab>) {
        let tab_changed = self.last_snap_tab.as_ref() != active_tab;
        let msg_changed = self.last_snap_msg_count != self.chat.items.len();
        let streaming_changed = self.last_snap_streaming != self.chat.streaming;
        let stream_tick = self.chat.streaming && self.last_snap.elapsed() >= Duration::from_millis(250);
        if !self.snap_dirty && !tab_changed && !msg_changed && !streaming_changed && !stream_tick {
            return;
        }
        if !self.snap_dirty && !tab_changed && self.last_snap.elapsed() < Duration::from_millis(200) {
            return;
        }
        self.snap_dirty = false;
        self.last_snap = Instant::now();
        self.last_snap_tab = active_tab.cloned();
        self.last_snap_msg_count = self.chat.items.len();
        self.last_snap_streaming = self.chat.streaming;

        let active_panel = match active_tab {
            Some(DockTab::Panel(p)) => p.label().to_string(),
            Some(DockTab::File(p)) => format!("File:{}", p.display()),
            Some(DockTab::Pdf(p)) => format!("Pdf:{}", p.display()),
            None => "None".into(),
        };
        let (pcb_comps, pcb_tracks, pcb_vias, pcb_drc, pcb_status) = self.panels.pcb.status_summary();
        let last_assistant = self
            .chat
            .items
            .iter()
            .rev()
            .find_map(|it| match &it.kind {
                TimelineKind::Assistant { text } => Some(text.chars().take(1200).collect::<String>()),
                _ => None,
            })
            .unwrap_or_default();
        let tool_count = self
            .chat
            .items
            .iter()
            .filter(|it| matches!(it.kind, TimelineKind::Tool { .. }))
            .count();
        let recent_tools: Vec<serde_json::Value> = self
            .chat
            .items
            .iter()
            .rev()
            .filter_map(|it| match &it.kind {
                TimelineKind::Tool {
                    name,
                    summary,
                    status,
                    ..
                } => Some(serde_json::json!({
                    "name": name,
                    "summary": summary,
                    "status": format!("{status:?}"),
                })),
                _ => None,
            })
            .take(10)
            .collect();
        *self.state_snap.write() = serde_json::json!({
            "ok": true,
            "app": "jac-rs",
            "active_panel": active_panel,
            "streaming": self.chat.streaming,
            "active_model": self.chat.active_model_id,
            "effort": self.chat.effort.as_str(),
            "tok_s": self.chat.strata_tok_s,
            "strata_loaded": self.chat.strata_loaded,
            "pcb_revision": self.pcb_revision,
            "cross_probe_ref": self.cross_probe_ref,
            "last_screenshot": self.last_screenshot_path,
            "last_screenshot_ms": self.last_screenshot_ms,
            "pcb": {
                "components": pcb_comps,
                "tracks": pcb_tracks,
                "vias": pcb_vias,
                "drc_violations": pcb_drc,
                "status": pcb_status,
            },
            "chat": {
                "message_count": self.chat.items.len(),
                "tool_count": tool_count,
                "recent_tools": recent_tools,
                "last_assistant_text": last_assistant,
            },
        });

        let wire_items: Vec<serde_json::Value> = self
            .chat
            .items
            .iter()
            .map(timeline_item_to_wire)
            .collect();
        *self.relay.latest_snapshot.write() = serde_json::json!({
            "cwd": self.explorer.current_dir.display().to_string().replace('\\', "/"),
            "activeModel": self.chat.active_model_id,
            "effort": self.chat.effort.as_str(),
            "strataLoaded": self.chat.strata_loaded,
            "strataTokS": self.chat.strata_tok_s,
            "streaming": self.chat.streaming,
            "currentConvId": self.current_conv_id,
            "conversations": self.chat.history_list,
            "localModels": self.chat.local_models,
            "cloudModels": self.chat.cloud_models,
            "chatItems": wire_items,
        });
    }

    fn push_relay_snapshot(&self) {
        let wire_items: Vec<serde_json::Value> = self
            .chat
            .items
            .iter()
            .map(timeline_item_to_wire)
            .collect();
        let snap = serde_json::json!({
            "cwd": self.explorer.current_dir.display().to_string().replace('\\', "/"),
            "activeModel": self.chat.active_model_id,
            "effort": self.chat.effort.as_str(),
            "strataLoaded": self.chat.strata_loaded,
            "strataTokS": self.chat.strata_tok_s,
            "streaming": self.chat.streaming,
            "currentConvId": self.current_conv_id,
            "conversations": self.chat.history_list,
            "localModels": self.chat.local_models,
            "cloudModels": self.chat.cloud_models,
            "chatItems": wire_items,
        });
        *self.relay.latest_snapshot.write() = snap.clone();
        let _ = self.relay.out_tx.send(serde_json::json!({
            "type": "machine.snapshot",
            "snapshot": snap,
        }));
    }

    fn drain_relay_actions(&mut self) {
        while let Ok(act) = self.relay.action_rx.try_recv() {
            match act {
                RelayAppAction::SendPrompt { prompt, new_chat } => {
                    if new_chat {
                        self.handle_chat_action(ChatAction::NewChat);
                    }
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Chat));
                    self.handle_chat_action(ChatAction::Send {
                        prompt,
                        images: Vec::new(),
                    });
                }
                RelayAppAction::AbortChat => {
                    self.handle_chat_action(ChatAction::Abort);
                }
                RelayAppAction::NewChat => {
                    self.handle_chat_action(ChatAction::NewChat);
                }
                RelayAppAction::LoadConversation(cid) => {
                    self.handle_chat_action(ChatAction::LoadConversation(cid));
                }
                RelayAppAction::RenameConversation { id, title } => {
                    self.handle_chat_action(ChatAction::RenameConversation { id, title });
                }
                RelayAppAction::DeleteConversation(cid) => {
                    self.handle_chat_action(ChatAction::DeleteConversation(cid));
                }
                RelayAppAction::SelectModel(mid) => {
                    self.handle_chat_action(ChatAction::SelectModel(mid));
                }
                RelayAppAction::SelectEffort(eff) => {
                    self.handle_chat_action(ChatAction::CycleEffort(EffortMode::from_str(&eff)));
                }
                RelayAppAction::OpenPanel { panel, split } => {
                    if split {
                        self.open_tab_beside_chat(DockTab::Panel(panel));
                    } else {
                        self.open_or_focus_tab(DockTab::Panel(panel));
                    }
                }
            }
            self.snap_dirty = true;
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.engine.evt_rx.try_recv() {
            self.snap_dirty = true;
            match ev {
                UiEvent::ModelsUpdated {
                    cloud,
                    local,
                    active,
                } => {
                    self.chat.cloud_models = cloud;
                    self.chat.local_models = local;
                    if !active.is_empty() {
                        self.chat.active_model_id = active;
                    }
                    self.push_relay_snapshot();
                }
                UiEvent::OpenRouterCredits { remaining, .. } => {
                    self.chat.or_remaining = Some(remaining);
                }
                UiEvent::StrataState {
                    loaded,
                    active_effort,
                    tok_s,
                } => {
                    self.chat.strata_loaded = loaded;
                    self.chat.active_effort_label = active_effort;
                    if tok_s.is_some() || !loaded {
                        self.chat.strata_tok_s = tok_s;
                    }
                    self.push_relay_snapshot();
                }
                UiEvent::StreamStart => {
                    self.chat.streaming = true;
                    if self.chat.voice_status.is_active() {
                        self.chat.voice_turn_start_idx = Some(self.chat.items.len());
                    }
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.start",
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                }
                UiEvent::ThinkingDelta(d) => {
                    self.chat.push_thinking_delta(&d);
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.thinking",
                        "delta": d,
                        "done": false,
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                }
                UiEvent::ThinkingEnd => {
                    self.chat.finish_thinking();
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.thinking",
                        "delta": "",
                        "done": true,
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                }
                UiEvent::TextDelta(d) => {
                    self.chat.push_text_delta(&d);
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.delta",
                        "delta": d,
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                }
                UiEvent::ToolUse {
                    id,
                    name,
                    summary,
                    args_json,
                } => {
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.tool",
                        "id": id,
                        "name": name,
                        "summary": summary,
                        "argsJson": args_json,
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                    self.chat.push_tool_use(id, name, summary, args_json);
                }
                UiEvent::ToolResult {
                    id,
                    content,
                    is_error,
                } => {
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.tool_result",
                        "id": id,
                        "content": content,
                        "isError": is_error,
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                    self.chat.push_tool_result(&id, content, is_error);
                    if !self.chat.items.is_empty() {
                        let _ = jac_core::storage::save_conversation(
                            &self.current_conv_id,
                            &self.explorer.current_dir.display().to_string(),
                            &self.chat.items,
                        );
                    }
                }
                UiEvent::StreamError(err) => {
                    self.chat.streaming = false;
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.error",
                        "text": err,
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                    self.chat.push_error(err);
                    if !self.chat.items.is_empty() {
                        let _ = jac_core::storage::save_conversation(
                            &self.current_conv_id,
                            &self.explorer.current_dir.display().to_string(),
                            &self.chat.items,
                        );
                        self.chat.history_list = jac_core::storage::load_conversation_index();
                    }
                }
                UiEvent::StreamDone => {
                    self.chat.streaming = false;
                    self.chat.voice_turn_start_idx = None;
                    self.chat.finish_turn();
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.done",
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                    if !self.chat.items.is_empty() {
                        let _ = jac_core::storage::save_conversation(
                            &self.current_conv_id,
                            &self.explorer.current_dir.display().to_string(),
                            &self.chat.items,
                        );
                        self.chat.history_list = jac_core::storage::load_conversation_index();
                    }
                    self.push_relay_snapshot();
                }
                UiEvent::OpenPanel(panel) => {
                    self.open_or_focus_tab(DockTab::Panel(panel));
                }
                UiEvent::ClosePanel(panel) => {
                    if panel != PanelId::Chat {
                        if let Some(loc) = self.dock_state.find_tab(&DockTab::Panel(panel)) {
                            self.dock_state.remove_tab(loc);
                        }
                        if panel == PanelId::Sim {
                            self.panels.sim.on_tab_closed();
                        }
                    }
                }
                UiEvent::OpenPanelSplit { panel, beside_chat } => {
                    if beside_chat {
                        self.open_tab_beside_chat(DockTab::Panel(panel));
                    } else {
                        self.open_or_focus_tab(DockTab::Panel(panel));
                    }
                }
                UiEvent::OpenFile { path, beside_chat } => {
                    if beside_chat {
                        self.open_file_beside_chat(path);
                    } else {
                        self.open_file(path);
                    }
                }
                UiEvent::OpenPdf {
                    path,
                    page,
                    search_query,
                    beside_chat,
                } => {
                    self.open_pdf(path, page, search_query, beside_chat);
                }
                UiEvent::SimControl { action, arg, code } => {
                    self.open_tab_beside_chat(DockTab::Panel(PanelId::Sim));
                    match action.as_str() {
                        "select_board" => {
                            if let Some(q) = arg {
                                self.panels.sim.select_board_fuzzy(ctx.clone(), &q);
                            }
                        }
                        "open_board_picker" => {
                            self.panels.sim.open_board_picker();
                        }
                        "set_view" => {
                            if let Some(m) = arg {
                                self.panels.sim.set_view_mode(&m);
                            }
                        }
                        "select_sketch" => {
                            if let Some(id) = arg {
                                self.panels.sim.select_sketch_by_id(&id);
                            }
                        }
                        "set_code" => {
                            if let Some(c) = code {
                                self.panels.sim.set_studio_code(c);
                            }
                        }
                        "build_flash" => {
                            if let Some(c) = code {
                                self.panels.sim.set_studio_code(c);
                            } else {
                                self.panels.sim.open_code_studio();
                            }
                            self.panels.sim.trigger_build_and_flash(ctx.clone());
                        }
                        _ => {}
                    }
                }
                UiEvent::SetCodeScheme(scheme) => {
                    let id = EditorThemeId::from_name(&scheme);
                    set_editor_theme(id);
                }
                UiEvent::PcbUpdated => {
                    self.pcb_revision = self.pcb_revision.wrapping_add(1);
                    self.panels.pcb.trigger_sync(ctx.clone());
                    self.panels.schematic.trigger_sync(ctx.clone());
                }
                UiEvent::PcbView3d { enabled, side } => {
                    self.open_tab_beside_chat(DockTab::Panel(PanelId::Pcb));
                    self.panels.pcb.set_view_3d(ctx.clone(), enabled, &side);
                }
                UiEvent::Toast(msg) => {
                    self.show_toast(msg);
                }
                UiEvent::McpStatusUpdated(st) => {
                    self.mcp_statuses = st;
                }
                UiEvent::ConversationRestored(items) => {
                    self.chat.items = items;
                    self.chat.streaming = false;
                    self.chat.scroll_to_bottom = true;
                    self.push_relay_snapshot();
                }
                UiEvent::VoiceState {
                    status,
                    detail,
                    rms,
                    step_ms,
                } => {
                    self.chat.voice_status = status;
                    if detail.is_some() || !status.is_active() {
                        self.chat.voice_detail = detail;
                    }
                    self.chat.voice_rms = rms;
                    if step_ms > 0.0 || !status.is_active() {
                        self.chat.voice_step_ms = step_ms;
                    }
                    if !status.is_active() {
                        self.chat.voice_turn_start_idx = None;
                        self.chat.streaming = false;
                    }
                }
                UiEvent::VoiceUserTranscript(text) => {
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.user",
                        "text": text,
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                    self.chat.push_voice_user(text);
                    if !self.chat.items.is_empty() {
                        let _ = jac_core::storage::save_conversation(
                            &self.current_conv_id,
                            &self.explorer.current_dir.display().to_string(),
                            &self.chat.items,
                        );
                        self.chat.history_list = jac_core::storage::load_conversation_index();
                    }
                    self.push_relay_snapshot();
                }
                UiEvent::VoiceBargeIn => {
                    if self.chat.streaming {
                        self.chat.push_text_delta("…");
                    }
                    self.chat.streaming = false;
                    self.chat.voice_turn_start_idx = None;
                    self.chat.finish_turn();
                    let _ = self.relay.out_tx.send(serde_json::json!({
                        "type": "chat.done",
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                    if !self.chat.items.is_empty() {
                        let _ = jac_core::storage::save_conversation(
                            &self.current_conv_id,
                            &self.explorer.current_dir.display().to_string(),
                            &self.chat.items,
                        );
                        self.chat.history_list = jac_core::storage::load_conversation_index();
                    }
                    self.push_relay_snapshot();
                }
            }
        }
    }

    fn handle_chat_action(&mut self, act: ChatAction) {
        self.snap_dirty = true;
        match act {
            ChatAction::Send { prompt, images } => {
                let _ = self.relay.out_tx.send(serde_json::json!({
                    "type": "chat.user",
                    "text": prompt,
                    "ts": jac_core::types::now_epoch_ms(),
                }));
                self.chat.push_user(prompt.clone(), images.clone());
                self.chat.streaming = true;
                // Only mount toolkits for currently visible/active leaf tabs (not unfocused background tabs),
                // preventing dormant Sim/PCB tabs from injecting ~25K tokens of schemas into non-hardware chats.
                let mut open_panels: Vec<PanelId> = Vec::new();
                for surface in self.dock_state.iter_surfaces() {
                    if let Some(tree) = surface.node_tree() {
                        for node in tree.iter() {
                            if let egui_dock::Node::Leaf { tabs, active, .. } = node {
                                if let Some(DockTab::Panel(p)) = tabs.get(active.0) {
                                    if !open_panels.contains(p) {
                                        open_panels.push(*p);
                                    }
                                }
                            }
                        }
                    }
                }
                let _ = self.engine.cmd_tx.send(UiCommand::SendPrompt {
                    prompt,
                    images,
                    cwd: self.explorer.current_dir.display().to_string(),
                    model_id: self.chat.active_model_id.clone(),
                    effort: self.chat.effort,
                    permission: self.chat.permission,
                    open_panels,
                });
            }
            ChatAction::Abort => {
                let _ = self.engine.cmd_tx.send(UiCommand::AbortStream);
                self.chat.streaming = false;
                self.chat.finish_turn();
                if !self.chat.items.is_empty() {
                    let _ = jac_core::storage::save_conversation(
                        &self.current_conv_id,
                        &self.explorer.current_dir.display().to_string(),
                        &self.chat.items,
                    );
                    self.chat.history_list = jac_core::storage::load_conversation_index();
                }
                let _ = self
                    .relay
                    .out_tx
                    .send(serde_json::json!({ "type": "chat.done" }));
                self.push_relay_snapshot();
            }
            ChatAction::NewChat => {
                self.chat.items.clear();
                self.chat.draft.clear();
                self.chat.attached_images.clear();
                self.chat.streaming = false;
                self.chat.composer_focus_req = true;
                self.current_conv_id = new_conv_id();
                self.chat.history_list = jac_core::storage::load_conversation_index();
                let _ = self.engine.cmd_tx.send(UiCommand::NewConversation);
                let _ = self
                    .relay
                    .out_tx
                    .send(serde_json::json!({ "type": "chat.cleared" }));
                self.push_relay_snapshot();
            }
            ChatAction::SelectModel(id) => {
                self.chat.active_model_id = id.clone();
                self.chat.composer_focus_req = true;
                let _ = self.engine.cmd_tx.send(UiCommand::SetModel(id));
                self.push_relay_snapshot();
            }
            ChatAction::CycleEffort(eff) => {
                self.chat.effort = eff;
                let mut cfg = self.engine.config.read().clone();
                cfg.strata_reasoning_effort = eff.as_str().to_string();
                let _ = self.engine.cmd_tx.send(UiCommand::SaveConfig(Box::new(cfg)));
                self.push_relay_snapshot();
            }
            ChatAction::CyclePermission(perm) => {
                self.chat.permission = perm;
            }
            ChatAction::LoadConversation(id) => {
                self.current_conv_id = id.clone();
                self.chat.composer_focus_req = true;
                let _ = self.engine.cmd_tx.send(UiCommand::LoadConversation(id));
            }
            ChatAction::RenameConversation { id, title } => {
                if let Err(e) = jac_core::storage::rename_conversation(&id, &title) {
                    self.show_toast(format!("Rename failed: {e}"));
                } else {
                    self.chat.history_list = jac_core::storage::load_conversation_index();
                    self.show_toast(format!("Renamed to \"{title}\""));
                    self.push_relay_snapshot();
                }
            }
            ChatAction::DeleteConversation(id) => {
                let _ = jac_core::storage::delete_conversation(&id);
                self.chat.history_list = jac_core::storage::load_conversation_index();
                if self.current_conv_id == id {
                    self.chat.items.clear();
                    self.chat.streaming = false;
                    self.chat.voice_turn_start_idx = None;
                    self.current_conv_id = new_conv_id();
                    let _ = self.engine.cmd_tx.send(UiCommand::NewConversation);
                    let _ = self
                        .relay
                        .out_tx
                        .send(serde_json::json!({ "type": "chat.cleared" }));
                }
                self.push_relay_snapshot();
            }
            ChatAction::ToggleVoice => {
                // Only mount toolkits for currently visible/active leaf tabs (not unfocused background tabs),
                // preventing dormant Sim/PCB tabs from injecting ~25K tokens of schemas into non-hardware chats.
                let mut open_panels: Vec<PanelId> = Vec::new();
                for surface in self.dock_state.iter_surfaces() {
                    if let Some(tree) = surface.node_tree() {
                        for node in tree.iter() {
                            if let egui_dock::Node::Leaf { tabs, active, .. } = node {
                                if let Some(DockTab::Panel(p)) = tabs.get(active.0) {
                                    if !open_panels.contains(p) {
                                        open_panels.push(*p);
                                    }
                                }
                            }
                        }
                    }
                }
                let _ = self.engine.cmd_tx.send(UiCommand::ToggleVoice {
                    cwd: self.explorer.current_dir.display().to_string(),
                    open_panels,
                });
            }
            ChatAction::ToggleVoiceMute => {
                let next_muted = self.chat.voice_status != jac_core::types::VoiceStatus::Muted;
                let _ = self.engine.cmd_tx.send(UiCommand::SetVoiceMuted(next_muted));
            }
            ChatAction::VoiceBargeIn => {
                let _ = self.engine.cmd_tx.send(UiCommand::VoiceBargeIn);
            }
        }
    }

    /// 8-way invisible native edge resize handles for our frameless window.
    fn handle_window_resize(&self, ctx: &egui::Context) {
        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if is_max {
            return;
        }
        let screen = ctx.screen_rect();
        let edge = 5.0_f32;
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };

        let left = pos.x <= screen.left() + edge;
        let right = pos.x >= screen.right() - edge;
        let top = pos.y <= screen.top() + edge;
        let bottom = pos.y >= screen.bottom() - edge;

        let dir = match (left, right, top, bottom) {
            (true, _, true, _) => Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe)),
            (_, true, true, _) => Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw)),
            (true, _, _, true) => Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw)),
            (_, true, _, true) => Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe)),
            (true, _, _, _) => Some((ResizeDirection::West, CursorIcon::ResizeHorizontal)),
            (_, true, _, _) => Some((ResizeDirection::East, CursorIcon::ResizeHorizontal)),
            (_, _, true, _) => Some((ResizeDirection::North, CursorIcon::ResizeVertical)),
            (_, _, _, true) => Some((ResizeDirection::South, CursorIcon::ResizeVertical)),
            _ => None,
        };

        if let Some((resize_dir, cursor)) = dir {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(ViewportCommand::BeginResize(resize_dir));
            }
        }
    }

    /// Ultra-clean 30px frameless Obsidian titlebar matching Electron JAC pixel-for-pixel.
    fn render_title_bar(&mut self, ctx: &egui::Context) {
        let pal = self.pal.clone();
        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

        egui::TopBottomPanel::top("jac_titlebar")
            .exact_height(30.0)
            .frame(egui::Frame::NONE.fill(pal.chrome))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let btn_w = 42.0_f32;
                let controls_w = btn_w * 3.0;

                // Draggable title zone (everything left of the 3 window controls)
                let drag_rect = Rect::from_min_max(
                    rect.min,
                    Pos2::new(rect.right() - controls_w, rect.bottom()),
                );
                let drag_resp = ui.interact(
                    drag_rect,
                    egui::Id::new("jac_titlebar_drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag_resp.double_clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_max));
                } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }

                // Centered title: "JAC   ~/Desktop/Projects/..."
                let short = self.explorer.short_path();
                let center = rect.center();
                let jac_galley = ui.painter().layout_no_wrap(
                    "JAC".into(),
                    FontId::proportional(11.5),
                    pal.fg.gamma_multiply(0.85),
                );
                let path_galley = ui.painter().layout_no_wrap(
                    short,
                    FontId::proportional(11.0),
                    pal.dim.gamma_multiply(0.85),
                );
                let gap = 10.0_f32;
                let hint_galley = ui.painter().layout_no_wrap(
                    "Ctrl+P".into(),
                    FontId::monospace(9.5),
                    pal.dim.gamma_multiply(0.65),
                );
                let total_w = jac_galley.size().x + gap + path_galley.size().x + gap + hint_galley.size().x;
                let pill_rect = Rect::from_center_size(
                    center,
                    Vec2::new(total_w + 22.0, (rect.height() - 6.0).max(20.0)),
                );
                let pill_resp = ui
                    .interact(pill_rect, egui::Id::new("titlebar_quick_open"), egui::Sense::click())
                    .on_hover_text("Quick Open file (Ctrl+P)");
                if pill_resp.hovered() {
                    ui.painter().rect_filled(
                        pill_rect,
                        CornerRadius::same(5),
                        pal.fg.gamma_multiply(0.06),
                    );
                    ui.painter().rect_stroke(
                        pill_rect,
                        CornerRadius::same(5),
                        Stroke::new(1.0_f32, pal.border),
                        egui::StrokeKind::Inside,
                    );
                }
                if pill_resp.clicked() {
                    self.open_quick_open(String::new(), ctx);
                }
                let start_x = center.x - total_w * 0.5;
                ui.painter().galley(
                    Pos2::new(start_x, center.y - jac_galley.size().y * 0.5),
                    jac_galley.clone(),
                    pal.fg,
                );
                ui.painter().galley(
                    Pos2::new(
                        start_x + jac_galley.size().x + gap,
                        center.y - path_galley.size().y * 0.5,
                    ),
                    path_galley.clone(),
                    pal.dim,
                );
                ui.painter().galley(
                    Pos2::new(
                        start_x + jac_galley.size().x + gap + path_galley.size().x + gap,
                        center.y - hint_galley.size().y * 0.5,
                    ),
                    hint_galley,
                    pal.dim,
                );

                // Subtle Strata & Remote Gateway live indicators
                let mut right_cursor_x = rect.right() - controls_w - 14.0;
                let relay_st = current_relay_status();
                if relay_st.enabled {
                    let r_col = if relay_st.connected { pal.success } else { pal.amber };
                    let r_lbl = if relay_st.connected { "Remote" } else { "Remote…" };
                    let rg = ui.painter().layout_no_wrap(r_lbl.into(), FontId::proportional(10.5), r_col);
                    let pill_w = rg.size().x + 20.0;
                    let pill_r = Rect::from_min_size(
                        Pos2::new(right_cursor_x - pill_w, center.y - 10.0),
                        Vec2::new(pill_w, 20.0),
                    );
                    let r_resp = ui
                        .interact(pill_r, egui::Id::new("titlebar_remote_pill"), egui::Sense::click())
                        .on_hover_text(format!("Remote Gateway: {} ({})", relay_st.state_label, relay_st.endpoint));
                    if r_resp.hovered() {
                        ui.painter().rect_filled(pill_r, CornerRadius::same(5), pal.fg.gamma_multiply(0.07));
                    }
                    ui.painter().circle_filled(Pos2::new(pill_r.left() + 6.0, center.y), 2.8, r_col);
                    ui.painter().galley(
                        Pos2::new(pill_r.left() + 13.0, center.y - rg.size().y * 0.5),
                        rg,
                        r_col,
                    );
                    if r_resp.clicked() {
                        self.open_or_focus_tab(DockTab::Panel(PanelId::Settings));
                    }
                    right_cursor_x -= pill_w + 8.0;
                }
                if self.chat.strata_loaded {
                    let mid_low = self.chat.active_model_id.to_lowercase();
                    let rt_name = if mid_low.contains("glimmer") {
                        "W4A8"
                    } else if mid_low.ends_with(".gguf") {
                        "Local"
                    } else {
                        "Strata"
                    };
                    let lbl = match self.chat.strata_tok_s {
                        Some(t) if t > 0.1 => format!("{rt_name} · {:.0} tok/s", t),
                        _ => format!("{rt_name} live"),
                    };
                    let g = ui.painter().layout_no_wrap(lbl, FontId::proportional(10.5), pal.success);
                    let rx = right_cursor_x - g.size().x - 4.0;
                    ui.painter().circle_filled(Pos2::new(rx - 7.0, center.y), 2.8, pal.success);
                    ui.painter().galley(Pos2::new(rx, center.y - g.size().y * 0.5), g, pal.success);
                }

                // Minimalist Windows window controls: Minimize, Maximize/Restore, Close
                let controls = [
                    (0, Icon::Minimize, false, "Minimize"),
                    (1, Icon::Maximize, false, if is_max { "Restore" } else { "Maximize" }),
                    (2, Icon::Close, true, "Close"),
                ];
                for (i, icon, is_close, tip) in controls {
                    let x0 = rect.right() - controls_w + (i as f32) * btn_w;
                    let br = Rect::from_min_size(Pos2::new(x0, rect.top()), Vec2::new(btn_w, rect.height()));
                    let r = ui
                        .interact(br, egui::Id::new(("win_ctrl", i)), egui::Sense::click())
                        .on_hover_text(tip);
                    if r.hovered() {
                        let bg = if is_close {
                            Color32::from_rgb(196, 43, 28)
                        } else {
                            pal.fg.gamma_multiply(0.08)
                        };
                        ui.painter().rect_filled(br, CornerRadius::ZERO, bg);
                    }
                    let fg = if r.hovered() && is_close {
                        Color32::WHITE
                    } else if r.hovered() {
                        pal.fg
                    } else {
                        pal.dim
                    };
                    paint_icon(ui.painter(), icon, br.center(), 10.5, fg);
                    if r.clicked() {
                        match i {
                            0 => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                            1 => ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_max)),
                            2 => ctx.send_viewport_cmd(ViewportCommand::Close),
                            _ => {}
                        }
                    }
                }

                // Subtle bottom hairline
                ui.painter()
                    .hline(rect.x_range(), rect.bottom(), Stroke::new(1.0_f32, pal.border));
            });
    }

    /// Zero-wobble Activity Bar:
    /// Fixed 46px deepest-obsidian (#08090D) slot + floating 196px overlay Area on hover.
    fn render_activity_bar(&mut self, ctx: &egui::Context, active_panel: Option<PanelId>) {
        let pal = self.pal.clone();
        let mut clicked_panel: Option<PanelId> = None;
        let mut toggle_explorer = false;

        let slot_w = 46.0_f32;
        let expanded_w = 196.0_f32;
        let top_y = 30.0_f32;

        // 1. Fixed 46px layout slot (never changes width -> 0px layout wobble!)
        let slot_resp = egui::SidePanel::left("activity_slot")
            .exact_width(slot_w)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(pal.rail)
                    .inner_margin(egui::Margin::symmetric(6, 8)),
            )
            .show(ctx, |ui| {
                if !self.rail_expanded {
                    self.draw_rail_items(
                        ui,
                        &pal,
                        false,
                        active_panel,
                        &mut toggle_explorer,
                        &mut clicked_panel,
                    );
                }
                let r = ui.max_rect();
                ui.painter()
                    .vline(r.right(), r.y_range(), Stroke::new(1.0_f32, pal.border));
            });

        // 2. Hover-intent state machine (110ms open, 140ms close, left-edge forgiveness x <= 6)
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let slot_rect = slot_resp.response.rect;
        let overlay_rect = Rect::from_min_max(
            Pos2::new(0.0, top_y),
            Pos2::new(expanded_w, slot_rect.bottom().max(top_y + 200.0)),
        );
        let in_trigger = pointer.map_or(false, |p| p.y >= top_y && (p.x <= slot_w || p.x <= 6.0));
        let in_overlay = pointer.map_or(false, |p| overlay_rect.contains(p));

        let now = Instant::now();
        if self.rail_expanded {
            if in_overlay || in_trigger {
                self.rail_leave_start = None;
            } else {
                let start = *self.rail_leave_start.get_or_insert(now);
                if now.duration_since(start) >= Duration::from_millis(140) {
                    self.rail_expanded = false;
                    self.rail_leave_start = None;
                } else {
                    ctx.request_repaint_after(Duration::from_millis(25));
                }
            }
        } else if in_trigger {
            let start = *self.rail_hover_start.get_or_insert(now);
            if now.duration_since(start) >= Duration::from_millis(110) {
                self.rail_expanded = true;
                self.rail_hover_start = None;
                self.rail_leave_start = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(25));
            }
        } else {
            self.rail_hover_start = None;
        }

        // 3. Floating Overlay Drawer (does not shift Explorer or Dock!)
        if self.rail_expanded {
            egui::Area::new(egui::Id::new("activity_overlay"))
                .order(egui::Order::Foreground)
                .fixed_pos(Pos2::new(0.0, top_y))
                .show(ctx, |ui| {
                    let h = (ctx.screen_rect().height() - top_y).max(200.0);
                    egui::Frame::NONE
                        .fill(pal.rail)
                        .stroke(Stroke::new(1.0_f32, pal.border_strong))
                        .shadow(Shadow {
                            offset: [10, 0],
                            blur: 26,
                            spread: 0,
                            color: Color32::from_black_alpha(if pal.is_light { 30 } else { 130 }),
                        })
                        .inner_margin(egui::Margin::symmetric(6, 8))
                        .show(ui, |ui| {
                            ui.set_width(expanded_w - 14.0);
                            ui.set_min_height(h - 16.0);
                            self.draw_rail_items(
                                ui,
                                &pal,
                                true,
                                active_panel,
                                &mut toggle_explorer,
                                &mut clicked_panel,
                            );
                        });
                });
        }

        if toggle_explorer {
            self.explorer_open = !self.explorer_open;
            self.rail_expanded = false;
        }
        if let Some(pid) = clicked_panel {
            if pid == PanelId::Browser {
                self.open_tab_beside_chat(DockTab::Panel(pid));
            } else {
                self.open_or_focus_tab(DockTab::Panel(pid));
            }
            self.rail_expanded = false;
        }
    }

    fn draw_rail_items(
        &self,
        ui: &mut egui::Ui,
        pal: &JacPalette,
        expanded: bool,
        active_panel: Option<PanelId>,
        toggle_explorer: &mut bool,
        clicked_panel: &mut Option<PanelId>,
    ) {
        let draw_btn = |ui: &mut egui::Ui, icon: Icon, label: &str, active: bool| -> bool {
            let h = 32.0_f32;
            let w = if expanded { ui.available_width() } else { 34.0 };
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
            let bg = if active {
                pal.accent.gamma_multiply(0.16)
            } else if resp.hovered() {
                pal.surface
            } else {
                Color32::TRANSPARENT
            };
            ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
            if active {
                let bar = Rect::from_min_size(
                    Pos2::new(rect.left() + 1.0, rect.top() + 7.0),
                    Vec2::new(2.5, rect.height() - 14.0),
                );
                ui.painter().rect_filled(bar, CornerRadius::same(2), pal.accent);
            }
            let icon_col = if active {
                pal.accent
            } else if resp.hovered() {
                pal.fg
            } else {
                pal.dim
            };
            let text_col = if active || resp.hovered() {
                pal.fg
            } else {
                pal.dim
            };
            let icon_pos = Pos2::new(rect.left() + 17.0, rect.center().y);
            paint_icon(ui.painter(), icon, icon_pos, 15.0, icon_col);
            if expanded {
                ui.painter().text(
                    Pos2::new(rect.left() + 36.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(12.2),
                    text_col,
                );
            }
            if expanded {
                resp.clicked()
            } else {
                resp.on_hover_text(label).clicked()
            }
        };

        let draw_sep = |ui: &mut egui::Ui| {
            ui.add_space(4.0);
            let r = ui.available_rect_before_wrap();
            ui.painter().hline(
                (r.left() + 5.0)..=(r.right() - 5.0),
                ui.cursor().top(),
                Stroke::new(1.0_f32, pal.border),
            );
            ui.add_space(5.0);
        };

        let total_h = ui.available_height();
        let bottom_h = 74.0_f32;
        let top_h = (total_h - bottom_h).max(160.0);

        egui::ScrollArea::vertical()
            .id_salt(if expanded { "rail_scroll_exp" } else { "rail_scroll_min" })
            .max_height(top_h)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;

                if draw_btn(ui, Icon::Chat, "Chat", active_panel == Some(PanelId::Chat)) {
                    *clicked_panel = Some(PanelId::Chat);
                }
                if draw_btn(ui, Icon::Browser, "Browser", active_panel == Some(PanelId::Browser)) {
                    *clicked_panel = Some(PanelId::Browser);
                }
                if draw_btn(ui, Icon::Explorer, "Explorer (Ctrl+B)", self.explorer_open) {
                    *toggle_explorer = true;
                }
                draw_sep(ui);

                let core_group = [
                    (PanelId::Projects, Icon::Projects, "Projects"),
                    (PanelId::Workflow, Icon::Workflow, "Workflow"),
                    (PanelId::Models, Icon::Models, "Local Models"),
                    (PanelId::Music, Icon::Music, "Music"),
                    (PanelId::Mcp, Icon::Mcp, "MCP Servers"),
                ];
                for (id, icon, lbl) in core_group {
                    if draw_btn(ui, icon, lbl, active_panel == Some(id)) {
                        *clicked_panel = Some(id);
                    }
                }
                draw_sep(ui);

                let studio_group = [
                    (PanelId::Pcb, Icon::Pcb, "PCB"),
                    (PanelId::Schematic, Icon::Schematic, "Schematic"),
                    (PanelId::Sim, Icon::Sim, "Simulator"),
                    (PanelId::Cad, Icon::Cad, "CAD"),
                    (PanelId::Capture, Icon::Capture, "Audio Capture"),
                    (PanelId::Stocks, Icon::Stocks, "Stocks"),
                    (PanelId::Neuro, Icon::Neuro, "Steering & Surgery"),
                    (PanelId::Zeldovich, Icon::Zeldovich, "Zeldovich"),
                    (PanelId::Vesuvius, Icon::Vesuvius, "Vesuvius"),
                ];
                for (id, icon, lbl) in studio_group {
                    if draw_btn(ui, icon, lbl, active_panel == Some(id)) {
                        *clicked_panel = Some(id);
                    }
                }
            });

        // Pin Setup & Settings cleanly at the bottom (matching Electron JAC)
        let rem = (ui.available_height() - 70.0).max(4.0);
        ui.add_space(rem);
        ui.spacing_mut().item_spacing.y = 3.0;
        if draw_btn(ui, Icon::Setup, "Setup", active_panel == Some(PanelId::Setup)) {
            *clicked_panel = Some(PanelId::Setup);
        }
        if draw_btn(
            ui,
            Icon::Settings,
            "Settings (Ctrl+,)",
            active_panel == Some(PanelId::Settings),
        ) {
            *clicked_panel = Some(PanelId::Settings);
        }
    }
}

struct JacTabViewer<'a> {
    pal: &'a JacPalette,
    cfg: &'a std::sync::Arc<parking_lot::RwLock<JacConfig>>,
    cmd_tx: &'a crossbeam_channel::Sender<UiCommand>,
    chat: &'a mut ChatState,
    panels: &'a mut PanelDeck,
    open_files: &'a mut HashMap<PathBuf, CodeTab>,
    open_pdfs: &'a mut HashMap<PathBuf, PdfTab>,
    open_paths: Vec<PathBuf>,
    focused_tab: Option<DockTab>,
    mcp_statuses: &'a [McpServerStatus],
    chat_action: Option<ChatAction>,
    open_panel: Option<PanelId>,
    open_file: Option<PathBuf>,
    confirm_close_file: Option<PathBuf>,
    seed_chat: Option<String>,
    theme_changed: Option<String>,
    pcb_revision: u64,
    cross_probe_ref: &'a mut Option<String>,
}

impl<'a> TabViewer for JacTabViewer<'a> {
    type Tab = DockTab;

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        match tab {
            DockTab::Panel(id) => id.label().into(),
            DockTab::File(path) => {
                if let Some(f) = self.open_files.get(path) {
                    f.title_among(&self.open_paths).into()
                } else {
                    path.file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("file")
                        .into()
                }
            }
            DockTab::Pdf(path) => {
                if let Some(pdf) = self.open_pdfs.get(path) {
                    pdf.title().into()
                } else {
                    path.file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Datasheet.pdf")
                        .into()
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        match tab {
            DockTab::Panel(PanelId::Chat) => {
                if let Some(act) = self.chat.ui(ui, self.pal) {
                    self.chat_action = Some(act);
                }
            }
            DockTab::Panel(panel_id) => {
                let mut pctx = PanelContext {
                    pal: self.pal,
                    cfg: self.cfg,
                    cmd_tx: self.cmd_tx,
                    mcp_statuses: self.mcp_statuses,
                    local_models: &self.chat.local_models,
                    strata_loaded: self.chat.strata_loaded,
                    strata_tok_s: self.chat.strata_tok_s,
                    open_panel: None,
                    open_file: None,
                    seed_chat: None,
                    theme_changed: None,
                    pcb_revision: self.pcb_revision,
                    cross_probe_ref: self.cross_probe_ref,
                };
                self.panels.ui(*panel_id, ui, &mut pctx);
                if pctx.open_panel.is_some() {
                    self.open_panel = pctx.open_panel;
                }
                if pctx.open_file.is_some() {
                    self.open_file = pctx.open_file;
                }
                if pctx.seed_chat.is_some() {
                    self.seed_chat = pctx.seed_chat;
                }
                if pctx.theme_changed.is_some() {
                    self.theme_changed = pctx.theme_changed;
                }
            }
            DockTab::File(path) => {
                let is_focused = self.focused_tab.as_ref() == Some(&DockTab::File(path.clone()));
                if let Some(file_tab) = self.open_files.get_mut(path) {
                    file_tab.ui(ui, self.pal, is_focused);
                } else {
                    ui.label("File closed");
                }
            }
            DockTab::Pdf(path) => {
                if let Some(pdf_tab) = self.open_pdfs.get_mut(path) {
                    if let Some(act) = pdf_tab.ui(ui, self.pal) {
                        match act {
                            PdfTabAction::AskPlato(prompt) => {
                                self.seed_chat = Some(prompt);
                            }
                        }
                    }
                } else {
                    ui.label("PDF closed");
                }
            }
        }
    }

    fn scroll_bars(&self, tab: &Self::Tab) -> [bool; 2] {
        // Every tab manages its own internal ScrollArea or pan/zoom canvas except Vesuvius.
        // Leaving egui_dock's default [true, true] wraps Chat/Code/Canvas tabs in an outer
        // ScrollArea that causes empty-chat scroll-wheel wobble and double-scroll fighting.
        match tab {
            DockTab::Panel(PanelId::Vesuvius) => [false, true],
            _ => [false, false],
        }
    }

    fn closeable(&mut self, tab: &mut Self::Tab) -> bool {
        !matches!(tab, DockTab::Panel(PanelId::Chat))
    }

    fn on_close(&mut self, tab: &mut Self::Tab) -> bool {
        match tab {
            DockTab::File(path) => {
                if self.open_files.get(path).is_some_and(|f| f.dirty) {
                    self.confirm_close_file = Some(path.clone());
                    return false;
                }
                self.open_files.remove(path);
            }
            DockTab::Pdf(path) => {
                self.open_pdfs.remove(path);
            }
            DockTab::Panel(PanelId::Sim) => {
                self.panels.sim.on_tab_closed();
            }
            _ => {}
        }
        true
    }
}

impl eframe::App for JacApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.theme_applied {
            self.pal.apply_to_ctx(ctx);
            self.theme_applied = true;
        }

        // Drain async engine events, background quick-open scans, localhost (:5055) & remote relay commands
        self.drain_events(ctx);
        self.drain_remote_cmds(ctx);
        self.drain_relay_actions();
        self.poll_quick_open();

        // Frameless native edge-resize handles
        self.handle_window_resize(ctx);

        // Global shortcuts (VS Code multi-file + workspace navigation)
        let mut trig_quick_open = false;
        let mut trig_close_tab = false;
        let mut trig_cycle_tab: Option<bool> = None;
        ctx.input(|i| {
            if i.modifiers.command && i.key_pressed(egui::Key::B) {
                self.explorer_open = !self.explorer_open;
            }
            if i.modifiers.command && i.key_pressed(egui::Key::Comma) {
                self.open_or_focus_tab(DockTab::Panel(PanelId::Settings));
            }
            if i.modifiers.command && i.key_pressed(egui::Key::P) {
                trig_quick_open = true;
            }
            if i.modifiers.command && i.key_pressed(egui::Key::W) {
                trig_close_tab = true;
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::Tab) {
                trig_cycle_tab = Some(i.modifiers.shift);
            }
            if i.key_pressed(egui::Key::Escape) && !self.quick_open_open && self.confirm_close_file.is_none() {
                if self.chat.renaming_conv_id.is_some() {
                    self.chat.renaming_conv_id = None;
                    self.chat.rename_draft.clear();
                } else {
                    self.chat.history_open = false;
                    self.chat.model_picker_open = false;
                    self.rail_expanded = false;
                }
            }
        });
        if trig_quick_open {
            if self.quick_open_open {
                self.quick_open_open = false;
            } else {
                self.open_quick_open(String::new(), ctx);
            }
        }
        if trig_close_tab && !self.quick_open_open && self.confirm_close_file.is_none() {
            self.close_active_tab();
        }
        if let Some(reverse) = trig_cycle_tab {
            if !self.quick_open_open && self.confirm_close_file.is_none() {
                self.cycle_tabs(reverse);
            }
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::N)) {
            self.handle_chat_action(ChatAction::NewChat);
            self.open_or_focus_tab(DockTab::Panel(PanelId::Chat));
        }

        // Compute active focused tab ONCE per frame (zero DockState clones!)
        let active_tab: Option<DockTab> = self
            .dock_state
            .find_active_focused()
            .map(|(_, t)| t.clone())
            .or_else(|| self.dock_state.iter_all_tabs().next().map(|(_, t)| t.clone()));
        let active_panel: Option<PanelId> = match &active_tab {
            Some(DockTab::Panel(p)) => Some(*p),
            _ => None,
        };
        self.refresh_state_snapshot(active_tab.as_ref());

        // 1. Frameless unified 30px obsidian titlebar
        self.render_title_bar(ctx);

        // 2. Zero-wobble Activity Bar (46px fixed slot + floating hover overlay)
        self.render_activity_bar(ctx, active_panel);

        // 3. Resizable File Explorer sidebar
        let mut explorer_action = None;
        if self.explorer_open {
            let pal = self.pal.clone();
            egui::SidePanel::left("jac_explorer")
                .default_width(232.0)
                .min_width(172.0)
                .max_width(420.0)
                .resizable(true)
                .frame(egui::Frame::NONE.fill(pal.chrome))
                .show(ctx, |ui| {
                    explorer_action = self.explorer.ui(ui, &pal);
                    let r = ui.max_rect();
                    ui.painter()
                        .vline(r.right(), r.y_range(), Stroke::new(1.0_f32, pal.border));
                });
        }
        if let Some(act) = explorer_action {
            match act {
                ExplorerAction::OpenFile(p) => self.open_file(p),
                ExplorerAction::StartChatInFolder(dir) => {
                    let mut cfg = self.engine.config.read().clone();
                    cfg.last_cwd = dir.display().to_string();
                    let _ = self.engine.cmd_tx.send(UiCommand::SaveConfig(Box::new(cfg)));
                    self.handle_chat_action(ChatAction::NewChat);
                    self.open_or_focus_tab(DockTab::Panel(PanelId::Chat));
                }
                ExplorerAction::CwdChanged(dir) => {
                    let mut cfg = self.engine.config.read().clone();
                    cfg.last_cwd = dir.display().to_string();
                    let _ = self.engine.cmd_tx.send(UiCommand::SaveConfig(Box::new(cfg)));
                }
            }
        }

        // 4. Main Dock Area (Chat + all 15 panels + open CodeTabs)
        let mut pending_chat_action = None;
        let mut pending_open_panel = None;
        let mut pending_open_file = None;
        let mut pending_confirm_close = None;
        let mut pending_seed_chat = None;
        let mut pending_theme = None;

        let pal = self.pal.clone();
        let dock_style = pal.dock_style(ctx);
        let open_paths: Vec<PathBuf> = self.open_files.keys().cloned().collect();
        let focused_tab = active_tab;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(pal.bg))
            .show(ctx, |ui| {
                let mut viewer = JacTabViewer {
                    pal: &pal,
                    cfg: &self.engine.config,
                    cmd_tx: &self.engine.cmd_tx,
                    chat: &mut self.chat,
                    panels: &mut self.panels,
                    open_files: &mut self.open_files,
                    open_pdfs: &mut self.open_pdfs,
                    open_paths,
                    focused_tab,
                    mcp_statuses: &self.mcp_statuses,
                    chat_action: None,
                    open_panel: None,
                    open_file: None,
                    confirm_close_file: None,
                    seed_chat: None,
                    theme_changed: None,
                    pcb_revision: self.pcb_revision,
                    cross_probe_ref: &mut self.cross_probe_ref,
                };
                DockArea::new(&mut self.dock_state)
                    .style(dock_style)
                    .show_leaf_collapse_buttons(false)
                    .show_leaf_close_all_buttons(false)
                    .show_inside(ui, &mut viewer);

                pending_chat_action = viewer.chat_action;
                pending_open_panel = viewer.open_panel;
                pending_open_file = viewer.open_file;
                pending_confirm_close = viewer.confirm_close_file;
                pending_seed_chat = viewer.seed_chat;
                pending_theme = viewer.theme_changed;
            });

        if let Some(act) = pending_chat_action {
            self.handle_chat_action(act);
        }
        if let Some(pid) = pending_open_panel {
            if matches!(pid, PanelId::Pcb)
                && self.dock_state.find_tab(&DockTab::Panel(PanelId::Sim)).is_some()
            {
                self.open_tab_beside_sim(DockTab::Panel(pid));
            } else {
                self.open_or_focus_tab(DockTab::Panel(pid));
            }
            if matches!(pid, PanelId::Pcb | PanelId::Schematic) {
                self.pcb_revision = self.pcb_revision.wrapping_add(1);
                self.panels.pcb.trigger_sync(ctx.clone());
                self.panels.schematic.trigger_sync(ctx.clone());
            }
        }
        if let Some(path) = pending_open_file {
            self.open_file(path);
        }
        if let Some(dirty_path) = pending_confirm_close {
            self.confirm_close_file = Some(dirty_path);
        }
        if let Some(seed) = pending_seed_chat {
            self.chat.draft = seed;
            self.open_or_focus_tab(DockTab::Panel(PanelId::Chat));
        }
        if let Some(theme_name) = pending_theme {
            self.set_theme(ctx, &theme_name);
        }

        // VS Code Multi-File Overlays: Ctrl+P Quick Open & Unsaved-Changes Close Guard
        self.render_quick_open(ctx);
        self.render_close_confirm(ctx);

        // Persist code-editor color scheme changes triggered from any CodeTab or Simulator Code Studio
        let cur_code_scheme = active_editor_theme();
        if cur_code_scheme != self.last_code_scheme {
            self.last_code_scheme = cur_code_scheme;
            let mut cfg = self.engine.config.read().clone();
            if cfg.code_color_scheme != cur_code_scheme.name() {
                cfg.code_color_scheme = cur_code_scheme.name().to_string();
                let _ = self.engine.cmd_tx.send(UiCommand::SaveConfig(Box::new(cfg)));
            }
            self.show_toast(format!("Code color scheme: {}", cur_code_scheme.name()));
        }

        // 5. Whisper-quiet corner Mini-Music Pill (when Music panel isn't focused)
        if active_panel != Some(PanelId::Music) {
            let mut open_music = false;
            egui::Area::new(egui::Id::new("mini_music_pill"))
                .order(egui::Order::Middle)
                .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -14.0))
                .show(ctx, |ui| {
                    if self.panels.mini_music_ui(ui, &pal) {
                        open_music = true;
                    }
                });
            if open_music {
                self.open_or_focus_tab(DockTab::Panel(PanelId::Music));
            }
        }

        // 6. Floating Toast Banner
        if let Some((msg, when)) = self.toast.clone() {
            let age = when.elapsed().as_secs_f32();
            if age > 3.8 {
                self.toast = None;
            } else {
                let alpha = if age > 3.2 {
                    ((3.8 - age) / 0.6).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                egui::Area::new(egui::Id::new("jac_toast"))
                    .order(egui::Order::Foreground)
                    .anchor(Align2::RIGHT_TOP, Vec2::new(-16.0, 40.0))
                    .show(ctx, |ui| {
                        let frame = egui::Frame::NONE
                            .fill(pal.surface.gamma_multiply(alpha))
                            .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(alpha)))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(12, 8));
                        frame.show(ui, |ui| {
                            ui.label(
                                RichText::new(&msg)
                                    .size(12.0)
                                    .color(pal.fg.gamma_multiply(alpha)),
                            );
                        });
                    });
                ctx.request_repaint_after(Duration::from_millis(60));
            }
        }

        // Save GPU framebuffer screenshot requested via :5055 {"action": "screenshot"}
        if self.pending_screenshot.is_some() {
            let shot = ctx.input(|i| {
                i.raw.events.iter().find_map(|ev| match ev {
                    egui::Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
            });
            if let Some(img) = shot {
                if let Some(out_path) = self.pending_screenshot.take() {
                    let w = img.width() as u32;
                    let h = img.height() as u32;
                    let raw = img.as_raw().to_vec();
                    let out_disp = out_path.display().to_string();
                    self.last_screenshot_path = Some(out_disp);
                    self.last_screenshot_ms = jac_core::types::now_epoch_ms();
                    self.snap_dirty = true;
                    // Encode PNG off the UI render thread so 4K/ultrawide captures never stutter egui
                    std::thread::spawn(move || {
                        if let Some(parent) = out_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if let Some(buf) = image::RgbaImage::from_raw(w, h, raw) {
                            let tmp = out_path.with_extension("tmp.png");
                            if buf.save(&tmp).is_ok() {
                                let _ = std::fs::rename(&tmp, &out_path);
                            }
                        }
                    });
                }
            } else {
                // Keep repainting briefly until wgpu delivers the Event::Screenshot frame
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }

        // Crisp 1px outer border when un-maximized
        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if !is_max {
            let screen = ctx.screen_rect();
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("jac_window_border"),
            ))
            .rect_stroke(
                screen,
                CornerRadius::ZERO,
                Stroke::new(1.0_f32, pal.border_strong),
                egui::StrokeKind::Inside,
            );
        }
    }

    fn on_exit(&mut self) {
        self.panels.sim.stop_engine();
        jac_core::job::terminate_global_job();
    }
}

impl Drop for JacApp {
    fn drop(&mut self) {
        self.panels.sim.stop_engine();
        jac_core::job::terminate_global_job();
    }
}

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn load_app_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some(egui::IconData {
        rgba: rgba.into_raw(),
        width: w,
        height: h,
    })
}

fn collect_workspace_files(
    dir: &std::path::Path,
    max_depth: usize,
    limit: usize,
    seen: &mut std::collections::HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    if out.len() >= limit || max_depth == 0 {
        return;
    }
    // Breadth-first scan so shallow workspace/project files are always indexed before deep subdirectories
    let mut queue = std::collections::VecDeque::<(PathBuf, usize)>::new();
    queue.push_back((dir.to_path_buf(), 0));

    while let Some((cur_dir, depth)) = queue.pop_front() {
        if out.len() >= limit || depth >= max_depth {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&cur_dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());

        for entry in entries {
            if out.len() >= limit {
                break;
            }
            let path = entry.path();
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if name_s.starts_with('.') && name_s != ".env" && name_s != ".github" {
                continue;
            }
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if jac_core::search::should_skip_search_dir(&name_s)
                    || matches!(
                        name_s.as_ref(),
                        "Downloads" | "Music" | "Pictures" | "Videos" | "snap"
                    )
                {
                    continue;
                }
                if depth + 1 < max_depth {
                    queue.push_back((path, depth + 1));
                }
            } else if ft.is_file() {
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let skip_bin = matches!(
                    ext.as_str(),
                    "elf"
                        | "hex"
                        | "bin"
                        | "o"
                        | "obj"
                        | "exe"
                        | "dll"
                        | "pdb"
                        | "lib"
                        | "a"
                        | "so"
                        | "dylib"
                        | "png"
                        | "jpg"
                        | "jpeg"
                        | "ico"
                        | "zip"
                        | "strata"
                        | "gguf"
                        | "safetensors"
                        | "q4iq"
                        | "mp4"
                        | "wav"
                );
                if !skip_bin && seen.insert(path.clone()) {
                    out.push(path);
                }
            }
        }
    }
}

fn resolve_initial_cwd(cfg: &JacConfig) -> PathBuf {
    if !cfg.last_cwd.is_empty() {
        let p = PathBuf::from(&cfg.last_cwd);
        if p.is_dir() {
            return p;
        }
    }
    if let Some(home) = dirs::home_dir() {
        let proj = home.join("Desktop").join("Projects");
        if proj.is_dir() {
            return proj;
        }
        return home;
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn new_conv_id() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("conv-{ms}")
}

fn run_headless_relay() {
    use jac_core::types::PermissionMode;

    let engine = spawn_engine(|| {});
    let cfg = engine.config.read().clone();
    let cwd = resolve_initial_cwd(&cfg).display().to_string().replace('\\', "/");
    let mut chat = ChatState::new(cfg.active_model_id(), EffortMode::from_str(&cfg.strata_reasoning_effort));
    chat.local_models = jac_core::agent::discover_local_models_sync(&cfg);
    chat.cloud_models = jac_core::agent::default_cloud_models_seed(&cfg);
    chat.history_list = jac_core::storage::load_conversation_index();
    let mut current_conv_id = new_conv_id();
    let initial_relay_snap = serde_json::json!({
        "cwd": cwd,
        "currentConvId": current_conv_id,
        "activeModel": chat.active_model_id,
        "effort": chat.effort.as_str(),
        "strataLoaded": chat.strata_loaded,
        "strataTokS": chat.strata_tok_s,
        "streaming": chat.streaming,
        "localModels": chat.local_models,
        "cloudModels": chat.cloud_models,
        "conversations": chat.history_list,
        "chatItems": [],
    });
    let relay = spawn_relay_bridge_with_snapshot(engine.config.clone(), initial_relay_snap, || {});

    let sync_snap = |chat: &ChatState, current_conv_id: &str, cwd: &str, relay: &RelayBridgeHandle, broadcast: bool| {
        let wire_items: Vec<serde_json::Value> = chat.items.iter().map(timeline_item_to_wire).collect();
        let snap = serde_json::json!({
            "cwd": cwd,
            "currentConvId": current_conv_id,
            "activeModel": chat.active_model_id,
            "effort": chat.effort.as_str(),
            "strataLoaded": chat.strata_loaded,
            "strataTokS": chat.strata_tok_s,
            "streaming": chat.streaming,
            "localModels": chat.local_models,
            "cloudModels": chat.cloud_models,
            "conversations": chat.history_list,
            "chatItems": wire_items,
        });
        *relay.latest_snapshot.write() = snap.clone();
        if broadcast {
            let _ = relay.out_tx.send(serde_json::json!({
                "type": "machine.snapshot",
                "snapshot": snap,
            }));
        }
    };

    sync_snap(&chat, &current_conv_id, &cwd, &relay, false);

    loop {
        let mut touched = false;
        while let Ok(ev) = engine.evt_rx.try_recv() {
            touched = true;
            match ev {
                UiEvent::ModelsUpdated { cloud, local, active } => {
                    chat.cloud_models = cloud;
                    chat.local_models = local;
                    if !active.is_empty() {
                        chat.active_model_id = active;
                    }
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                }
                UiEvent::StrataState { loaded, active_effort, tok_s } => {
                    chat.strata_loaded = loaded;
                    chat.active_effort_label = active_effort;
                    if tok_s.is_some() || !loaded {
                        chat.strata_tok_s = tok_s;
                    }
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                }
                UiEvent::StreamStart => {
                    chat.streaming = true;
                    let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.start" }));
                }
                UiEvent::ThinkingDelta(d) => {
                    chat.push_thinking_delta(&d);
                    let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.thinking", "delta": d, "done": false }));
                }
                UiEvent::ThinkingEnd => {
                    chat.finish_thinking();
                    let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.thinking", "delta": "", "done": true }));
                }
                UiEvent::TextDelta(d) => {
                    chat.push_text_delta(&d);
                    let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.delta", "delta": d }));
                }
                UiEvent::ToolUse { id, name, summary, args_json } => {
                    let _ = relay.out_tx.send(serde_json::json!({
                        "type": "chat.tool",
                        "id": id,
                        "name": name,
                        "summary": summary,
                        "argsJson": args_json,
                    }));
                    chat.push_tool_use(id, name, summary, args_json);
                }
                UiEvent::ToolResult { id, content, is_error } => {
                    let _ = relay.out_tx.send(serde_json::json!({
                        "type": "chat.tool_result",
                        "id": id,
                        "content": content,
                        "isError": is_error,
                    }));
                    chat.push_tool_result(&id, content, is_error);
                    if !chat.items.is_empty() {
                        let _ = jac_core::storage::save_conversation(&current_conv_id, &cwd, &chat.items);
                    }
                }
                UiEvent::StreamError(err) => {
                    chat.streaming = false;
                    let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.error", "text": err }));
                    chat.push_error(err);
                    if !chat.items.is_empty() {
                        let _ = jac_core::storage::save_conversation(&current_conv_id, &cwd, &chat.items);
                        chat.history_list = jac_core::storage::load_conversation_index();
                    }
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, false);
                }
                UiEvent::StreamDone => {
                    chat.streaming = false;
                    chat.finish_turn();
                    let _ = relay.out_tx.send(serde_json::json!({
                        "type": "chat.done",
                        "ts": jac_core::types::now_epoch_ms(),
                    }));
                    if !chat.items.is_empty() {
                        let _ = jac_core::storage::save_conversation(&current_conv_id, &cwd, &chat.items);
                        chat.history_list = jac_core::storage::load_conversation_index();
                    }
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                }
                UiEvent::ConversationRestored(items) => {
                    chat.items = items;
                    chat.streaming = false;
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                }
                _ => {}
            }
        }

        while let Ok(act) = relay.action_rx.try_recv() {
            touched = true;
            match act {
                RelayAppAction::SendPrompt { prompt, new_chat } => {
                    if new_chat {
                        chat.items.clear();
                        current_conv_id = new_conv_id();
                        let _ = engine.cmd_tx.send(UiCommand::NewConversation);
                        let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.cleared" }));
                    }
                    let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.user", "text": prompt }));
                    chat.push_user(prompt.clone(), Vec::new());
                    chat.streaming = true;
                    let _ = engine.cmd_tx.send(UiCommand::SendPrompt {
                        prompt,
                        images: Vec::new(),
                        cwd: cwd.clone(),
                        model_id: chat.active_model_id.clone(),
                        effort: chat.effort,
                        permission: PermissionMode::Bypass,
                        open_panels: vec![PanelId::Chat],
                    });
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, false);
                }
                RelayAppAction::AbortChat => {
                    let _ = engine.cmd_tx.send(UiCommand::AbortStream);
                    chat.streaming = false;
                    let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.done" }));
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                }
                RelayAppAction::NewChat => {
                    chat.items.clear();
                    chat.streaming = false;
                    current_conv_id = new_conv_id();
                    chat.history_list = jac_core::storage::load_conversation_index();
                    let _ = engine.cmd_tx.send(UiCommand::NewConversation);
                    let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.cleared" }));
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                }
                RelayAppAction::SelectModel(mid) => {
                    chat.active_model_id = mid.clone();
                    let _ = engine.cmd_tx.send(UiCommand::SetModel(mid));
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                }
                RelayAppAction::SelectEffort(eff) => {
                    chat.effort = EffortMode::from_str(&eff);
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                }
                RelayAppAction::LoadConversation(cid) => {
                    current_conv_id = cid.clone();
                    let _ = engine.cmd_tx.send(UiCommand::LoadConversation(cid));
                }
                RelayAppAction::RenameConversation { id, title } => {
                    if jac_core::storage::rename_conversation(&id, &title).is_ok() {
                        chat.history_list = jac_core::storage::load_conversation_index();
                        sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                    }
                }
                RelayAppAction::DeleteConversation(cid) => {
                    let _ = jac_core::storage::delete_conversation(&cid);
                    chat.history_list = jac_core::storage::load_conversation_index();
                    if current_conv_id == cid {
                        chat.items.clear();
                        chat.streaming = false;
                        current_conv_id = new_conv_id();
                        let _ = engine.cmd_tx.send(UiCommand::NewConversation);
                        let _ = relay.out_tx.send(serde_json::json!({ "type": "chat.cleared" }));
                    }
                    sync_snap(&chat, &current_conv_id, &cwd, &relay, true);
                }
                RelayAppAction::OpenPanel { .. } => {}
            }
        }

        if !touched {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn main() -> eframe::Result<()> {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WGPU_POWER_PREF").is_none() {
            // Prefer discrete display GPU (e.g. RX 7900 XTX driving COSMIC Wayland HDMI-A-1) over headless Ryzen iGPU
            // so Wayland DMA-BUF compositing never fails cross-device texture import.
            std::env::set_var("WGPU_POWER_PREF", "high");
        }
        // Default to XWayland when DISPLAY is present unless JAC_FORCE_WAYLAND=1: COSMIC Wayland suspends
        // wl_surface::frame callbacks on occluded windows, which otherwise freezes :5055 and jaccode.org remote control.
        if std::env::var_os("WINIT_UNIX_BACKEND").is_none()
            && std::env::var_os("JAC_FORCE_WAYLAND").is_none()
            && std::env::var_os("DISPLAY").is_some()
        {
            std::env::set_var("WINIT_UNIX_BACKEND", "x11");
        }
    }
    if std::env::args().any(|a| a == "--headless-relay") {
        run_headless_relay();
        return Ok(());
    }
    let cfg = JacConfig::load();
    let w = cfg.window_bounds.width.clamp(1024.0, 3840.0);
    let h = cfg.window_bounds.height.clamp(680.0, 2160.0);

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("JAC (Rust)")
        .with_app_id("jac-rs")
        .with_decorations(false)
        .with_inner_size([w, h])
        .with_min_inner_size([900.0, 600.0]);

    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };

    eframe::run_native(
        "JAC (Rust)",
        native_options,
        Box::new(|cc| Ok(Box::new(JacApp::new(cc)))),
    )
}
