use crate::atoms::{paint_hero_ambient_glow, paint_hero_emblem, paint_hydrogen_atom, AtomMotion};
use crate::code_editor::{active_editor_theme, highlight_code, EditorThemeId};
use crate::icons::{paint_icon, Icon};
use crate::theme::JacPalette;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, FontId, RichText, Stroke, StrokeKind, Ui, Vec2};
use jac_core::types::{
    ConversationMeta, EffortMode, ModelEntry, PermissionMode, TimelineItem, TimelineKind,
    ToolStatus, VoiceStatus,
};
use pulldown_cmark::{Alignment, Event, Options, Parser, Tag, TagEnd};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

struct CachedMarkdown {
    text_hash: u64,
    text_len: usize,
    theme_key: (EditorThemeId, bool),
    blocks: Vec<MdBlock>,
    code_jobs: Vec<LayoutJob>,
}

pub enum ChatAction {
    Send {
        prompt: String,
        images: Vec<String>,
    },
    Abort,
    NewChat,
    SelectModel(String),
    CycleEffort(EffortMode),
    CyclePermission(PermissionMode),
    LoadConversation(String),
    RenameConversation {
        id: String,
        title: String,
    },
    DeleteConversation(String),
    ToggleVoice,
    ToggleVoiceMute,
    VoiceBargeIn,
}

pub struct ChatState {
    pub items: Vec<TimelineItem>,
    pub draft: String,
    pub attached_images: Vec<String>,
    pub streaming: bool,
    pub active_model_id: String,
    pub cloud_models: Vec<ModelEntry>,
    pub local_models: Vec<ModelEntry>,
    pub model_picker_open: bool,
    pub model_picker_local_tab: bool,
    pub model_search: String,
    pub history_open: bool,
    pub history_list: Vec<ConversationMeta>,
    pub renaming_conv_id: Option<String>,
    pub rename_draft: String,
    pub rename_focus_req: bool,
    pub composer_focus_req: bool,
    pub effort: EffortMode,
    pub active_effort_label: Option<String>,
    pub permission: PermissionMode,
    pub or_remaining: Option<f64>,
    pub strata_loaded: bool,
    pub strata_tok_s: Option<f32>,
    pub voice_status: VoiceStatus,
    pub voice_detail: Option<String>,
    pub voice_rms: f32,
    pub voice_step_ms: f32,
    pub voice_turn_start_idx: Option<usize>,
    pub greeting: &'static str,
    pub scroll_to_bottom: bool,
    scrolled_up: bool,
    md_cache: HashMap<String, CachedMarkdown>,
    copied_until: HashMap<String, f64>,
}

const GREETINGS: &[&str] = &[
    "What shall we build today?",
    "Standing by for brilliance.",
    "Let's ship it.",
    "Blood from stone.",
];

impl ChatState {
    pub fn new(active_model_id: String, effort: EffortMode) -> Self {
        Self {
            items: Vec::new(),
            draft: String::new(),
            attached_images: Vec::new(),
            streaming: false,
            active_model_id,
            cloud_models: Vec::new(),
            local_models: Vec::new(),
            model_picker_open: false,
            model_picker_local_tab: true,
            model_search: String::new(),
            history_open: false,
            history_list: jac_core::storage::load_conversation_index(),
            renaming_conv_id: None,
            rename_draft: String::new(),
            rename_focus_req: false,
            composer_focus_req: true,
            effort,
            active_effort_label: None,
            permission: PermissionMode::Bypass,
            or_remaining: None,
            strata_loaded: false,
            strata_tok_s: None,
            voice_status: VoiceStatus::Off,
            voice_detail: None,
            voice_rms: 0.0,
            voice_step_ms: 0.0,
            voice_turn_start_idx: None,
            greeting: GREETINGS[1],
            scroll_to_bottom: false,
            scrolled_up: false,
            md_cache: HashMap::new(),
            copied_until: HashMap::new(),
        }
    }

    pub fn active_model_display(&self) -> (String, bool) {
        let norm = norm_id(&self.active_model_id);
        if let Some(m) = self.local_models.iter().find(|m| norm_id(&m.id) == norm) {
            return (compact_label(&m.label, self.strata_loaded), true);
        }
        if let Some(m) = self.cloud_models.iter().find(|m| norm_id(&m.id) == norm) {
            return (m.label.clone(), false);
        }
        let is_local = self.active_model_id.starts_with("local:")
            || self.active_model_id.starts_with("ollama:")
            || self.active_model_id.starts_with("lmstudio:")
            || self.active_model_id.starts_with("mlx:");
        let fallback = if let Some(rest) = self.active_model_id.strip_prefix("local:") {
            let base = rest.rsplit(['/', '\\']).next().unwrap_or(rest);
            base.trim_end_matches(".strata")
                .trim_end_matches(".gguf")
                .replace(['-', '_'], " ")
        } else {
            self.active_model_id
                .trim_start_matches("or:")
                .trim_start_matches("ollama:")
                .trim_start_matches("lmstudio:")
                .trim_start_matches("mlx:")
                .to_string()
        };
        (if fallback.is_empty() { "Select model".into() } else { fallback }, is_local)
    }

    pub fn is_strata_selected(&self) -> bool {
        let l = self.active_model_id.to_lowercase();
        l.starts_with("local:") && l.ends_with(".strata")
    }

    pub fn supports_effort(&self) -> bool {
        let l = self.active_model_id.to_lowercase();
        (l.starts_with("local:")
            && (l.ends_with(".strata") || l.ends_with(".json") || l.ends_with(".gguf")))
            || l.starts_with("or:")
    }

    pub fn push_user(&mut self, text: String, images: Vec<String>) {
        let now = jac_core::types::now_epoch_ms();
        self.items.push(TimelineItem {
            id: format!("u-{}", self.items.len()),
            kind: TimelineKind::User { text, images },
            started_at_ms: Some(now),
            ended_at_ms: Some(now),
        });
        self.scroll_to_bottom = true;
    }

    /// Insert a spoken user transcript cleanly into the unified timeline.
    /// Because 80 ms full-duplex Plato often starts answering before background Whisper's
    /// 480 ms silence pause finishes, we splice the User bubble right *before* the active
    /// assistant turn so the conversation always reads chronologically (User above Plato).
    pub fn push_voice_user(&mut self, text: String) {
        let now = jac_core::types::now_epoch_ms();
        let item = TimelineItem {
            id: format!("vu-{}-{}", now, self.items.len()),
            kind: TimelineKind::User {
                text,
                images: Vec::new(),
            },
            started_at_ms: Some(now),
            ended_at_ms: Some(now),
        };
        if let Some(idx) = self.voice_turn_start_idx {
            if idx <= self.items.len() {
                self.items.insert(idx, item);
                self.voice_turn_start_idx = Some(idx + 1);
                self.scroll_to_bottom = true;
                return;
            }
        }
        // Also handle the case where Plato finished a very short turn just before Whisper printed
        if let Some(last) = self.items.last() {
            let recent = last
                .started_at_ms
                .map(|t| now.saturating_sub(t) <= 3500)
                .unwrap_or(false);
            if recent && matches!(last.kind, TimelineKind::Assistant { .. }) {
                let insert_at = self.items.len() - 1;
                let prev_is_user = insert_at > 0
                    && matches!(self.items[insert_at - 1].kind, TimelineKind::User { .. })
                    && self.items[insert_at - 1]
                        .started_at_ms
                        .map(|t| now.saturating_sub(t) <= 6000)
                        .unwrap_or(false);
                if !prev_is_user {
                    self.items.insert(insert_at, item);
                    self.scroll_to_bottom = true;
                    return;
                }
            }
        }
        self.items.push(item);
        self.scroll_to_bottom = true;
    }

    pub fn push_thinking_delta(&mut self, delta: &str) {
        let now = jac_core::types::now_epoch_ms();
        if let Some(last) = self.items.last_mut() {
            if let TimelineKind::Thinking { text, finished, .. } = &mut last.kind {
                if !*finished {
                    text.push_str(delta);
                    last.ended_at_ms = Some(now);
                    return;
                }
            }
        }
        self.items.push(TimelineItem {
            id: format!("th-{}", self.items.len()),
            kind: TimelineKind::Thinking {
                text: delta.to_string(),
                expanded: false,
                finished: false,
            },
            started_at_ms: Some(now),
            ended_at_ms: None,
        });
    }

    pub fn finish_thinking(&mut self) {
        let now = jac_core::types::now_epoch_ms();
        for it in self.items.iter_mut().rev() {
            if let TimelineKind::Thinking { finished, .. } = &mut it.kind {
                if !*finished {
                    *finished = true;
                    it.ended_at_ms = Some(now);
                }
                break;
            }
        }
    }

    pub fn push_text_delta(&mut self, delta: &str) {
        self.finish_thinking();
        let now = jac_core::types::now_epoch_ms();
        let starting_fresh_voice_turn = self.voice_turn_start_idx == Some(self.items.len());
        if !starting_fresh_voice_turn {
            if let Some(last) = self.items.last_mut() {
                if let TimelineKind::Assistant { text } = &mut last.kind {
                    text.push_str(delta);
                    last.ended_at_ms = Some(now);
                    return;
                }
            }
        }
        self.items.push(TimelineItem {
            id: format!("a-{}", self.items.len()),
            kind: TimelineKind::Assistant {
                text: delta.to_string(),
            },
            started_at_ms: Some(now),
            ended_at_ms: Some(now),
        });
    }

    pub fn push_tool_use(&mut self, id: String, name: String, summary: String, args_json: String) {
        self.finish_thinking();
        let now = jac_core::types::now_epoch_ms();
        self.items.push(TimelineItem {
            id: format!("tl-{}", self.items.len()),
            kind: TimelineKind::Tool {
                tool_use_id: id,
                name,
                summary,
                args_json,
                result: None,
                status: ToolStatus::Running,
                expanded: false,
            },
            started_at_ms: Some(now),
            ended_at_ms: None,
        });
    }

    pub fn push_tool_result(&mut self, id: &str, content: String, is_error: bool) {
        let now = jac_core::types::now_epoch_ms();
        for it in self.items.iter_mut().rev() {
            if let TimelineKind::Tool {
                tool_use_id,
                result,
                status,
                expanded,
                ..
            } = &mut it.kind
            {
                if tool_use_id == id {
                    *result = Some(content);
                    *status = if is_error { ToolStatus::Error } else { ToolStatus::Done };
                    if is_error {
                        *expanded = true;
                    }
                    it.ended_at_ms = Some(now);
                    break;
                }
            }
        }
    }

    pub fn push_error(&mut self, msg: String) {
        self.finish_thinking();
        let now = jac_core::types::now_epoch_ms();
        self.items.push(TimelineItem {
            id: format!("err-{}", self.items.len()),
            kind: TimelineKind::Error { text: msg },
            started_at_ms: Some(now),
            ended_at_ms: Some(now),
        });
    }

    pub fn finish_turn(&mut self) {
        self.finish_thinking();
        let now = jac_core::types::now_epoch_ms();
        if let Some(last) = self.items.last_mut() {
            if last.ended_at_ms.is_none() || matches!(last.kind, TimelineKind::Assistant { .. }) {
                last.ended_at_ms = Some(now);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, pal: &JacPalette) -> Option<ChatAction> {
        let mut action = None;
        let time = ui.input(|i| i.time);

        // Request smooth animation repaint ONLY while streaming or Voice is active (zero idle repaint storm!).
        if self.streaming {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(16));
        } else if self.voice_status.is_active() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
        // Expire finished "Copied!" toasts and repaint only while a toast is still active.
        self.copied_until.retain(|_, until| *until > time);
        if !self.copied_until.is_empty() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(200));
        }

