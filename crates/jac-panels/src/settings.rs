use crate::context::PanelContext;
use egui::{Color32, CornerRadius, CursorIcon, Margin, Pos2, RichText, Sense, Stroke, Ui, Vec2};
use jac_core::types::UiCommand;
use jac_ui::theme::{JacPalette, THEME_NAMES};
use std::path::Path;

#[derive(Default)]
pub struct SettingsPanel {
    initialized: bool,
    selected_theme: String,
    openrouter_api_key: String,
    show_api_key: bool,
    strata_model_path: String,
    cached_model_path: String,
    cached_model_exists: bool,
    strata_context: usize,
    strata_idle_unload_sec: u64,
    comfy_vram_handoff: bool,
    gpu_auto_tune: bool,
    comfy_url: String,
    sim_repo_path: String,
    cached_sim_path: String,
    cached_sim_exists: bool,
    remote_enabled: bool,
    remote_relay_url: String,
    remote_fallback_url: String,
    remote_machine_name: String,
    remote_machine_token: String,
    show_remote_token: bool,
    pair_flow: Option<(
        std::sync::Arc<parking_lot::RwLock<jac_core::relay::BrowserPairStatus>>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        bool,
    )>,
    status_msg: Option<(String, bool)>,
}

impl SettingsPanel {
    fn refresh_model_exists_cache(&mut self) {
        let trimmed = self.strata_model_path.trim();
        self.cached_model_path = self.strata_model_path.clone();
        self.cached_model_exists = !trimmed.is_empty() && Path::new(trimmed).is_file();
    }

    fn refresh_sim_exists_cache(&mut self) {
        let trimmed = self.sim_repo_path.trim();
        self.cached_sim_path = self.sim_repo_path.clone();
        self.cached_sim_exists = !trimmed.is_empty() && Path::new(trimmed).is_dir();
    }

    fn load_from_cfg(&mut self, cfg: &jac_core::config::JacConfig) {
        self.selected_theme = cfg.editor_theme.clone();
        self.openrouter_api_key = cfg.openrouter_api_key.clone();
        self.strata_model_path = cfg.strata_model_path.clone();
        self.strata_context = cfg.strata_context;
        self.strata_idle_unload_sec = cfg.strata_idle_unload_sec;
        self.comfy_vram_handoff = cfg.comfy_vram_handoff;
        self.gpu_auto_tune = cfg.gpu_auto_tune;
        self.comfy_url = cfg.comfy_url.clone();
        self.sim_repo_path = cfg.sim_repo_path.clone();
        self.remote_enabled = cfg.remote_enabled;
        self.remote_relay_url = cfg.remote_relay_url.clone();
        self.remote_fallback_url = cfg.remote_fallback_url.clone();
        self.remote_machine_name = cfg.remote_machine_name.clone();
        self.remote_machine_token = cfg.remote_machine_token.clone();
        self.refresh_model_exists_cache();
        self.refresh_sim_exists_cache();
        self.initialized = true;
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        if !self.initialized {
            let cfg = ctx.cfg.read();
            self.load_from_cfg(&cfg);
        }

        let pal = ctx.pal;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(Margin::symmetric(24, 22))
                    .show(ui, |ui| {
                        ui.set_max_width(940.0);

                        // Header
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("PREFERENCES · ~/.jac/config.json")
                                        .monospace()
                                        .size(10.5)
                                        .color(pal.accent),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new("Settings")
                                        .size(23.0)
                                        .strong()
                                        .color(pal.fg),
                                );
                            });