        // ── Slim 40px Header Bar ──────────────────────────────────────────────
        let mut hist_anchor = egui::Pos2::ZERO;
        let mut model_anchor = egui::Pos2::ZERO;
        egui::Frame::NONE
            .fill(pal.bg)
            .inner_margin(egui::Margin::symmetric(16, 7))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let hist_btn = egui::Button::new(
                        RichText::new("Conversations ▾")
                            .size(12.0)
                            .color(pal.fg.gamma_multiply(0.9)),
                    )
                    .fill(if self.history_open { pal.surface } else { Color32::TRANSPARENT })
                    .frame(self.history_open)
                    .corner_radius(6.0);
                    let hist_resp = ui.add(hist_btn);
                    hist_anchor = egui::pos2(hist_resp.rect.left(), hist_resp.rect.bottom() + 6.0);
                    if hist_resp.clicked() {
                        self.history_open = !self.history_open;
                        if self.history_open {
                            self.history_list = jac_core::storage::load_conversation_index();
                            self.model_picker_open = false;
                        }
                    }

                    if let Some(tps) = self.strata_tok_s {
                        ui.label(
                            RichText::new(format!("{tps:.1} tok/s"))
                                .monospace()
                                .size(11.0)
                                .color(pal.dim),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Crisp vector New Chat button
                        let (nr, nresp) = ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
                        if nresp.hovered() {
                            ui.painter().rect_filled(nr, CornerRadius::same(6), pal.surface_hover);
                        }
                        paint_icon(
                            ui.painter(),
                            Icon::NewChat,
                            nr.center(),
                            13.0,
                            if nresp.hovered() { pal.fg } else { pal.dim },
                        );
                        if nresp.on_hover_text("New conversation (Ctrl+N)").clicked() {
                            action = Some(ChatAction::NewChat);
                        }

                        let (m_label, is_local) = self.active_model_display();

                        if !is_local {
                            if let Some(rem) = self.or_remaining {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(format!("${rem:.2} left"))
                                        .size(11.0)
                                        .color(pal.dim),
                                );
                                ui.add_space(4.0);
                            }
                        }

                        // Model pill with real glowing violet/accent vector dot (clamped to available width so it never overlaps tok/s)
                        let dot_col = if is_local { pal.violet } else { pal.accent };
                        let pill_bg = if is_local {
                            pal.violet.gamma_multiply(0.11).lerp_to_gamma(pal.surface, 0.55)
                        } else {
                            pal.surface
                        };
                        let pill_stroke = if is_local {
                            pal.violet.gamma_multiply(0.35)
                        } else {
                            pal.border_strong
                        };
                        let max_pill_w = (ui.available_width() - 8.0).max(56.0);
                        let max_text_w = (max_pill_w - 30.0).max(24.0);
                        let font = FontId::proportional(11.5);
                        let mut display_label = m_label.clone();
                        let mut galley = ui.painter().layout_no_wrap(
                            display_label.clone(),
                            font.clone(),
                            pal.fg,
                        );
                        if galley.size().x > max_text_w {
                            let chars: Vec<char> = m_label.chars().collect();
                            let mut lo = 0usize;
                            let mut hi = chars.len();
                            while lo < hi {
                                let mid = (lo + hi + 1) / 2;
                                let cand: String = chars[..mid].iter().collect::<String>() + "…";
                                let g = ui.painter().layout_no_wrap(cand, font.clone(), pal.fg);
                                if g.size().x <= max_text_w {
                                    lo = mid;
                                } else {
                                    hi = mid - 1;
                                }
                            }
                            display_label = if lo > 0 {
                                chars[..lo].iter().collect::<String>() + "…"
                            } else {
                                "…".into()
                            };
                            galley = ui.painter().layout_no_wrap(display_label, font, pal.fg);
                        }
                        let pill_w = (galley.size().x + 30.0).min(max_pill_w);
                        let (pr, presp) =
                            ui.allocate_exact_size(Vec2::new(pill_w, 24.0), egui::Sense::click());
                        let fill = if presp.hovered() {
                            pill_bg.lerp_to_gamma(pal.surface_hover, 0.35)
                        } else {
                            pill_bg
                        };
                        ui.painter().rect_filled(pr, CornerRadius::same(12), fill);
                        ui.painter().rect_stroke(
                            pr,
                            CornerRadius::same(12),
                            Stroke::new(1.0_f32, pill_stroke),
                            StrokeKind::Inside,
                        );
                        let dot_c = egui::pos2(pr.left() + 12.0, pr.center().y);
                        ui.painter().circle_filled(dot_c, 4.5, dot_col.gamma_multiply(0.24));
                        ui.painter().circle_filled(dot_c, 2.7, dot_col);
                        ui.painter().galley(
                            egui::pos2(pr.left() + 21.0, pr.center().y - galley.size().y * 0.5),
                            galley,
                            pal.fg,
                        );
                        model_anchor = egui::pos2((pr.right() - 420.0).max(16.0), pr.bottom() + 6.0);
                        if presp
                            .on_hover_text(format!("{m_label}\nClick to switch model (Local / Cloud)"))
                            .clicked()
                        {
                            self.model_picker_open = !self.model_picker_open;
                            if self.model_picker_open {
                                self.history_open = false;
                            }
                        }
                    });
                });
            });

        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0_f32, pal.border),
        );

        // Floating popover overlays (zero layout shift!)
        if self.history_open {
            if let Some(a) = self.render_history_dropdown(ui.ctx(), hist_anchor, pal) {
                action = Some(a);
            }
        }
        if self.model_picker_open {
            if let Some(a) = self.render_model_picker(ui.ctx(), model_anchor, pal) {
                action = Some(a);
            }
        }

        // ── Body: Centered Empty Hero + Composer OR Active Timeline + Docked Composer ──
        if self.items.is_empty() {
            let full_rect = ui.available_rect_before_wrap();
            let avail = full_rect.size();

            // Velvet radial sapphire ambient glow centered behind the Hero & Composer
            let glow_center = egui::pos2(
                full_rect.center().x,
                full_rect.top() + (avail.y * 0.46).max(180.0),
            );
            paint_hero_ambient_glow(ui.painter(), glow_center, pal.accent, pal.is_light);

            let top_pad = ((avail.y - 310.0) * 0.44).max(32.0);
            ui.add_space(top_pad);

            // Hero Emblem (sleek 46px squircle matching Electron JAC)
            let (emblem_rect, _) = ui.allocate_exact_size(Vec2::new(avail.x, 56.0), egui::Sense::hover());
            paint_hero_emblem(
                ui.painter(),
                emblem_rect.center(),
                46.0,
                pal.accent,
                pal.surface,
                pal.border_strong,
                time,
            );

            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("JAC").size(19.0).strong().color(pal.fg));
                ui.add_space(3.0);
                ui.label(RichText::new(self.greeting).size(12.5).color(pal.dim));
                ui.add_space(16.0);
            });

            // 4 quick-start chips — fluidly wrap on narrow split panes, centered on wide panes
            let chips = [
                ("Audit workspace", "Audit the current project structure and point out the highest-leverage improvements."),
                ("Debug & trace", "Help me debug an issue — ask me for the symptom or stack trace."),
                ("Architecture plan", "Let's design a clean architecture plan before writing any code."),
                ("Hardware / RTL", "Review my RTL / embedded hardware peripheral code and verify register behavior."),
            ];
            let chip_font = FontId::proportional(if avail.x < 460.0 { 10.5 } else { 11.5 });
            let chip_gap = 8.0_f32;
            let mut chip_widths = Vec::with_capacity(chips.len());
            let mut total_chips_w = 0.0_f32;
            for (i, (lbl, _)) in chips.iter().enumerate() {
                let g = ui.painter().layout_no_wrap((*lbl).to_string(), chip_font.clone(), pal.dim);
                let w = g.size().x + 22.0;
                chip_widths.push(w);
                total_chips_w += w;
                if i + 1 < chips.len() {
                    total_chips_w += chip_gap;
                }
            }
            let side = ((avail.x - total_chips_w) * 0.5).max(14.0);
            ui.horizontal_wrapped(|ui| {
                if total_chips_w + 28.0 <= avail.x {
                    ui.add_space(side);
                } else {
                    ui.add_space(12.0);
                }
                ui.spacing_mut().item_spacing = Vec2::new(chip_gap, 6.0);
                for ((lbl, prompt), w) in chips.iter().zip(chip_widths.iter()) {
                    let (cr, resp) = ui.allocate_exact_size(Vec2::new(*w, 26.0), egui::Sense::click());
                    let bg = if resp.hovered() {
                        pal.surface_hover
                    } else {
                        pal.surface.gamma_multiply(0.92)
                    };
                    let brd = if resp.hovered() { pal.border_strong } else { pal.border };
                    let txt = if resp.hovered() { pal.fg } else { pal.dim };
                    ui.painter().rect_filled(cr, CornerRadius::same(13), bg);
                    ui.painter().rect_stroke(cr, CornerRadius::same(13), Stroke::new(1.0_f32, brd), StrokeKind::Inside);
                    ui.painter().text(cr.center(), egui::Align2::CENTER_CENTER, *lbl, chip_font.clone(), txt);
                    if resp.clicked() {
                        self.draft = (*prompt).to_string();
                    }
                }
            });

            ui.add_space(20.0);
            if let Some(a) = self.render_composer(ui, pal, 680.0) {
                action = Some(a);
            }
        } else {
            let jump_btn_h = if self.scrolled_up { 28.0 } else { 0.0 };
            let voice_ribbon_h = if self.voice_status.is_active() { 32.0 } else { 0.0 };
            let composer_reserve = 112.0 + voice_ribbon_h + jump_btn_h;
            let scroll_h = (ui.available_height() - composer_reserve).max(120.0);

            let scroll_out = egui::ScrollArea::vertical()
                .id_salt("chat_transcript_scroll")
                .max_height(scroll_h)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.add_space(10.0);
                    self.render_timeline(ui, pal, time);
                    ui.add_space(18.0);
                    if self.scroll_to_bottom {
                        ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                        self.scroll_to_bottom = false;
                    }
                });

            let max_scroll = (scroll_out.content_size.y - scroll_out.inner_rect.height()).max(0.0);
            self.scrolled_up =
                max_scroll > 1.0 && (max_scroll - scroll_out.state.offset.y) > 28.0;

            if self.scrolled_up {
                ui.vertical_centered(|ui| {
                    let btn = egui::Button::new(
                        RichText::new("↓ Jump to bottom")
                            .size(11.0)
                            .color(pal.fg),
                    )
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                    .corner_radius(999.0);
                    if ui.add(btn).clicked() {
                        self.scroll_to_bottom = true;
                        self.scrolled_up = false;
                    }
                });
            }

            ui.add_space(4.0);
            if let Some(a) = self.render_composer(ui, pal, 1120.0) {
                action = Some(a);
            }
        }

        action
    }

    fn render_timeline(&mut self, ui: &mut Ui, pal: &JacPalette, time: f64) {
        let m = ChatMetrics::for_width(ui.available_width());
        let last_non_user = self
            .items
            .iter()
            .rposition(|it| !matches!(it.kind, TimelineKind::User { .. }));

        // Precompute chain links so rail lines connect cleanly without dangling stubs
        let is_agent: Vec<bool> = self
            .items
            .iter()
            .map(|it| !matches!(it.kind, TimelineKind::User { .. }))
            .collect();

        // Keep markdown cache bounded when switching conversations
        if self.md_cache.len() > self.items.len() + 32 {
            let active_ids: std::collections::HashSet<&str> =
                self.items.iter().map(|it| it.id.as_str()).collect();
            self.md_cache.retain(|k, _| active_ids.contains(k.as_str()));
        }

        let streaming = self.streaming;
        let items = &mut self.items;
        let md_cache = &mut self.md_cache;
        let copied_until = &mut self.copied_until;

        for idx in 0..items.len() {
            let prev_agent = idx > 0 && is_agent[idx - 1];
            let next_agent = idx + 1 < items.len() && is_agent[idx + 1];
            let is_last_node = Some(idx) == last_non_user;
            let item_id = items[idx].id.clone();

            ui.push_id(&item_id, |ui| match &mut items[idx].kind {
                TimelineKind::User { text, images } => {
                    ui.add_space(if idx == 0 { 4.0 } else { 16.0 });
                    ui.horizontal(|ui| {
                        // Flush left with the exact left edge of the centered chat column
                        ui.add_space(m.left_pad + m.rail_w * 0.28);
                        let bubble_max = (m.col_w + m.rail_w * 0.72).max(120.0);
                        egui::Frame::NONE
                            .fill(pal.accent.gamma_multiply(0.11).lerp_to_gamma(pal.surface, 0.55))
                            .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.24).lerp_to_gamma(pal.border, 0.4)))
                            .corner_radius(CornerRadius::same(14))
                            .inner_margin(egui::Margin::symmetric(14, 8))
                            .show(ui, |ui| {
                                let inner_w = (bubble_max - 28.0).max(96.0);
                                ui.vertical(|ui| {
                                    ui.set_max_width(inner_w);
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(text.as_str()).size(m.body_size).color(pal.fg),
                                        )
                                        .wrap(),
                                    );
                                    if !images.is_empty() {
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(format!("[{} image(s) attached]", images.len()))
                                                .size((m.body_size - 2.5).max(10.0))
                                                .color(pal.dim),
                                        );
                                    }
                                });
                            });
                    });
                    ui.add_space(6.0);
                }

                TimelineKind::Thinking {
                    text,
                    expanded,
                    finished,
                } => {
                    let row_top = ui.cursor().top();
                    let row_resp = ui.horizontal(|ui| {
                        ui.add_space(m.left_pad);
                        let (gutter_rect, _) =
                            ui.allocate_exact_size(Vec2::new(m.rail_w, 24.0), egui::Sense::hover());
                        let atom_center = egui::pos2(gutter_rect.center().x, gutter_rect.top() + 12.0);

                        ui.vertical(|ui| {
                            ui.set_width(m.col_w);
                            ui.set_max_width(m.col_w);
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            let cleaned_thought = text.replace('\n', " ");
                            let trimmed_thought = cleaned_thought.trim();
                            let preview: String = if trimmed_thought.chars().count() > 84 {
                                let head: String = trimmed_thought.chars().take(84).collect();
                                let cut = head
                                    .rfind(char::is_whitespace)
                                    .filter(|&i| i >= 48)
                                    .map(|i| head[..i].trim_end())
                                    .unwrap_or(head.trim_end());
                                format!("{cut}…")
                            } else {
                                trimmed_thought.to_string()
                            };
                            let chev = if *expanded { "▾" } else { "▸" };
                            let lbl = if *finished { "Thought" } else { "Thinking" };
                            let btn = egui::Button::new(
                                RichText::new(format!("{chev}  {lbl}"))
                                    .size((m.body_size - 1.5).max(11.0))
                                    .color(if !*finished { pal.violet } else { pal.dim }),
                            )
                            .fill(Color32::TRANSPARENT)
                            .frame(false);
                            ui.horizontal(|ui| {
                                ui.set_max_width(m.col_w);
                                if ui.add(btn).clicked() {
                                    *expanded = !*expanded;
                                }
                                if !preview.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(preview)
                                                .size((m.body_size - 2.0).max(10.5))
                                                .color(pal.dim.gamma_multiply(0.75)),
                                        )
                                        .truncate(),
                                    );
                                }
                            });
                            if *expanded && !text.is_empty() {
                                ui.add_space(4.0);
                                let card_resp = egui::Frame::NONE
                                    .fill(pal.tool_bg)
                                    .corner_radius(CornerRadius { nw: 0, ne: 8, sw: 0, se: 8 })
                                    .inner_margin(egui::Margin::symmetric(12, 8))
                                    .show(ui, |ui| {
                                        let card_w = (m.col_w - 24.0).max(96.0);
                                        ui.set_width(card_w);
                                        ui.set_max_width(card_w);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(text.as_str())
                                                    .size((m.body_size - 1.5).max(11.0))
                                                    .color(pal.dim),
                                            )
                                            .wrap(),
                                        );
                                    })
                                    .response;
                                ui.painter().vline(
                                    card_resp.rect.left(),
                                    card_resp.rect.y_range(),
                                    Stroke::new(2.0_f32, pal.violet.gamma_multiply(0.55)),
                                );
                                ui.add_space(4.0);
                            }
                        });
                        atom_center
                    });
                    let row_bottom = ui.cursor().top();
                    let atom_center = row_resp.inner;
                    paint_rail_segment(ui.painter(), atom_center.x, row_top, row_bottom, atom_center.y, prev_agent, next_agent, pal.border);
                    let motion = if streaming && is_last_node && !*finished {
                        AtomMotion::Active
                    } else {
                        AtomMotion::Paused
                    };
                    paint_hydrogen_atom(ui.painter(), atom_center, 7.5, pal.violet, pal.bg, motion, time, idx as f32 * 0.9);
                }

                TimelineKind::Tool {
                    name,
                    summary,
                    args_json,
                    result,
                    status,
                    expanded,
                    ..
                } => {
                    let row_top = ui.cursor().top();
                    let row_resp = ui.horizontal(|ui| {
                        ui.add_space(m.left_pad);
                        let (gutter_rect, _) =
                            ui.allocate_exact_size(Vec2::new(m.rail_w, 28.0), egui::Sense::hover());
                        let atom_center = egui::pos2(gutter_rect.center().x, gutter_rect.top() + 15.0);

                        ui.vertical(|ui| {
                            ui.set_width(m.col_w);
                            ui.set_max_width(m.col_w);
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            egui::Frame::NONE
                                .fill(pal.tool_bg)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(8.0)
                                .inner_margin(egui::Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    let inner_w = (m.col_w - 20.0).max(96.0);
                                    ui.set_width(inner_w);
                                    ui.set_max_width(inner_w);
                                    // Lay out right-aligned chevron + status badge FIRST so long
                                    // summaries truncate cleanly and never push status off-screen.
                                    let hdr = ui
                                        .allocate_ui_with_layout(
                                            Vec2::new(inner_w, 18.0),
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let chev = if *expanded { "▾" } else { "▸" };
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(chev)
                                                            .size(10.0)
                                                            .color(pal.dim),
                                                    )
                                                    .selectable(false),
                                                );
                                                let (st_txt, st_col) = match status {
                                                    ToolStatus::Running => ("Running", pal.amber),
                                                    ToolStatus::Done => ("Done", pal.success),
                                                    ToolStatus::Error => ("Error", pal.error),
                                                };
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(st_txt)
                                                            .size(11.0)
                                                            .color(st_col),
                                                    )
                                                    .selectable(false),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::left_to_right(egui::Align::Center),
                                                    |ui| {
                                                        let pretty_tool = if let Some(rest) = name.strip_prefix("jac__") {
                                                            rest.to_string()
                                                        } else if let Some(rest) = name.strip_prefix("mcp__") {
                                                            rest.replace("__", " · ")
                                                        } else {
                                                            name.clone()
                                                        };
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(pretty_tool)
                                                                    .size((m.body_size - 1.5).max(11.0))
                                                                    .strong()
                                                                    .color(pal.fg),
                                                            )
                                                            .selectable(false),
                                                        )
                                                        .on_hover_text(name.as_str());
                                                        let hdr_summary: Option<(&str, egui::Color32)> = if !summary.is_empty() {
                                                            Some((summary.as_str(), pal.dim))
                                                        } else if matches!(status, ToolStatus::Error) {
                                                            Some(("(truncated / invalid args)", pal.error.gamma_multiply(0.85)))
                                                        } else {
                                                            None
                                                        };
                                                        if let Some((sum_txt, sum_col)) = hdr_summary {
                                                            if ui.available_width() > 36.0 {
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        RichText::new(sum_txt)
                                                                            .monospace()
                                                                            .size((m.body_size - 2.5).max(10.0))
                                                                            .color(sum_col),
                                                                    )
                                                                    .truncate()
                                                                    .selectable(false),
                                                                );
                                                            }
                                                        }
                                                    },
                                                );
                                            },
                                        )
                                        .response
                                        .interact(egui::Sense::click())
                                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if hdr.clicked() {
                                        *expanded = !*expanded;
                                    }
                                    if *expanded {
                                        ui.separator();
                                        if !args_json.is_empty() && args_json != "{}" {
                                            ui.label(RichText::new("Arguments").size(10.5).color(pal.dim));
                                            let formatted_args = serde_json::from_str::<serde_json::Value>(args_json.as_str())
                                                .ok()
                                                .and_then(|v| serde_json::to_string_pretty(&v).ok())
                                                .unwrap_or_else(|| args_json.replace("\\n", "\n"));
                                            const ARGS_HEAD_CHARS: usize = 700;
                                            const ARGS_TAIL_CHARS: usize = 500;
                                            let arg_chars = formatted_args.chars().count();
                                            let args_preview = if arg_chars > ARGS_HEAD_CHARS + ARGS_TAIL_CHARS + 64 {
                                                let h: String = formatted_args.chars().take(ARGS_HEAD_CHARS).collect();
                                                let t: String = formatted_args.chars().skip(arg_chars - ARGS_TAIL_CHARS).collect();
                                                let omitted = arg_chars - ARGS_HEAD_CHARS - ARGS_TAIL_CHARS;
                                                format!("{h}\n… ({omitted} chars omitted) …\n{t}")
                                            } else {
                                                formatted_args
                                            };
                                            egui::ScrollArea::vertical()
                                                .id_salt(format!("tool_args_{item_id}"))
                                                .max_height(180.0)
                                                .auto_shrink([false, true])
                                                .show(ui, |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&args_preview)
                                                                .monospace()
                                                                .size((m.body_size - 2.5).max(10.5))
                                                                .color(pal.fg.gamma_multiply(0.85)),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                        }
                                        if let Some(res) = result {
                                            ui.add_space(4.0);
                                            ui.horizontal(|ui| {
                                                ui.set_width(inner_w);
                                                ui.label(RichText::new("Result").size(10.5).color(pal.dim));
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        let ckey = format!("tool:{item_id}");
                                                        let copied = copied_until
                                                            .get(&ckey)
                                                            .is_some_and(|&u| time < u);
                                                        let lbl = if copied { "Copied!" } else { "Copy" };
                                                        if ui.small_button(lbl).clicked() {
                                                            ui.ctx().copy_text(res.clone());
                                                            copied_until.insert(ckey, time + 1.5);
                                                        }
                                                    },
                                                );
                                            });
                                            const TOOL_RESULT_HEAD_CHARS: usize = 900;
                                            const TOOL_RESULT_TAIL_CHARS: usize = 1600;
                                            let total_chars = res.chars().count();
                                            let preview: String = if total_chars > TOOL_RESULT_HEAD_CHARS + TOOL_RESULT_TAIL_CHARS + 64 {
                                                let h: String = res.chars().take(TOOL_RESULT_HEAD_CHARS).collect();
                                                let t: String = res.chars().skip(total_chars - TOOL_RESULT_TAIL_CHARS).collect();
                                                let omitted = total_chars - TOOL_RESULT_HEAD_CHARS - TOOL_RESULT_TAIL_CHARS;
                                                format!("{h}\n… ({omitted} chars omitted) …\n{t}")
                                            } else {
                                                res.clone()
                                            };
                                            egui::ScrollArea::vertical()
                                                .id_salt(format!("tool_res_{item_id}"))
                                                .max_height(240.0)
                                                .auto_shrink([false, true])
                                                .show(ui, |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&preview)
                                                                .monospace()
                                                                .size((m.body_size - 2.5).max(10.5))
                                                                .color(if matches!(status, ToolStatus::Error) {
                                                                    pal.error
                                                                } else {
                                                                    pal.dim
                                                                }),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                        }
                                    }
                                });
                            ui.add_space(3.0);
                        });
                        atom_center
                    });
                    let row_bottom = ui.cursor().top();
                    let atom_center = row_resp.inner;
                    paint_rail_segment(ui.painter(), atom_center.x, row_top, row_bottom, atom_center.y, prev_agent, next_agent, pal.border);
                    let col = match status {
                        ToolStatus::Error => pal.error,
                        _ => pal.success,
                    };
                    let motion = if matches!(status, ToolStatus::Running) && streaming {
                        AtomMotion::Active
                    } else {
                        AtomMotion::Paused
                    };
                    paint_hydrogen_atom(ui.painter(), atom_center, 7.5, col, pal.bg, motion, time, idx as f32 * 1.1);
                }

                TimelineKind::Assistant { text } => {
                    let row_top = ui.cursor().top();
                    let row_resp = ui.horizontal(|ui| {
                        ui.add_space(m.left_pad);
                        let (gutter_rect, _) =
                            ui.allocate_exact_size(Vec2::new(m.rail_w, 26.0), egui::Sense::hover());
                        let atom_center = egui::pos2(gutter_rect.center().x, gutter_rect.top() + 14.0);

                        ui.vertical(|ui| {
                            ui.set_width(m.col_w);
                            ui.set_max_width(m.col_w);
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            ui.add_space(4.0);
                            render_markdown_cached(
                                ui,
                                &item_id,
                                text,
                                pal,
                                m.col_w,
                                m.body_size,
                                time,
                                md_cache,
                                copied_until,
                            );
                            let is_short_transition = next_agent && text.chars().count() < 140 && !text.contains("```");
                            if !text.is_empty() && !(streaming && is_last_node) && !is_short_transition {
                                ui.horizontal(|ui| {
                                    let ckey = format!("msg:{item_id}");
                                    let copied =
                                        copied_until.get(&ckey).is_some_and(|&u| time < u);
                                    let btn_lbl = if copied { "Copied!" } else { "Copy" };
                                    let btn = egui::Button::new(
                                        RichText::new(btn_lbl)
                                            .size(10.5)
                                            .color(if copied { pal.success } else { pal.dim }),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .frame(false);
                                    if ui
                                        .add(btn)
                                        .on_hover_text("Copy message markdown")
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(text.clone());
                                        copied_until.insert(ckey, time + 1.5);
                                    }
                                });
                            }
                            ui.add_space(8.0);
                        });
                        atom_center
                    });
                    let row_bottom = ui.cursor().top();
                    let atom_center = row_resp.inner;
                    paint_rail_segment(ui.painter(), atom_center.x, row_top, row_bottom, atom_center.y, prev_agent, next_agent, pal.border);
                    let motion = if is_last_node {
                        if streaming {
                            AtomMotion::Active
                        } else {
                            AtomMotion::IdleOrbit
                        }
                    } else {
                        AtomMotion::Paused
                    };
                    paint_hydrogen_atom(ui.painter(), atom_center, 7.5, pal.accent, pal.bg, motion, time, idx as f32 * 0.7);
                }

                TimelineKind::Error { text } => {
                    let row_top = ui.cursor().top();
                    let row_resp = ui.horizontal(|ui| {
                        ui.add_space(m.left_pad);
                        let (gutter_rect, _) =
                            ui.allocate_exact_size(Vec2::new(m.rail_w, 26.0), egui::Sense::hover());
                        let atom_center = egui::pos2(gutter_rect.center().x, gutter_rect.top() + 14.0);
                        ui.vertical(|ui| {
                            ui.set_width(m.col_w);
                            ui.set_max_width(m.col_w);
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                            ui.label(RichText::new("Error").size(11.5).strong().color(pal.error));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(text.as_str())
                                        .size((m.body_size - 1.0).max(11.5))
                                        .color(pal.error),
                                )
                                .wrap(),
                            );
                            ui.add_space(6.0);
                        });
                        atom_center
                    });
                    let row_bottom = ui.cursor().top();
                    let atom_center = row_resp.inner;
                    paint_rail_segment(ui.painter(), atom_center.x, row_top, row_bottom, atom_center.y, prev_agent, next_agent, pal.border);
                    paint_hydrogen_atom(ui.painter(), atom_center, 7.5, pal.error, pal.bg, AtomMotion::Paused, time, 0.0);
                }
            });
        }

        // Cold-start / prefill live status indicator so GPU model spin-up never shows an empty void
        if streaming && last_non_user.is_none() {
            let (m_label, is_local) = self.active_model_display();
            let status_msg = if is_local && !self.strata_loaded {
                format!("Loading {m_label} into GPU VRAM…")
            } else {
                format!("Waiting for {m_label}…")
            };
            let row_top = ui.cursor().top();
            let row_resp = ui.horizontal(|ui| {
                ui.add_space(m.left_pad);
                let (gutter_rect, _) =
                    ui.allocate_exact_size(Vec2::new(m.rail_w, 28.0), egui::Sense::hover());
                let atom_center = egui::pos2(gutter_rect.center().x, gutter_rect.top() + 14.0);
                ui.vertical(|ui| {
                    ui.set_width(m.col_w);
                    egui::Frame::NONE
                        .fill(pal.violet.gamma_multiply(0.09).lerp_to_gamma(pal.tool_bg, 0.5))
                        .stroke(Stroke::new(1.0_f32, pal.violet.gamma_multiply(0.32)))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(12, 7))
                        .show(ui, |ui| {
                            let inner_load_w = (m.col_w - 26.0).max(80.0);
                            ui.set_width(inner_load_w);
                            ui.set_max_width(inner_load_w);
                            ui.horizontal(|ui| {
                                ui.set_max_width(inner_load_w);
                                ui.spinner();
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(status_msg)
                                            .size((m.body_size - 1.5).max(11.0))
                                            .color(pal.fg.gamma_multiply(0.88)),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                });
                atom_center
            });
            let row_bottom = ui.cursor().top();
            let atom_center = row_resp.inner;
            paint_rail_segment(ui.painter(), atom_center.x, row_top, row_bottom, atom_center.y, false, false, pal.border);
            paint_hydrogen_atom(ui.painter(), atom_center, 7.5, pal.violet, pal.bg, AtomMotion::Active, time, 0.3);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
        }
    }

    fn render_composer(&mut self, ui: &mut Ui, pal: &JacPalette, max_w: f32) -> Option<ChatAction> {
        let mut action = None;
        let avail_w = ui.available_width();
        let m = ChatMetrics::for_width(avail_w);
        let box_w = (avail_w - 24.0).min(max_w).max(150.0);
        let side = ((avail_w - box_w) * 0.5).max(10.0);

        ui.horizontal(|ui| {
            ui.add_space(side);
            let border_col = if self.voice_status.is_active() {
                match self.voice_status {
                    VoiceStatus::Speaking => pal.violet.gamma_multiply(0.65),
                    VoiceStatus::Listening => pal.success.gamma_multiply(0.55),
                    VoiceStatus::Loading => pal.amber.gamma_multiply(0.55),
                    VoiceStatus::Muted => pal.dim.gamma_multiply(0.45),
                    VoiceStatus::Off => pal.border_strong,
                }
            } else {
                match self.permission {
                    PermissionMode::Bypass => pal.amber.gamma_multiply(0.32).lerp_to_gamma(pal.border_strong, 0.6),
                    _ => pal.border_strong,
                }
            };
            let inner_w = (box_w - 28.0).max(110.0);
            egui::Frame::NONE
                .fill(pal.surface)
                .stroke(Stroke::new(1.0_f32, border_col))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::symmetric(14, 11))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(inner_w);

                        // Live Full-Duplex Voice Ribbon (only rendered while Voice is active)
                        if self.voice_status.is_active() {
                            let time = ui.input(|i| i.time) as f32;
                            let (dot_col, status_txt) = match self.voice_status {
                                VoiceStatus::Loading => (
                                    pal.amber,
                                    self.voice_detail
                                        .clone()
                                        .unwrap_or_else(|| "Loading Plato 80ms Voice…".into()),
                                ),
                                VoiceStatus::Listening => {
                                    let ms = if self.voice_step_ms > 0.5 {
                                        format!(" · {:.0}ms", self.voice_step_ms)
                                    } else {
                                        String::new()
                                    };
                                    (pal.success, format!("Plato Voice live · Listening{ms}"))
                                }
                                VoiceStatus::Speaking => {
                                    (pal.violet, "Plato speaking · Talk anytime to interrupt".into())
                                }
                                VoiceStatus::Muted => (pal.dim, "Plato Voice · Mic muted".into()),
                                VoiceStatus::Off => (pal.dim, String::new()),
                            };
                            egui::Frame::NONE
                                .fill(dot_col.gamma_multiply(0.09))
                                .stroke(Stroke::new(1.0_f32, dot_col.gamma_multiply(0.28)))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(egui::Margin::symmetric(9, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.set_width((inner_w - 18.0).max(80.0));
                                        ui.spacing_mut().item_spacing.x = 7.0;
                                        let (dr, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                                        let pulse = if matches!(self.voice_status, VoiceStatus::Loading | VoiceStatus::Speaking) {
                                            0.55 + 0.45 * (time * 4.5).sin().abs()
                                        } else {
                                            1.0
                                        };
                                        ui.painter().circle_filled(dr.center(), 3.6, dot_col.gamma_multiply(pulse));

                                        // Mini 5-bar live voice activity meter
                                        let (mr, _) = ui.allocate_exact_size(Vec2::new(22.0, 12.0), egui::Sense::hover());
                                        let level = if self.voice_status == VoiceStatus::Speaking {
                                            0.55 + 0.35 * (time * 8.0).sin().abs()
                                        } else if self.voice_status == VoiceStatus::Listening {
                                            (self.voice_rms * 7.5).clamp(0.12, 1.0)
                                        } else {
                                            0.12
                                        };
                                        for i in 0..5 {
                                            let phase = (time * 6.5 + i as f32 * 1.1).sin().abs();
                                            let h = (2.5 + 9.0 * level * (0.45 + 0.55 * phase)).clamp(2.5, 11.5);
                                            let x = mr.left() + i as f32 * 4.5 + 1.5;
                                            let bar = egui::Rect::from_center_size(
                                                egui::pos2(x, mr.center().y),
                                                Vec2::new(2.4, h),
                                            );
                                            ui.painter().rect_filled(bar, CornerRadius::same(1), dot_col);
                                        }

                                        ui.label(RichText::new(status_txt).size(11.0).color(pal.fg.gamma_multiply(0.92)));

                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            let end_btn = egui::Button::new(
                                                RichText::new("End").size(10.5).color(Color32::from_rgb(248, 113, 113)),
                                            )
                                            .fill(Color32::from_rgb(239, 68, 68).gamma_multiply(0.14))
                                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(239, 68, 68).gamma_multiply(0.35)))
                                            .corner_radius(999.0);
                                            if ui.add(end_btn).on_hover_text("Stop Plato Voice & free GPU VRAM").clicked() {
                                                action = Some(ChatAction::ToggleVoice);
                                            }

                                            if matches!(self.voice_status, VoiceStatus::Listening | VoiceStatus::Muted | VoiceStatus::Speaking) {
                                                let is_muted = self.voice_status == VoiceStatus::Muted;
                                                let mute_lbl = if is_muted { "Unmute" } else { "Mute" };
                                                let mute_btn = egui::Button::new(
                                                    RichText::new(mute_lbl).size(10.5).color(if is_muted { pal.amber } else { pal.dim }),
                                                )
                                                .fill(pal.surface)
                                                .stroke(Stroke::new(1.0_f32, pal.border_strong))
                                                .corner_radius(999.0);
                                                if ui.add(mute_btn).clicked() {
                                                    action = Some(ChatAction::ToggleVoiceMute);
                                                }
                                            }

                                            if self.voice_status == VoiceStatus::Speaking {
                                                let cut_btn = egui::Button::new(
                                                    RichText::new("Cut off").size(10.5).color(pal.violet),
                                                )
                                                .fill(pal.violet.gamma_multiply(0.14))
                                                .stroke(Stroke::new(1.0_f32, pal.violet.gamma_multiply(0.4)))
                                                .corner_radius(999.0);
                                                if ui.add(cut_btn).on_hover_text("Interrupt Plato immediately").clicked() {
                                                    action = Some(ChatAction::VoiceBargeIn);
                                                }
                                            }
                                        });
                                    });
                                });
                            ui.add_space(6.0);
                        }

                        let composer_id = ui.make_persistent_id("jac_chat_composer_input");
                        let composer_focused = ui.memory(|m| m.focused() == Some(composer_id));
                        // Consume plain Enter BEFORE TextEdit runs so Enter-to-send never splits
                        // mid-draft text with an unwanted newline (Shift+Enter still inserts newlines).
                        let enter_send = if !self.streaming && composer_focused {
                            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                        } else {
                            false
                        };
                        let hint = if self.voice_status.is_active() {
                            "Talk into your AirPods, or type here seamlessly…"
                        } else {
                            "Ask JAC anything… (/ for commands)"
                        };
                        let edit_resp = ui.add(
                            egui::TextEdit::multiline(&mut self.draft)
                                .id(composer_id)
                                .hint_text(RichText::new(hint).color(pal.dim))
                                .text_color(pal.fg)
                                .desired_rows(2)
                                .desired_width(inner_w)
                                .frame(false)
                                .font(FontId::proportional((m.body_size - 0.5).max(12.0))),
                        );
                        if self.composer_focus_req && !self.model_picker_open && self.renaming_conv_id.is_none() {
                            edit_resp.request_focus();
                            self.composer_focus_req = false;
                        }

                    if !self.attached_images.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            let mut remove_idx = None;
                            for (i, p) in self.attached_images.iter().enumerate() {
                                let name = std::path::Path::new(p)
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("image");
                                if ui.small_button(format!("🖼 {name} ×")).clicked() {
                                    remove_idx = Some(i);
                                }
                            }
                            if let Some(i) = remove_idx {
                                self.attached_images.remove(i);
                            }
                        });
                    }

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.set_width(inner_w);
                        ui.spacing_mut().item_spacing.x = 7.0;
                        // Bypass / Permission pill
                        let (p_col, p_bg) = match self.permission {
                            PermissionMode::Bypass => (pal.amber, pal.amber.gamma_multiply(0.12)),
                            PermissionMode::Plan => (pal.accent, pal.accent.gamma_multiply(0.12)),
                            _ => (pal.dim, pal.tool_bg),
                        };
                        let mode_btn = egui::Button::new(
                            RichText::new(format!("● {}", self.permission.label()))
                                .size(11.5)
                                .color(p_col),
                        )
                        .fill(p_bg)
                        .stroke(Stroke::new(1.0_f32, p_col.gamma_multiply(0.35)))
                        .corner_radius(999.0);
                        if ui.add(mode_btn).clicked() {
                            self.permission = self.permission.next();
                            action = Some(ChatAction::CyclePermission(self.permission));
                        }

                        // Effort pill (local Strata/GGUF + OpenRouter models)
                        if self.supports_effort() {
                            let eff_col = match self.effort {
                                EffortMode::Auto => pal.accent,
                                EffortMode::None => pal.dim,
                                EffortMode::Low => pal.success,
                                EffortMode::Medium => pal.amber,
                                EffortMode::High => Color32::from_rgb(245, 156, 99),
                                EffortMode::Max => pal.violet,
                            };
                            let eff_btn = egui::Button::new(
                                RichText::new(format!("Effort: {}", self.effort.label()))
                                    .size(11.5)
                                    .color(eff_col),
                            )
                            .fill(eff_col.gamma_multiply(0.11))
                            .stroke(Stroke::new(1.0_f32, eff_col.gamma_multiply(0.35)))
                            .corner_radius(999.0);
                            let r = ui
                                .add(eff_btn)
                                .on_hover_text("Click to cycle reasoning effort (right-click reverse): Auto · Off · Low · Med · High · Max");
                            if r.clicked() {
                                self.effort = self.effort.cycle(true);
                                action = Some(ChatAction::CycleEffort(self.effort));
                            } else if r.secondary_clicked() {
                                self.effort = self.effort.cycle(false);
                                action = Some(ChatAction::CycleEffort(self.effort));
                            }
                        }

                        if inner_w >= 545.0 {
                            ui.label(
                                RichText::new("Enter to send · Shift+Enter for new line")
                                    .size(11.0)
                                    .color(pal.dim.gamma_multiply(0.55)),
                            );
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.streaming {
                                let (sr, sresp) = ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::click());
                                ui.painter().rect_filled(sr, CornerRadius::same(8), Color32::from_rgb(220, 38, 38));
                                paint_icon(ui.painter(), Icon::Stop, sr.center(), 12.0, Color32::WHITE);
                                if sresp.on_hover_text("Stop response").clicked() {
                                    action = Some(ChatAction::Abort);
                                }
                            } else {
                                let can_send = !self.draft.trim().is_empty() || !self.attached_images.is_empty();
                                let (sr, sresp) = ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::click());
                                let fill = if can_send {
                                    if sresp.hovered() {
                                        pal.accent.lerp_to_gamma(Color32::WHITE, 0.14)
                                    } else {
                                        pal.accent
                                    }
                                } else {
                                    pal.accent.gamma_multiply(0.55)
                                };
                                ui.painter().rect_filled(sr, CornerRadius::same(8), fill);
                                paint_icon(
                                    ui.painter(),
                                    Icon::ArrowUp,
                                    sr.center(),
                                    13.0,
                                    if can_send { Color32::WHITE } else { Color32::WHITE.gamma_multiply(0.8) },
                                );
                                if (sresp.on_hover_text("Send (Enter)").clicked() && can_send)
                                    || ((edit_resp.has_focus() || composer_focused) && enter_send && can_send)
                                {
                                    let p = self.draft.trim().to_string();
                                    self.draft.clear();
                                    let imgs = std::mem::take(&mut self.attached_images);
                                    action = Some(ChatAction::Send { prompt: p, images: imgs });
                                }
                            }

                            let (ar, aresp) = ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::click());
                            if aresp.hovered() {
                                ui.painter().rect_filled(ar, CornerRadius::same(7), pal.surface_hover);
                            }
                            paint_icon(
                                ui.painter(),
                                Icon::Plus,
                                ar.center(),
                                12.5,
                                if aresp.hovered() { pal.fg } else { pal.dim },
                            );
                            if aresp.on_hover_text("Attach image").clicked() {
                                if let Some(files) = rfd::FileDialog::new()
                                    .add_filter("Images", &["png", "jpg", "jpeg", "webp", "bmp"])
                                    .pick_files()
                                {
                                    for f in files {
                                        self.attached_images.push(f.display().to_string());
                                    }
                                }
                            }

                            // Crisp 80 ms Plato Full-Duplex Voice toggle button
                            let (vr, vresp) = ui.allocate_exact_size(Vec2::new(66.0, 26.0), egui::Sense::click());
                            let (v_fg, v_bg, v_stroke, v_icon, v_lbl) = match self.voice_status {
                                VoiceStatus::Off => (
                                    if vresp.hovered() { pal.fg } else { pal.dim },
                                    if vresp.hovered() { pal.surface_hover } else { pal.tool_bg },
                                    pal.border_strong,
                                    Icon::Mic,
                                    "Voice",
                                ),
                                VoiceStatus::Loading => (
                                    pal.amber,
                                    pal.amber.gamma_multiply(0.14),
                                    pal.amber.gamma_multiply(0.55),
                                    Icon::Mic,
                                    "Load…",
                                ),
                                VoiceStatus::Listening => (
                                    pal.success,
                                    pal.success.gamma_multiply(0.16),
                                    pal.success.gamma_multiply(0.65),
                                    Icon::Mic,
                                    "Live",
                                ),
                                VoiceStatus::Speaking => (
                                    pal.violet,
                                    pal.violet.gamma_multiply(0.18),
                                    pal.violet.gamma_multiply(0.75),
                                    Icon::Mic,
                                    "Talk",
                                ),
                                VoiceStatus::Muted => (
                                    pal.amber,
                                    pal.amber.gamma_multiply(0.12),
                                    pal.amber.gamma_multiply(0.45),
                                    Icon::MicOff,
                                    "Muted",
                                ),
                            };
                            ui.painter().rect_filled(vr, CornerRadius::same(13), v_bg);
                            ui.painter().rect_stroke(vr, CornerRadius::same(13), Stroke::new(1.0_f32, v_stroke), StrokeKind::Inside);
                            paint_icon(
                                ui.painter(),
                                v_icon,
                                egui::pos2(vr.left() + 14.0, vr.center().y),
                                12.5,
                                v_fg,
                            );
                            ui.painter().text(
                                egui::pos2(vr.left() + 24.0, vr.center().y),
                                egui::Align2::LEFT_CENTER,
                                v_lbl,
                                FontId::proportional(11.5),
                                v_fg,
                            );
                            let v_tip = match self.voice_status {
                                VoiceStatus::Off => "Start 80 ms Plato Full-Duplex Voice (AirPods — auto-frees Plato-v4 VRAM)",
                                VoiceStatus::Loading => "Click to cancel Plato Voice loading",
                                VoiceStatus::Muted => "Click to unmute mic · Right-click to end Voice",
                                _ => "Click to end Plato Voice & free VRAM · Right-click to mute/unmute mic",
                            };
                            let vresp = vresp.on_hover_text(v_tip);
                            if vresp.clicked() {
                                if self.voice_status == VoiceStatus::Muted {
                                    action = Some(ChatAction::ToggleVoiceMute);
                                } else {
                                    action = Some(ChatAction::ToggleVoice);
                                }
                            } else if vresp.secondary_clicked() && self.voice_status.is_active() {
                                if self.voice_status == VoiceStatus::Muted {
                                    action = Some(ChatAction::ToggleVoice);
                                } else {
                                    action = Some(ChatAction::ToggleVoiceMute);
                                }
                            }
                        });
                    });
                    });
                });
        });

        action
    }

    fn render_history_dropdown(
        &mut self,
        ctx: &egui::Context,
        anchor: egui::Pos2,
        pal: &JacPalette,
    ) -> Option<ChatAction> {
        let mut action = None;
        egui::Area::new(egui::Id::new("jac_conversations_popover"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 28,
                        spread: 0,
                        color: Color32::from_black_alpha(if pal.is_light { 28 } else { 140 }),
                    })
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(330.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Conversations")
                                    .size(12.0)
                                    .strong()
                                    .color(pal.fg),
                            );
                            if !self.history_list.is_empty() {
                                ui.label(
                                    RichText::new(format!("({})", self.history_list.len()))
                                        .size(11.0)
                                        .color(pal.dim),
                                );
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("×").clicked() {
                                    self.history_open = false;
                                }
                                if ui.small_button("+ New").clicked() {
                                    self.history_open = false;
                                    action = Some(ChatAction::NewChat);
                                }
                            });
                        });
                        ui.add_space(4.0);
                        ui.separator();
                        ui.add_space(4.0);

                        if self.history_list.is_empty() {
                            // Calm, graceful empty state
                            ui.add_space(14.0);
                            let (ir, _) =
                                ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), egui::Sense::hover());
                            paint_icon(ui.painter(), Icon::Chat, ir.center(), 18.0, pal.dim.gamma_multiply(0.7));
                            ui.vertical_centered(|ui| {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("No conversations yet")
                                        .size(12.5)
                                        .color(pal.fg.gamma_multiply(0.85)),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new("Send a message to start your first thread.")
                                        .size(11.0)
                                        .color(pal.dim),
                                );
                            });
                            ui.add_space(16.0);
                        } else {
                            let mut start_rename: Option<(String, String)> = None;
                            let mut commit_rename = false;
                            let mut cancel_rename = false;

                            egui::ScrollArea::vertical()
                                .id_salt("conv_history_list")
                                .max_height(280.0)
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    for meta in self.history_list.iter().take(30) {
                                        let is_renaming =
                                            self.renaming_conv_id.as_deref() == Some(meta.id.as_str());
                                        let ws_short = meta
                                            .workspace
                                            .rsplit(['\\', '/'])
                                            .next()
                                            .unwrap_or(&meta.workspace);
                                        let title = if meta.title.trim().is_empty() {
                                            "Untitled conversation"
                                        } else {
                                            meta.title.trim()
                                        };

                                        if is_renaming {
                                            egui::Frame::NONE
                                                .fill(pal.tool_bg)
                                                .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.55)))
                                                .corner_radius(CornerRadius::same(6))
                                                .inner_margin(egui::Margin::symmetric(8, 5))
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        let ed = ui.add(
                                                            egui::TextEdit::singleline(&mut self.rename_draft)
                                                                .desired_width(226.0)
                                                                .font(FontId::proportional(12.2))
                                                                .hint_text("Conversation name…"),
                                                        );
                                                        if self.rename_focus_req {
                                                            ed.request_focus();
                                                            self.rename_focus_req = false;
                                                        }
                                                        if ed.lost_focus()
                                                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                                        {
                                                            commit_rename = true;
                                                        }
                                                        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                                            cancel_rename = true;
                                                        }
                                                        if ui
                                                            .small_button("✓")
                                                            .on_hover_text("Save name (Enter)")
                                                            .clicked()
                                                        {
                                                            commit_rename = true;
                                                        }
                                                        if ui
                                                            .small_button("×")
                                                            .on_hover_text("Cancel (Esc)")
                                                            .clicked()
                                                        {
                                                            cancel_rename = true;
                                                        }
                                                    });
                                                });
                                            continue;
                                        }

                                        let mut deleted = false;
                                        let row_resp = egui::Frame::NONE
                                            .corner_radius(CornerRadius::same(6))
                                            .inner_margin(egui::Margin::symmetric(8, 5))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.vertical(|ui| {
                                                        ui.set_max_width(262.0);
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(title)
                                                                    .size(12.2)
                                                                    .color(pal.fg),
                                                            )
                                                            .truncate()
                                                            .selectable(false),
                                                        );
                                                        if !ws_short.is_empty() && ws_short != "global" {
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(ws_short)
                                                                        .size(10.5)
                                                                        .color(pal.dim),
                                                                )
                                                                .truncate()
                                                                .selectable(false),
                                                            );
                                                        }
                                                    });
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(egui::Align::Center),
                                                        |ui| {
                                                            if ui
                                                                .add(
                                                                    egui::Button::new(
                                                                        RichText::new("×")
                                                                            .size(12.5)
                                                                            .color(pal.dim),
                                                                    )
                                                                    .fill(Color32::TRANSPARENT)
                                                                    .frame(false),
                                                                )
                                                                .on_hover_text("Delete conversation")
                                                                .clicked()
                                                            {
                                                                deleted = true;
                                                                action = Some(
                                                                    ChatAction::DeleteConversation(
                                                                        meta.id.clone(),
                                                                    ),
                                                                );
                                                            }
                                                        },
                                                    );
                                                });
                                            })
                                            .response
                                            .interact(egui::Sense::click());

                                        if row_resp.hovered() {
                                            ui.painter().rect_filled(
                                                row_resp.rect,
                                                CornerRadius::same(6),
                                                pal.fg.gamma_multiply(0.06),
                                            );
                                        }

                                        // Right-click context menu: Rename / Delete
                                        row_resp.context_menu(|ui| {
                                            ui.set_min_width(130.0);
                                            if ui.button("Rename").clicked() {
                                                start_rename =
                                                    Some((meta.id.clone(), title.to_string()));
                                                ui.close_menu();
                                            }
                                            if ui
                                                .button(RichText::new("Delete").color(pal.error))
                                                .clicked()
                                            {
                                                deleted = true;
                                                action = Some(ChatAction::DeleteConversation(
                                                    meta.id.clone(),
                                                ));
                                                ui.close_menu();
                                            }
                                        });

                                        if row_resp.clicked() && !deleted && action.is_none() {
                                            self.history_open = false;
                                            action = Some(ChatAction::LoadConversation(meta.id.clone()));
                                        }
                                    }
                                });

                            if let Some((id, cur_title)) = start_rename {
                                self.renaming_conv_id = Some(id);
                                self.rename_draft = cur_title;
                                self.rename_focus_req = true;
                            }
                            if commit_rename {
                                if let Some(id) = self.renaming_conv_id.take() {
                                    let trimmed = self.rename_draft.trim().to_string();
                                    if !trimmed.is_empty() {
                                        action = Some(ChatAction::RenameConversation {
                                            id,
                                            title: trimmed,
                                        });
                                    }
                                }
                                self.rename_draft.clear();
                            } else if cancel_rename {
                                self.renaming_conv_id = None;
                                self.rename_draft.clear();
                            }
                        }
                    });
            });
        action
    }

    fn render_model_picker(
        &mut self,
        ctx: &egui::Context,
        anchor: egui::Pos2,
        pal: &JacPalette,
    ) -> Option<ChatAction> {
        let mut action = None;
        egui::Area::new(egui::Id::new("jac_model_picker_popover"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 28,
                        spread: 0,
                        color: Color32::from_black_alpha(if pal.is_light { 28 } else { 140 }),
                    })
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(410.0);
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(self.model_picker_local_tab, RichText::new("Local").strong())
                                .clicked()
                            {
                                self.model_picker_local_tab = true;
                            }
                            if ui
                                .selectable_label(!self.model_picker_local_tab, RichText::new("Cloud").strong())
                                .clicked()
                            {
                                self.model_picker_local_tab = false;
                            }
                            ui.add(
                                egui::TextEdit::singleline(&mut self.model_search)
                                    .hint_text("Filter models…")
                                    .desired_width(210.0),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("×").clicked() {
                                    self.model_picker_open = false;
                                }
                            });
                        });
                        ui.separator();
                        let q = self.model_search.trim().to_lowercase();
                        let list = if self.model_picker_local_tab {
                            &self.local_models
                        } else {
                            &self.cloud_models
                        };
                        let filtered: Vec<_> = list
                            .iter()
                            .filter(|m| {
                                q.is_empty()
                                    || m.label.to_lowercase().contains(&q)
                                    || m.id.to_lowercase().contains(&q)
                            })
                            .take(80)
                            .collect();
                        if filtered.is_empty() {
                            ui.add_space(12.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(if self.model_picker_local_tab {
                                        "No local models found"
                                    } else {
                                        "No cloud models loaded (check OpenRouter key in Settings)"
                                    })
                                    .size(11.5)
                                    .color(pal.dim),
                                );
                            });
                            ui.add_space(12.0);
                        } else {
                            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                for m in filtered {
                                    let active = norm_id(&m.id) == norm_id(&self.active_model_id);
                                    ui.horizontal(|ui| {
                                        let lbl = if m.size_label.is_empty() {
                                            m.label.clone()
                                        } else {
                                            format!("{}  ({})", m.label, m.size_label)
                                        };
                                        if ui.selectable_label(active, RichText::new(lbl).size(12.2)).clicked() {
                                            self.active_model_id = m.id.clone();
                                            self.model_picker_open = false;
                                            action = Some(ChatAction::SelectModel(m.id.clone()));
                                        }
                                    });
                                }
                            });
                        }
                    });
            });
        action
    }
}

fn paint_rail_segment(
    painter: &egui::Painter,
    x: f32,
    top: f32,
    bottom: f32,
    atom_y: f32,
    connect_up: bool,
    connect_down: bool,
    color: Color32,
) {
    if connect_up && atom_y > top {
        painter.vline(x, top..=atom_y, Stroke::new(1.0_f32, color));
    }
    if connect_down && bottom > atom_y {
        painter.vline(x, atom_y..=bottom, Stroke::new(1.0_f32, color));
    }
}

#[derive(Debug, Clone, Copy)]
struct ChatMetrics {
    left_pad: f32,
    rail_w: f32,
    col_w: f32,
    body_size: f32,
}

impl ChatMetrics {
    /// Fluidly adapt margins, column width, and typography to the exact Chat dock pane width
    /// so text reflows and scales smoothly whether Chat is a narrow 340px split or a wide monitor.
    fn for_width(pane_w: f32) -> Self {
        let w = pane_w.max(180.0);
        let t = ((w - 380.0) / 560.0).clamp(0.0, 1.0);
        let body_size = 12.2 + t * 2.3 + if w > 1200.0 { ((w - 1200.0) / 800.0).clamp(0.0, 0.7) } else { 0.0 };
        let rail_w = if w < 460.0 { 26.0 } else { 34.0 };
        let side_margin = if w < 460.0 { 8.0 } else { 18.0 };
        // Center comfortably on ultrawide full-screen (>1200px) while filling 100% of split panes
        let max_readable = 1140.0_f32;
        let usable = (w - side_margin * 2.0 - 10.0).max(140.0);
        let total_col = usable.min(max_readable);
        let left_pad = ((w - total_col) * 0.5).max(side_margin);
        let col_w = (total_col - rail_w).max(110.0);
        Self {
            left_pad,
            rail_w,
            col_w,
            body_size,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct MdSpan {
    text: String,
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct MdTable {
    alignments: Vec<Alignment>,
    header: Vec<Vec<MdSpan>>,
    rows: Vec<Vec<Vec<MdSpan>>>,
}

fn spans_plain_len(spans: &[MdSpan]) -> usize {
    spans.iter().map(|s| s.text.chars().count()).sum()
}

fn build_spans_job(
    spans: &[MdSpan],
    base_size: f32,
    is_heading: bool,
    max_width: f32,
    pal: &JacPalette,
) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap = TextWrapping {
        max_width: max_width.max(40.0),
        ..Default::default()
    };
    let strong_col = if pal.is_light {
        Color32::from_rgb(14, 18, 26)
    } else {
        Color32::from_rgb(246, 249, 255)
    };
    let code_col = if pal.is_light {
        pal.accent
    } else {
        pal.accent.lerp_to_gamma(Color32::WHITE, 0.35)
    };
    let code_bg = if pal.is_light {
        pal.surface_hover
    } else {
        pal.tool_bg
    };

    for s in spans {
        if s.text.is_empty() {
            continue;
        }
        let mut fmt = TextFormat {
            font_id: if s.code {
                FontId::monospace((base_size - 1.0).max(10.0))
            } else {
                FontId::proportional(base_size)
            },
            color: if s.code {
                code_col
            } else if s.strike {
                pal.dim
            } else if s.bold || is_heading {
                strong_col
            } else {
                pal.fg
            },
            italics: s.italic,
            background: if s.code { code_bg } else { Color32::TRANSPARENT },
            strikethrough: if s.strike {
                Stroke::new(1.0_f32, pal.dim)
            } else {
                Stroke::NONE
            },
            ..Default::default()
        };
        if s.bold && !s.code && !is_heading {
            // Subtle crisp emphasis since egui's proportional family uses regular weight
            fmt.color = strong_col;
        }
        job.append(&s.text, 0.0, fmt);
    }
    job
}

/// Render a slice of inline markdown spans. Uses a single fast `LayoutJob` when there are no
/// hyperlinks, and seamlessly mixes `ui.hyperlink_to` for clickable `Tag::Link` spans.
fn render_spans(ui: &mut Ui, spans: &[MdSpan], base_size: f32, is_heading: bool, max_width: f32, pal: &JacPalette) {
    if !spans.iter().any(|s| s.link.is_some()) {
        let job = build_spans_job(spans, base_size, is_heading, max_width, pal);
        ui.add(egui::Label::new(job).wrap());
        return;
    }

    ui.horizontal_wrapped(|ui| {
        ui.set_max_width(max_width.max(40.0));
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut i = 0usize;
        while i < spans.len() {
            if let Some(url) = &spans[i].link {
                let s = &spans[i];
                if !s.text.is_empty() {
                    let mut rt = RichText::new(&s.text)
                        .size(if s.code { (base_size - 1.0).max(10.0) } else { base_size })
                        .color(pal.accent)
                        .underline();
                    if s.code {
                        rt = rt.monospace();
                    }
                    if s.bold || is_heading {
                        rt = rt.strong();
                    }
                    if s.italic {
                        rt = rt.italics();
                    }
                    if s.strike {
                        rt = rt.strikethrough();
                    }
                    ui.hyperlink_to(rt, url.as_str()).on_hover_text(url.as_str());
                }
                i += 1;
            } else {
                let start = i;
                while i < spans.len() && spans[i].link.is_none() {
                    i += 1;
                }
                let job = build_spans_job(&spans[start..i], base_size, is_heading, max_width, pal);
                ui.add(egui::Label::new(job).wrap());
            }
        }
    });
}

fn render_gfm_table(ui: &mut Ui, table: &MdTable, pal: &JacPalette, col_w: f32, body_size: f32, table_idx: usize) {
    let ncols = table
        .header
        .len()
        .max(table.rows.iter().map(|r| r.len()).max().unwrap_or(0));
    if ncols == 0 {
        return;
    }

    let cell_size = (body_size - 1.4).max(10.5);
    let char_px = cell_size * 0.58;
    let pad_x = if col_w < 420.0 { 7.0 } else { 10.0 };
    let pad_y = 6.0_f32;

    // Measure natural width of each column from header & body text lengths
    let mut nat_w = vec![48.0_f32; ncols];
    for c in 0..ncols {
        if let Some(h) = table.header.get(c) {
            let w = (spans_plain_len(h) as f32) * char_px + pad_x * 2.0 + 6.0;
            nat_w[c] = nat_w[c].max(w);
        }
        for row in &table.rows {
            if let Some(cell) = row.get(c) {
                let w = (spans_plain_len(cell) as f32) * char_px + pad_x * 2.0 + 6.0;
                nat_w[c] = nat_w[c].max(w);
            }
        }
        nat_w[c] = nat_w[c].clamp(56.0, 260.0);
    }

    let avail_w = (col_w - 4.0).max(120.0);
    let sum_nat: f32 = nat_w.iter().sum();
    let min_col_w = if col_w < 420.0 { 68.0 } else { 76.0 };
    let min_total = (ncols as f32) * min_col_w;

    // Fit fluidly to `avail_w` whenever comfortable; if pane is super narrow, keep readable min width + h-scroll
    let col_widths: Vec<f32> = if sum_nat <= avail_w {
        let scale = avail_w / sum_nat.max(1.0);
        nat_w.iter().map(|w| w * scale).collect()
    } else if avail_w >= min_total {
        let scale = avail_w / sum_nat.max(1.0);
        nat_w.iter().map(|w| (w * scale).max(52.0)).collect()
    } else {
        nat_w.iter().map(|w| w.min(165.0).max(min_col_w)).collect()
    };
    let table_w: f32 = col_widths.iter().sum();
    let needs_hscroll = table_w > avail_w + 2.0;

    let draw_table_body = |ui: &mut Ui| {
        egui::Frame::NONE
            .fill(pal.surface)
            .stroke(Stroke::new(1.0_f32, pal.border_strong))
            .corner_radius(CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(table_w);
                ui.spacing_mut().item_spacing = Vec2::ZERO;

                // Header Row
                if !table.header.is_empty() {
                    let hdr_bg = pal.accent.gamma_multiply(0.10).lerp_to_gamma(pal.surface_hover, 0.72);
                    let hdr_resp = egui::Frame::NONE
                        .fill(hdr_bg)
                        .corner_radius(CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 })
                        .show(ui, |ui| {
                            ui.set_width(table_w);
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                for c in 0..ncols {
                                    let cw = col_widths[c];
                                    let align = table.alignments.get(c).copied().unwrap_or(Alignment::None);
                                    let cell = table.header.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
                                    egui::Frame::NONE
                                        .inner_margin(egui::Margin::symmetric(pad_x as i8, pad_y as i8))
                                        .show(ui, |ui| {
                                            let inner_cw = (cw - pad_x * 2.0).max(24.0);
                                            ui.set_width(inner_cw);
                                            ui.set_max_width(inner_cw);
                                            let layout = match align {
                                                Alignment::Right => egui::Layout::top_down(egui::Align::Max),
                                                Alignment::Center => egui::Layout::top_down(egui::Align::Center),
                                                _ => egui::Layout::top_down(egui::Align::Min),
                                            };
                                            ui.with_layout(layout, |ui| {
                                                render_spans(ui, cell, cell_size, true, inner_cw, pal);
                                            });
                                        });
                                }
                            });
                        })
                        .response;
                    ui.painter().hline(
                        hdr_resp.rect.x_range(),
                        hdr_resp.rect.bottom(),
                        Stroke::new(1.0_f32, pal.border_strong),
                    );
                }

                // Data Rows
                for (r_idx, row) in table.rows.iter().enumerate() {
                    let is_last = r_idx + 1 == table.rows.len();
                    let row_bg = if r_idx % 2 == 1 {
                        pal.tool_bg.gamma_multiply(0.85)
                    } else {
                        pal.surface
                    };
                    let row_resp = egui::Frame::NONE
                        .fill(row_bg)
                        .corner_radius(if is_last {
                            CornerRadius { nw: 0, ne: 0, sw: 7, se: 7 }
                        } else {
                            CornerRadius::ZERO
                        })
                        .show(ui, |ui| {
                            ui.set_width(table_w);
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                for c in 0..ncols {
                                    let cw = col_widths[c];
                                    let align = table.alignments.get(c).copied().unwrap_or(Alignment::None);
                                    let cell = row.get(c).map(|v| v.as_slice()).unwrap_or(&[]);
                                    egui::Frame::NONE
                                        .inner_margin(egui::Margin::symmetric(pad_x as i8, pad_y as i8))
                                        .show(ui, |ui| {
                                            let inner_cw = (cw - pad_x * 2.0).max(24.0);
                                            ui.set_width(inner_cw);
                                            ui.set_max_width(inner_cw);
                                            let layout = match align {
                                                Alignment::Right => egui::Layout::top_down(egui::Align::Max),
                                                Alignment::Center => egui::Layout::top_down(egui::Align::Center),
                                                _ => egui::Layout::top_down(egui::Align::Min),
                                            };
                                            ui.with_layout(layout, |ui| {
                                                render_spans(ui, cell, cell_size, false, inner_cw, pal);
                                            });
                                        });
                                }
                            });
                        })
                        .response;
                    if !is_last {
                        ui.painter().hline(
                            row_resp.rect.x_range(),
                            row_resp.rect.bottom(),
                            Stroke::new(1.0_f32, pal.border),
                        );
                    }
                }
            });
    };

    ui.add_space(4.0);
    if needs_hscroll {
        egui::ScrollArea::horizontal()
            .id_salt(("chat_md_table", table_idx))
            .max_width(avail_w)
            .show(ui, |ui| {
                draw_table_body(ui);
            });
    } else {
        draw_table_body(ui);
    }
    ui.add_space(6.0);
}