                            if let Some((msg, ok)) = &self.status_msg {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let col = if *ok { pal.success } else { pal.error };
                                        egui::Frame::NONE
                                            .fill(
                                                col.gamma_multiply(0.13)
                                                    .lerp_to_gamma(pal.surface, 0.45),
                                            )
                                            .stroke(Stroke::new(1.0, col.gamma_multiply(0.45)))
                                            .corner_radius(CornerRadius::same(99))
                                            .inner_margin(Margin::symmetric(10, 4))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(msg)
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(col),
                                                );
                                            });
                                    },
                                );
                            }
                        });

                        ui.add_space(18.0);

                        // ── 1. Appearance ───────────────────────────────────────────
                        section_card(ui, pal, "Appearance", "Choose the workbench color palette.", |ui| {
                            let avail_w = ui.available_width().max(240.0);
                            let gap = 10.0f32;
                            let cols = ((avail_w + gap) / 185.0).floor().clamp(1.0, 4.0) as usize;
                            let item_w =
                                ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(150.0);

                            for row in THEME_NAMES.chunks(cols) {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    for &theme_name in row {
                                        let selected = self.selected_theme == theme_name;
                                        if draw_theme_swatch(
                                            ui,
                                            pal,
                                            theme_name,
                                            selected,
                                            Vec2::new(item_w, 52.0),
                                        ) {
                                            self.selected_theme = theme_name.to_string();
                                            ctx.theme_changed = Some(theme_name.to_string());
                                            let updated_cfg = {
                                                let mut cfg = ctx.cfg.write();
                                                cfg.editor_theme = theme_name.to_string();
                                                cfg.clone()
                                            };
                                            let _ = ctx.cmd_tx.send(UiCommand::SaveConfig(
                                                Box::new(updated_cfg),
                                            ));
                                            self.status_msg = Some((
                                                format!("Theme set to {theme_name}"),
                                                true,
                                            ));
                                        }
                                    }
                                });
                                ui.add_space(gap);
                            }
                        });

                        ui.add_space(16.0);

                        // ── 2. OpenRouter API ───────────────────────────────────────
                        section_card(
                            ui,
                            pal,
                            "OpenRouter API",
                            "Cloud model routing key (stored locally in ~/.jac/config.json).",
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.openrouter_api_key)
                                            .password(!self.show_api_key)
                                            .desired_width(
                                                (ui.available_width() - 185.0).max(200.0),
                                            )
                                            .hint_text("sk-or-v1-..."),
                                    );

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(if self.show_api_key {
                                                    "Hide"
                                                } else {
                                                    "Show"
                                                })
                                                .size(12.0)
                                                .color(pal.dim),
                                            )
                                            .fill(pal.tool_bg)
                                            .stroke(Stroke::new(1.0, pal.border))
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        self.show_api_key = !self.show_api_key;
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Save Key")
                                                    .size(12.0)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(pal.accent)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        let updated_cfg = {
                                            let mut cfg = ctx.cfg.write();
                                            cfg.openrouter_api_key =
                                                self.openrouter_api_key.trim().to_string();
                                            cfg.clone()
                                        };
                                        let _ = ctx.cmd_tx.send(UiCommand::SaveConfig(Box::new(
                                            updated_cfg,
                                        )));
                                        let _ = ctx.cmd_tx.send(UiCommand::RefreshCredits);
                                        let _ = ctx.cmd_tx.send(UiCommand::RefreshModels);
                                        self.status_msg =
                                            Some(("OpenRouter key saved".into(), true));
                                    }
                                });
                            },
                        );

                        ui.add_space(16.0);

                        // ── 3. Strata & GPU Settings ────────────────────────────────
                        section_card(
                            ui,
                            pal,
                            "Strata & Local GPU",
                            "Configure the local Inkling Strata runtime, context window, VRAM handoff, and ADLX auto-tune.",
                            |ui| {
                                // strata_model_path
                                ui.label(
                                    RichText::new("Strata Model Pack Path")
                                        .size(12.0)
                                        .strong()
                                        .color(pal.fg),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.strata_model_path)
                                            .code_editor()
                                            .desired_width(
                                                (ui.available_width() - 96.0).max(220.0),
                                            )
                                            .hint_text(
                                                "E:/models/inkling-2-mini/Inkling-2-Mini-SQ-15.strata",
                                            ),
                                    );
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Browse…")
                                                    .size(12.0)
                                                    .color(pal.fg),
                                            )
                                            .fill(pal.tool_bg)
                                            .stroke(Stroke::new(1.0, pal.border))
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        if let Some(p) = rfd::FileDialog::new()
                                            .add_filter("Strata pack", &["strata"])
                                            .pick_file()
                                        {
                                            self.strata_model_path =
                                                p.display().to_string().replace('\\', "/");
                                        }
                                    }
                                });

                                if self.strata_model_path != self.cached_model_path {
                                    self.refresh_model_exists_cache();
                                }
                                let model_exists = self.cached_model_exists;
                                ui.add_space(3.0);
                                ui.label(
                                    RichText::new(if model_exists {
                                        "● Pack file found on disk"
                                    } else {
                                        "○ Pack file not found at this path"
                                    })
                                    .monospace()
                                    .size(10.5)
                                    .color(if model_exists { pal.success } else { pal.amber }),
                                );

                                ui.add_space(14.0);

                                // strata_context + strata_idle_unload_sec
                                egui::Grid::new("settings_strata_numeric_grid")
                                    .num_columns(2)
                                    .spacing([18.0, 12.0])
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new("Context Window (tokens)")
                                                .size(12.5)
                                                .color(pal.fg),
                                        );
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(&mut self.strata_context)
                                                    .range(4096..=262144)
                                                    .speed(1024),
                                            );
                                            for &(label, val) in &[
                                                ("32K", 32768usize),
                                                ("64K", 65536),
                                                ("128K", 131072),
                                                ("256K", 262144),
                                            ] {
                                                let active = self.strata_context == val;
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(label)
                                                                .monospace()
                                                                .size(10.5)
                                                                .color(if active {
                                                                    pal.accent
                                                                } else {
                                                                    pal.dim
                                                                }),
                                                        )
                                                        .fill(if active {
                                                            pal.accent
                                                                .gamma_multiply(0.16)
                                                                .lerp_to_gamma(pal.surface, 0.4)
                                                        } else {
                                                            pal.tool_bg
                                                        })
                                                        .stroke(Stroke::new(
                                                            1.0,
                                                            if active {
                                                                pal.accent
                                                            } else {
                                                                pal.border
                                                            },
                                                        ))
                                                        .corner_radius(CornerRadius::same(5)),
                                                    )
                                                    .clicked()
                                                {
                                                    self.strata_context = val;
                                                }
                                            }
                                        });
                                        ui.end_row();

                                        ui.label(
                                            RichText::new("Idle Auto-Unload (sec)")
                                                .size(12.5)
                                                .color(pal.fg),
                                        );
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::DragValue::new(
                                                    &mut self.strata_idle_unload_sec,
                                                )
                                                .range(0..=86400)
                                                .speed(10)
                                                .suffix(" s"),
                                            );
                                            ui.label(
                                                RichText::new("(0 = never auto-unload)")
                                                    .size(11.5)
                                                    .color(pal.dim),
                                            );
                                        });
                                        ui.end_row();
                                    });

                                ui.add_space(12.0);

                                // Toggles
                                ui.checkbox(
                                    &mut self.comfy_vram_handoff,
                                    RichText::new("ComfyUI VRAM Handoff")
                                        .size(13.0)
                                        .color(pal.fg),
                                );
                                ui.label(
                                    RichText::new(
                                        "    Free ComfyUI VRAM before loading Strata, and auto-unload Strata whenever ComfyUI starts a job.",
                                    )
                                    .size(11.5)
                                    .color(pal.dim),
                                );

                                ui.add_space(8.0);
                                ui.checkbox(
                                    &mut self.gpu_auto_tune,
                                    RichText::new("ADLX GPU Auto-Tune")
                                        .size(13.0)
                                        .color(pal.fg),
                                );
                                ui.label(
                                    RichText::new(
                                        "    Automatically apply the configured RX 7900 XTX ADLX tuning profile.",
                                    )
                                    .size(11.5)
                                    .color(pal.dim),
                                );

                                ui.add_space(16.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Save Strata Settings")
                                                    .size(12.5)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(pal.accent)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(7))
                                            .min_size(Vec2::new(150.0, 30.0)),
                                        )
                                        .clicked()
                                    {
                                        let updated_cfg = {
                                            let mut cfg = ctx.cfg.write();
                                            cfg.strata_model_path =
                                                self.strata_model_path.trim().to_string();
                                            cfg.strata_context = self.strata_context;
                                            cfg.strata_idle_unload_sec =
                                                self.strata_idle_unload_sec;
                                            cfg.comfy_vram_handoff = self.comfy_vram_handoff;
                                            cfg.gpu_auto_tune = self.gpu_auto_tune;
                                            cfg.clone()
                                        };
                                        let _ = ctx.cmd_tx.send(UiCommand::SaveConfig(Box::new(
                                            updated_cfg,
                                        )));
                                        let _ = ctx.cmd_tx.send(UiCommand::RefreshModels);
                                        self.status_msg = Some((
                                            "Saved Strata settings to ~/.jac/config.json".into(),
                                            true,
                                        ));
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Revert Changes")
                                                    .size(12.0)
                                                    .color(pal.dim),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::new(1.0, pal.border))
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        {
                                            let cfg = ctx.cfg.read();
                                            self.load_from_cfg(&cfg);
                                        }
                                        self.status_msg =
                                            Some(("Reverted to saved config".into(), true));
                                    }
                                });
                            },
                        );

                        ui.add_space(16.0);

                        // ── 4. Integrations & Workbench Paths ───────────────────────
                        section_card(
                            ui,
                            pal,
                            "Integrations & Paths",
                            "Configure local ComfyUI endpoint and Renode Simulator repository path.",
                            |ui| {
                                ui.label(
                                    RichText::new("ComfyUI Server URL")
                                        .size(12.0)
                                        .strong()
                                        .color(pal.fg),
                                );
                                ui.add_space(4.0);
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.comfy_url)
                                        .code_editor()
                                        .desired_width(ui.available_width().min(520.0))
                                        .hint_text("http://127.0.0.1:8188"),
                                );

                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new("Simulator Repo Path")
                                        .size(12.0)
                                        .strong()
                                        .color(pal.fg),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.sim_repo_path)
                                            .code_editor()
                                            .desired_width(
                                                (ui.available_width() - 96.0).max(220.0),
                                            )
                                            .hint_text("Path to Peripheral Pretender / Renode simulator repo"),
                                    );
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Browse…")
                                                    .size(12.0)
                                                    .color(pal.fg),
                                            )
                                            .fill(pal.tool_bg)
                                            .stroke(Stroke::new(1.0, pal.border))
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                            self.sim_repo_path =
                                                p.display().to_string().replace('\\', "/");
                                            self.refresh_sim_exists_cache();
                                        }
                                    }
                                });

                                if self.sim_repo_path != self.cached_sim_path {
                                    self.refresh_sim_exists_cache();
                                }
                                if !self.sim_repo_path.trim().is_empty() {
                                    ui.add_space(3.0);
                                    ui.label(
                                        RichText::new(if self.cached_sim_exists {
                                            "● Directory found on disk"
                                        } else {
                                            "○ Directory not found at this path"
                                        })
                                        .monospace()
                                        .size(10.5)
                                        .color(if self.cached_sim_exists {
                                            pal.success
                                        } else {
                                            pal.amber
                                        }),
                                    );
                                }

                                ui.add_space(14.0);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("Save Integration Paths")
                                                .size(12.5)
                                                .strong()
                                                .color(Color32::WHITE),
                                        )
                                        .fill(pal.accent)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(7))
                                        .min_size(Vec2::new(160.0, 30.0)),
                                    )
                                    .clicked()
                                {
                                    let updated_cfg = {
                                        let mut cfg = ctx.cfg.write();
                                        let url = self.comfy_url.trim();
                                        cfg.comfy_url = if url.is_empty() {
                                            "http://127.0.0.1:8188".into()
                                        } else {
                                            url.to_string()
                                        };
                                        cfg.sim_repo_path = self.sim_repo_path.trim().to_string();
                                        cfg.clone()
                                    };
                                    let _ = ctx
                                        .cmd_tx
                                        .send(UiCommand::SaveConfig(Box::new(updated_cfg)));
                                    self.status_msg = Some((
                                        "Saved integration paths to ~/.jac/config.json".into(),
                                        true,
                                    ));
                                }
                            },
                        );

                        ui.add_space(16.0);

                        // ── 5. Remote Access (jaccode.org / iOS PWA) ────────────────
                        section_card(
                            ui,
                            pal,
                            "Remote Access (jaccode.org)",
                            "Pair this JAC session with your @slice on jaccode.org (outbound encrypted WebSocket, zero port-forwarding).",
                            |ui| {
                                let relay_st = jac_core::relay::current_relay_status();
                                let paired_slice = jac_core::relay::parse_token_slice_handle(
                                    &self.remote_machine_token,
                                );
                                let st_col = if relay_st.connected {
                                    pal.success
                                } else if relay_st.enabled {
                                    pal.amber
                                } else {
                                    pal.dim
                                };
                                ui.horizontal(|ui| {
                                    let dot = if relay_st.connected { "●" } else { "○" };
                                    let slice_tag = paired_slice
                                        .as_deref()
                                        .map(|h| format!(" to @{h}"))
                                        .unwrap_or_default();
                                    let detail = if !relay_st.endpoint.is_empty() {
                                        format!(
                                            "{dot} {}{slice_tag} ({})",
                                            relay_st.state_label, relay_st.endpoint
                                        )
                                    } else {
                                        format!("{dot} {}{slice_tag}", relay_st.state_label)
                                    };
                                    ui.label(
                                        RichText::new(detail)
                                            .monospace()
                                            .size(11.5)
                                            .strong()
                                            .color(st_col),
                                    );
                                    if let Some(err) = &relay_st.last_error {
                                        if !relay_st.connected && !err.is_empty() {
                                            ui.label(
                                                RichText::new(format!(
                                                    "— {}",
                                                    err.chars().take(72).collect::<String>()
                                                ))
                                                .monospace()
                                                .size(10.5)
                                                .color(pal.dim),
                                            );
                                        }
                                    }
                                });

                                // 1-Click Browser Device-Code Pairing Flow
                                ui.add_space(10.0);
                                let mut completed_pair: Option<(
                                    String,
                                    String,
                                    String,
                                    String,
                                )> = None;
                                let mut cancel_pair = false;

                                if let Some((st_arc, cancel_flag, opened_once)) =
                                    &mut self.pair_flow
                                {
                                    ui.ctx().request_repaint_after(
                                        std::time::Duration::from_millis(250),
                                    );
                                    let snap = st_arc.read().clone();
                                    match snap {
                                        jac_core::relay::BrowserPairStatus::Requesting => {
                                            egui::Frame::NONE
                                                .fill(pal.tool_bg)
                                                .stroke(Stroke::new(1.0_f32, pal.accent))
                                                .corner_radius(CornerRadius::same(9))
                                                .inner_margin(Margin::symmetric(12, 10))
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(
                                                                "Requesting pairing code from jaccode.org…",
                                                            )
                                                            .size(12.5)
                                                            .color(pal.fg),
                                                        );
                                                        if ui
                                                            .add(egui::Button::new(
                                                                RichText::new("Cancel")
                                                                    .size(11.5)
                                                                    .color(pal.dim),
                                                            ))
                                                            .clicked()
                                                        {
                                                            cancel_flag.store(
                                                                true,
                                                                std::sync::atomic::Ordering::Relaxed,
                                                            );
                                                            cancel_pair = true;
                                                        }
                                                    });
                                                });
                                        }
                                        jac_core::relay::BrowserPairStatus::WaitingApproval {
                                            pair_code,
                                            pair_url,
                                        } => {
                                            if !*opened_once {
                                                let _ = open::that(&pair_url);
                                                *opened_once = true;
                                            }
                                            egui::Frame::NONE
                                                .fill(
                                                    pal.accent
                                                        .gamma_multiply(0.13)
                                                        .lerp_to_gamma(pal.surface, 0.45),
                                                )
                                                .stroke(Stroke::new(1.0_f32, pal.accent))
                                                .corner_radius(CornerRadius::same(9))
                                                .inner_margin(Margin::symmetric(12, 10))
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "⚡ Approve in browser — Code: {pair_code}"
                                                            ))
                                                            .monospace()
                                                            .size(12.5)
                                                            .strong()
                                                            .color(pal.fg),
                                                        );
                                                        if ui
                                                            .add(egui::Button::new(
                                                                RichText::new("Copy Code")
                                                                    .size(11.5)
                                                                    .color(pal.fg),
                                                            ))
                                                            .clicked()
                                                        {
                                                            ui.ctx().copy_text(pair_code.clone());
                                                        }
                                                        if ui
                                                            .add(egui::Button::new(
                                                                RichText::new("Open Browser ↗")
                                                                    .size(11.5)
                                                                    .color(pal.accent),
                                                            ))
                                                            .clicked()
                                                        {
                                                            let _ = open::that(&pair_url);
                                                        }
                                                        if ui
                                                            .add(egui::Button::new(
                                                                RichText::new("Cancel")
                                                                    .size(11.5)
                                                                    .color(pal.dim),
                                                            ))
                                                            .clicked()
                                                        {
                                                            cancel_flag.store(
                                                                true,
                                                                std::sync::atomic::Ordering::Relaxed,
                                                            );
                                                            cancel_pair = true;
                                                        }
                                                    });
                                                });
                                        }
                                        jac_core::relay::BrowserPairStatus::Approved {
                                            handle,
                                            machine_name,
                                            machine_token,
                                            relay_url,
                                            ..
                                        } => {
                                            completed_pair = Some((
                                                handle,
                                                machine_name,
                                                machine_token,
                                                relay_url,
                                            ));
                                        }
                                        jac_core::relay::BrowserPairStatus::Failed(err) => {
                                            self.status_msg =
                                                Some((format!("Pairing failed: {err}"), false));
                                            cancel_pair = true;
                                        }
                                    }
                                } else {
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(
                                                        "⚡ Pair with jaccode.org in Browser",
                                                    )
                                                    .size(12.5)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                                )
                                                .fill(pal.accent)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(7))
                                                .min_size(Vec2::new(224.0, 31.0)),
                                            )
                                            .clicked()
                                        {
                                            let r_url = if self.remote_relay_url.trim().is_empty() {
                                                "wss://jaccode.org/ws".to_string()
                                            } else {
                                                self.remote_relay_url.trim().to_string()
                                            };
                                            let (st_arc, cancel_flag) =
                                                jac_core::relay::start_browser_pair_flow(
                                                    r_url,
                                                    self.remote_machine_name.clone(),
                                                );
                                            self.pair_flow = Some((st_arc, cancel_flag, false));
                                        }

                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Open jaccode.org ↗")
                                                        .size(12.0)
                                                        .color(pal.fg),
                                                )
                                                .fill(pal.tool_bg)
                                                .stroke(Stroke::new(1.0_f32, pal.border))
                                                .corner_radius(CornerRadius::same(7))
                                                .min_size(Vec2::new(138.0, 31.0)),
                                            )
                                            .clicked()
                                        {
                                            let url = if let Some(h) = &paired_slice {
                                                format!("https://jaccode.org/@{h}")
                                            } else {
                                                "https://jaccode.org".to_string()
                                            };
                                            let _ = open::that(&url);
                                        }
                                    });
                                }

                                if cancel_pair {
                                    self.pair_flow = None;
                                }
                                if let Some((handle, m_name, m_token, r_url)) = completed_pair {
                                    self.pair_flow = None;
                                    self.remote_enabled = true;
                                    self.remote_machine_name = m_name.clone();
                                    self.remote_machine_token = m_token.clone();
                                    self.remote_relay_url = r_url.clone();
                                    let updated_cfg = {
                                        let mut cfg = ctx.cfg.write();
                                        cfg.remote_enabled = true;
                                        cfg.remote_machine_name = m_name;
                                        cfg.remote_machine_token = m_token;
                                        cfg.remote_relay_url = r_url;
                                        cfg.clone()
                                    };
                                    let _ = ctx
                                        .cmd_tx
                                        .send(UiCommand::SaveConfig(Box::new(updated_cfg)));
                                    self.status_msg = Some((
                                        format!("Paired & connected to @{handle}"),
                                        true,
                                    ));
                                }

                                ui.add_space(10.0);
                                ui.checkbox(
                                    &mut self.remote_enabled,
                                    RichText::new("Enable outbound Remote Gateway connection")
                                        .size(13.0)
                                        .color(pal.fg),
                                );

                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new("Machine Display Name")
                                                .size(12.0)
                                                .strong()
                                                .color(pal.fg),
                                        );
                                        ui.add_space(3.0);
                                        ui.add(
                                            egui::TextEdit::singleline(
                                                &mut self.remote_machine_name,
                                            )
                                            .desired_width(210.0)
                                            .hint_text("My Workstation"),
                                        );
                                    });
                                    ui.add_space(8.0);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new("Relay WebSocket URL")
                                                .size(12.0)
                                                .strong()
                                                .color(pal.fg),
                                        );
                                        ui.add_space(3.0);
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.remote_relay_url)
                                                .code_editor()
                                                .desired_width(
                                                    (ui.available_width() - 12.0).max(220.0),
                                                )
                                                .hint_text("wss://jaccode.org/ws"),
                                        );
                                    });
                                });

                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new("Machine Pairing Token (from jaccode.org → Fleet → + Pair Machine)")
                                        .size(12.0)
                                        .strong()
                                        .color(pal.fg),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.remote_machine_token)
                                            .password(!self.show_remote_token)
                                            .code_editor()
                                            .desired_width(
                                                (ui.available_width() - 96.0).max(200.0),
                                            )
                                            .hint_text("mt_..."),
                                    );
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(if self.show_remote_token {
                                                    "Hide"
                                                } else {
                                                    "Show"
                                                })
                                                .size(12.0)
                                                .color(pal.dim),
                                            )
                                            .fill(pal.tool_bg)
                                            .stroke(Stroke::new(1.0, pal.border))
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        self.show_remote_token = !self.show_remote_token;
                                    }
                                });

                                ui.add_space(14.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Save & Connect")
                                                    .size(12.5)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(pal.accent)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(7))
                                            .min_size(Vec2::new(142.0, 30.0)),
                                        )
                                        .clicked()
                                    {
                                        let updated_cfg = {
                                            let mut cfg = ctx.cfg.write();
                                            cfg.remote_enabled = self.remote_enabled;
                                            let r_url = self.remote_relay_url.trim();
                                            cfg.remote_relay_url = if r_url.is_empty() {
                                                "wss://jaccode.org/ws".into()
                                            } else {
                                                r_url.to_string()
                                            };
                                            if !self.remote_fallback_url.trim().is_empty() {
                                                cfg.remote_fallback_url =
                                                    self.remote_fallback_url.trim().to_string();
                                            }
                                            let m_name = self.remote_machine_name.trim();
                                            if !m_name.is_empty() {
                                                cfg.remote_machine_name = m_name.to_string();
                                            }
                                            cfg.remote_machine_token =
                                                self.remote_machine_token.trim().to_string();
                                            cfg.clone()
                                        };
                                        let _ = ctx
                                            .cmd_tx
                                            .send(UiCommand::SaveConfig(Box::new(updated_cfg)));
                                        self.status_msg = Some((
                                            "Saved Remote Access configuration".into(),
                                            true,
                                        ));
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Open jaccode.org ↗")
                                                    .size(12.0)
                                                    .color(pal.fg),
                                            )
                                            .fill(pal.tool_bg)
                                            .stroke(Stroke::new(1.0, pal.border))
                                            .corner_radius(CornerRadius::same(7))
                                            .min_size(Vec2::new(138.0, 30.0)),
                                        )
                                        .clicked()
                                    {
                                        let _ = open::that("https://jaccode.org");
                                    }
                                });
                            },
                        );
                    });
            });
    }
}