#[derive(Debug, Clone)]
enum MdBlock {
    Heading { level: u8, spans: Vec<MdSpan> },
    Paragraph { spans: Vec<MdSpan> },
    ListItem { prefix: String, spans: Vec<MdSpan> },
    BlockQuote { spans: Vec<MdSpan> },
    CodeBlock { lang: String, code: String },
    Table(MdTable),
    Rule,
}

fn parse_markdown_blocks(md: &str) -> Vec<MdBlock> {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(md, opts);

    let mut blocks: Vec<MdBlock> = Vec::new();
    let mut spans: Vec<MdSpan> = Vec::new();
    let mut bold = false;
    let mut italic = false;
    let mut strike = false;
    let mut current_link: Option<String> = None;

    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut code_buf = String::new();
    let mut heading_lvl: Option<u8> = None;
    let mut in_blockquote = false;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut item_prefix: Option<String> = None;

    let mut cur_table: Option<MdTable> = None;
    let mut in_table_head = false;
    let mut cur_row: Vec<Vec<MdSpan>> = Vec::new();
    let mut in_table_cell = false;

    let push_text = |target: &mut Vec<MdSpan>,
                     text: &str,
                     bold: bool,
                     italic: bool,
                     strike: bool,
                     code: bool,
                     link: &Option<String>| {
        if text.is_empty() {
            return;
        }
        if let Some(last) = target.last_mut() {
            if last.bold == bold
                && last.italic == italic
                && last.strike == strike
                && last.code == code
                && last.link == *link
            {
                last.text.push_str(text);
                return;
            }
        }
        target.push(MdSpan {
            text: text.to_string(),
            bold,
            italic,
            strike,
            code,
            link: link.clone(),
        });
    };

    let flush_spans = |blocks: &mut Vec<MdBlock>,
                       spans: &mut Vec<MdSpan>,
                       heading_lvl: &mut Option<u8>,
                       item_prefix: &mut Option<String>,
                       in_blockquote: bool| {
        if spans.iter().all(|s| s.text.trim().is_empty()) {
            spans.clear();
            return;
        }
        let taken = std::mem::take(spans);
        if let Some(lvl) = heading_lvl.take() {
            blocks.push(MdBlock::Heading { level: lvl, spans: taken });
        } else if let Some(pref) = item_prefix.take() {
            blocks.push(MdBlock::ListItem { prefix: pref, spans: taken });
        } else if in_blockquote {
            blocks.push(MdBlock::BlockQuote { spans: taken });
        } else {
            blocks.push(MdBlock::Paragraph { spans: taken });
        }
    };

    for ev in parser {
        match ev {
            Event::Start(Tag::Strong) => bold = true,
            Event::End(TagEnd::Strong) => bold = false,
            Event::Start(Tag::Emphasis) => italic = true,
            Event::End(TagEnd::Emphasis) => italic = false,
            Event::Start(Tag::Strikethrough) => strike = true,
            Event::End(TagEnd::Strikethrough) => strike = false,
            Event::Start(Tag::Link { dest_url, .. }) => {
                current_link = Some(dest_url.to_string());
            }
            Event::End(TagEnd::Link) => {
                current_link = None;
            }

            Event::Start(Tag::CodeBlock(kind)) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                in_code_block = true;
                code_lang = match kind {
                    pulldown_cmark::CodeBlockKind::Fenced(lang) => lang.to_string(),
                    _ => String::new(),
                };
                code_buf.clear();
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
                blocks.push(MdBlock::CodeBlock {
                    lang: std::mem::take(&mut code_lang),
                    code: std::mem::take(&mut code_buf),
                });
            }

            Event::Start(Tag::Heading { level, .. }) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                heading_lvl = Some(level as u8);
            }
            Event::End(TagEnd::Heading(_)) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
            }

            Event::Start(Tag::BlockQuote(_)) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                in_blockquote = true;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                in_blockquote = false;
            }

            Event::Start(Tag::List(start_num)) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                list_stack.push(start_num);
            }
            Event::End(TagEnd::List(_)) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                list_stack.pop();
            }
            Event::Start(Tag::Item) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                let indent = "  ".repeat(list_stack.len().saturating_sub(1));
                let bullet = match list_stack.last_mut() {
                    Some(Some(n)) => {
                        let cur = *n;
                        *n += 1;
                        format!("{indent}{cur}. ")
                    }
                    _ => format!("{indent}• "),
                };
                item_prefix = Some(bullet);
            }
            Event::End(TagEnd::Item) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                item_prefix = None;
            }
            Event::TaskListMarker(checked) => {
                if let Some(pref) = item_prefix.as_mut() {
                    pref.push_str(if checked { "[✓] " } else { "[ ] " });
                }
            }

            Event::End(TagEnd::Paragraph) => {
                if !in_table_cell {
                    flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                }
            }

            // Native GFM Tables
            Event::Start(Tag::Table(aligns)) => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                cur_table = Some(MdTable {
                    alignments: aligns,
                    header: Vec::new(),
                    rows: Vec::new(),
                });
            }
            Event::End(TagEnd::Table) => {
                if let Some(t) = cur_table.take() {
                    blocks.push(MdBlock::Table(t));
                }
                in_table_head = false;
                in_table_cell = false;
                cur_row.clear();
            }
            Event::Start(Tag::TableHead) => {
                in_table_head = true;
                cur_row.clear();
            }
            Event::End(TagEnd::TableHead) => {
                if let Some(t) = cur_table.as_mut() {
                    t.header = std::mem::take(&mut cur_row);
                }
                in_table_head = false;
            }
            Event::Start(Tag::TableRow) => {
                cur_row.clear();
            }
            Event::End(TagEnd::TableRow) => {
                if let Some(t) = cur_table.as_mut() {
                    if in_table_head {
                        t.header = std::mem::take(&mut cur_row);
                    } else {
                        t.rows.push(std::mem::take(&mut cur_row));
                    }
                }
            }
            Event::Start(Tag::TableCell) => {
                in_table_cell = true;
                spans.clear();
            }
            Event::End(TagEnd::TableCell) => {
                in_table_cell = false;
                cur_row.push(std::mem::take(&mut spans));
            }

            Event::Rule => {
                flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
                blocks.push(MdBlock::Rule);
            }
            Event::Text(t) => {
                if in_code_block {
                    code_buf.push_str(&t);
                } else {
                    push_text(&mut spans, &t, bold, italic, strike, false, &current_link);
                }
            }
            Event::Code(c) => {
                if in_code_block {
                    code_buf.push_str(&c);
                } else {
                    push_text(&mut spans, &c, bold, italic, strike, true, &current_link);
                }
            }
            Event::SoftBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else {
                    push_text(&mut spans, " ", bold, italic, strike, false, &current_link);
                }
            }
            Event::HardBreak => {
                if in_code_block {
                    code_buf.push('\n');
                } else {
                    push_text(&mut spans, "\n", bold, italic, strike, false, &current_link);
                }
            }
            _ => {}
        }
    }
    flush_spans(&mut blocks, &mut spans, &mut heading_lvl, &mut item_prefix, in_blockquote);
    blocks
}

fn build_code_block_jobs(blocks: &[MdBlock], is_light: bool, fallback_fg: Color32) -> Vec<LayoutJob> {
    let mut jobs = Vec::new();
    for block in blocks {
        if let MdBlock::CodeBlock { lang, code } = block {
            let lang_lbl = if lang.is_empty() { "txt" } else { lang.as_str() };
            // Pass f32::INFINITY as wrap_width so code blocks scroll horizontally inside ScrollArea!
            jobs.push(highlight_code(code, lang_lbl, is_light, fallback_fg, f32::INFINITY));
        }
    }
    jobs
}

fn get_or_update_md_cache<'a>(
    cache: &'a mut HashMap<String, CachedMarkdown>,
    item_id: &str,
    md: &str,
    theme_key: (EditorThemeId, bool),
    fallback_fg: Color32,
) -> &'a CachedMarkdown {
    let text_hash = hash_str(md);
    let text_len = md.len();
    let needs_parse = match cache.get(item_id) {
        Some(c) => c.text_hash != text_hash || c.text_len != text_len,
        None => true,
    };
    if needs_parse {
        let blocks = parse_markdown_blocks(md);
        let code_jobs = build_code_block_jobs(&blocks, theme_key.1, fallback_fg);
        cache.insert(
            item_id.to_string(),
            CachedMarkdown {
                text_hash,
                text_len,
                theme_key,
                blocks,
                code_jobs,
            },
        );
    } else if let Some(entry) = cache.get_mut(item_id) {
        if entry.theme_key != theme_key {
            entry.code_jobs = build_code_block_jobs(&entry.blocks, theme_key.1, fallback_fg);
            entry.theme_key = theme_key;
        }
    }
    cache.get(item_id).expect("cached markdown entry exists")
}