fn section_card(
    ui: &mut Ui,
    pal: &JacPalette,
    title: &str,
    subtitle: &str,
    add_contents: impl FnOnce(&mut Ui),
) {
    egui::Frame::NONE
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).size(15.5).strong().color(pal.fg));
            ui.add_space(2.0);
            ui.label(RichText::new(subtitle).size(12.0).color(pal.dim));
            ui.add_space(12.0);
            add_contents(ui);
        });
}

fn draw_theme_swatch(
    ui: &mut Ui,
    active_pal: &JacPalette,
    name: &str,
    selected: bool,
    size: Vec2,
) -> bool {
    let preview = JacPalette::by_name(name);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let painter = ui.painter();
    let fill = if hovered {
        preview.surface_hover
    } else {
        preview.bg
    };
    let border = if selected {
        active_pal.accent
    } else if hovered {
        active_pal.border_strong
    } else {
        active_pal.border
    };

    painter.rect_filled(rect, CornerRadius::same(9), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(if selected { 1.8 } else { 1.0 }, border),
        egui::StrokeKind::Inside,
    );

    // Swatch dots
    let dots = [preview.accent, preview.violet, preview.amber, preview.success];
    for (i, col) in dots.iter().enumerate() {
        let cx = rect.left() + 14.0 + i as f32 * 11.0;
        let cy = rect.bottom() - 13.0;
        painter.circle_filled(Pos2::new(cx, cy), 3.6, *col);
    }

    // Theme name + check
    let label_pos = Pos2::new(rect.left() + 11.0, rect.top() + 9.0);
    painter.text(
        label_pos,
        egui::Align2::LEFT_TOP,
        name,
        egui::FontId::proportional(12.5),
        preview.fg,
    );
    if selected {
        painter.text(
            Pos2::new(rect.right() - 10.0, rect.top() + 9.0),
            egui::Align2::RIGHT_TOP,
            "✓",
            egui::FontId::proportional(12.5),
            active_pal.accent,
        );
    }

    resp.clicked()
}