#[allow(clippy::too_many_arguments)]
fn render_markdown_cached(
    ui: &mut Ui,
    item_id: &str,
    md: &str,
    pal: &JacPalette,
    col_w: f32,
    body_size: f32,
    time: f64,
    md_cache: &mut HashMap<String, CachedMarkdown>,
    copied_until: &mut HashMap<String, f64>,
) {
    let theme_key = (active_editor_theme(), pal.is_light);
    let cached = get_or_update_md_cache(md_cache, item_id, md, theme_key, pal.fg);
    let mut table_idx = 0usize;
    let mut code_idx = 0usize;

    for block in &cached.blocks {
        match block {
            MdBlock::Heading { level, spans } => {
                let sz = match level {
                    1 => body_size + 4.0,
                    2 => body_size + 2.2,
                    3 => body_size + 0.9,
                    _ => body_size,
                };
                ui.add_space(4.0);
                render_spans(ui, spans, sz, true, col_w, pal);
                ui.add_space(3.0);
            }
            MdBlock::Paragraph { spans } => {
                render_spans(ui, spans, body_size, false, col_w, pal);
                ui.add_space(5.0);
            }
            MdBlock::ListItem { prefix, spans } => {
                let mut full = Vec::with_capacity(spans.len() + 1);
                full.push(MdSpan {
                    text: prefix.clone(),
                    bold: true,
                    ..Default::default()
                });
                full.extend(spans.iter().cloned());
                render_spans(ui, &full, body_size, false, (col_w - 6.0).max(80.0), pal);
                ui.add_space(2.5);
            }
            MdBlock::BlockQuote { spans } => {
                let q_resp = egui::Frame::NONE
                    .fill(pal.tool_bg.gamma_multiply(0.8))
                    .corner_radius(CornerRadius { nw: 0, ne: 6, sw: 0, se: 6 })
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        let inner_w = (col_w - 22.0).max(80.0);
                        ui.set_width(inner_w);
                        render_spans(ui, spans, (body_size - 0.5).max(11.0), false, inner_w, pal);
                    })
                    .response;
                ui.painter().vline(
                    q_resp.rect.left(),
                    q_resp.rect.y_range(),
                    Stroke::new(2.5_f32, pal.accent.gamma_multiply(0.65)),
                );
                ui.add_space(4.0);
            }
            MdBlock::CodeBlock { lang, code } => {
                let job_idx = code_idx;
                code_idx += 1;
                let lang_lbl = if lang.is_empty() { "txt" } else { lang.as_str() };
                egui::Frame::NONE
                    .fill(pal.tool_bg)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(9.0)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        let inner_w = (col_w - 24.0).max(96.0);
                        ui.set_width(inner_w);
                        ui.horizontal(|ui| {
                            ui.set_width(inner_w);
                            ui.label(RichText::new(lang_lbl.to_uppercase()).size(10.0).color(pal.dim));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let ckey = format!("code:{item_id}:{code_idx}");
                                let copied = copied_until.get(&ckey).is_some_and(|&u| time < u);
                                let lbl = if copied { "Copied!" } else { "Copy" };
                                if ui.small_button(lbl).clicked() {
                                    ui.ctx().copy_text(code.clone());
                                    copied_until.insert(ckey, time + 1.5);
                                }
                            });
                        });
                        egui::ScrollArea::horizontal()
                            .id_salt(("chat_md_code", code_idx))
                            .max_width(inner_w)
                            .show(ui, |ui| {
                                let job = cached
                                    .code_jobs
                                    .get(job_idx)
                                    .cloned()
                                    .unwrap_or_else(|| {
                                        highlight_code(code, lang_lbl, pal.is_light, pal.fg, f32::INFINITY)
                                    });
                                ui.label(job);
                            });
                    });
                ui.add_space(5.0);
            }
            MdBlock::Table(table) => {
                table_idx += 1;
                render_gfm_table(ui, table, pal, col_w, body_size, table_idx);
            }
            MdBlock::Rule => {
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
            }
        }
    }
}

fn norm_id(id: &str) -> String {
    if let Some(rest) = id.strip_prefix("local:") {
        format!("local:{}", rest.replace('\\', "/").to_lowercase())
    } else {
        id.to_string()
    }
}

fn compact_label(label: &str, loaded: bool) -> String {
    if loaded {
        format!("{label} ●")
    } else {
        label.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gfm_table_with_alignments_and_inline_styles() {
        let md = "Summary:\n\n| Device | Active | Sleep |\n|---|---:|---:|\n| `ATSAML21E18A` | 35 µA/MHz | **-71%** |\n";
        let blocks = parse_markdown_blocks(md);
        let tbl = blocks
            .iter()
            .find_map(|b| match b {
                MdBlock::Table(t) => Some(t),
                _ => None,
            })
            .expect("parsed GFM table block");
        assert_eq!(tbl.header.len(), 3);
        assert_eq!(tbl.alignments, vec![Alignment::None, Alignment::Right, Alignment::Right]);
        assert_eq!(tbl.rows.len(), 1);
        assert!(tbl.rows[0][0].iter().any(|s| s.code && s.text == "ATSAML21E18A"));
        assert!(tbl.rows[0][2].iter().any(|s| s.bold && s.text == "-71%"));
    }

    #[test]
    fn fluid_chat_metrics_scale_across_narrow_and_wide_panes() {
        let narrow = ChatMetrics::for_width(360.0);
        let medium = ChatMetrics::for_width(720.0);
        let wide = ChatMetrics::for_width(1400.0);
        assert!(narrow.body_size < medium.body_size);
        assert!(medium.body_size < wide.body_size);
        assert!(narrow.col_w < medium.col_w);
        assert!(medium.col_w < wide.col_w);
        assert!(narrow.left_pad + narrow.rail_w + narrow.col_w <= 360.0);
    }

    #[test]
    fn streaming_deltas_do_not_force_scroll_to_bottom() {
        let mut chat = ChatState::new("local:test.strata".into(), EffortMode::Auto);
        assert!(!chat.scroll_to_bottom);

        // User submit explicitly requests jump to bottom
        chat.push_user("hello".into(), Vec::new());
        assert!(chat.scroll_to_bottom);
        chat.scroll_to_bottom = false;

        // Streaming thinking, text, and tool cards must NOT hijack user scroll-up
        chat.push_thinking_delta("reasoning step 1");
        assert!(!chat.scroll_to_bottom);
        chat.push_thinking_delta(" reasoning step 2");
        assert!(!chat.scroll_to_bottom);
        chat.push_tool_use("t1".into(), "read_file".into(), "src/main.rs".into(), "{}".into());
        assert!(!chat.scroll_to_bottom);
        chat.push_text_delta("Here is the answer");
        assert!(!chat.scroll_to_bottom);
        chat.push_text_delta(" with more tokens.");
        assert!(!chat.scroll_to_bottom);
    }

    #[test]
    fn parses_markdown_links_and_caches_code_jobs_without_wrapping() {
        let md = "See [Microchip](https://www.microchip.com) for specs.\n\n```rust\nlet x = 42;\n```\n";
        let mut cache = HashMap::new();
        let entry = get_or_update_md_cache(
            &mut cache,
            "a-0",
            md,
            (EditorThemeId::TokyoNight, false),
            Color32::WHITE,
        );
        let has_link = entry.blocks.iter().any(|b| match b {
            MdBlock::Paragraph { spans } => spans
                .iter()
                .any(|s| s.text == "Microchip" && s.link.as_deref() == Some("https://www.microchip.com")),
            _ => false,
        });
        assert!(has_link, "expected clickable Tag::Link span");
        assert_eq!(entry.code_jobs.len(), 1);
        assert_eq!(entry.code_jobs[0].wrap.max_width, f32::INFINITY);
    }
}
