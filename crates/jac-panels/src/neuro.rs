use crate::context::PanelContext;
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{Color32, CornerRadius, Frame, Margin, RichText, ScrollArea, Sense, Stroke, Vec2};
use jac_core::config::BEHAVIOR_PRESETS;
use jac_core::types::UiCommand;
use jac_ui::theme::JacPalette;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const DEFAULT_SURGERY_URL: &str = "http://127.0.0.1:5055";

fn inkling_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("INKLING_DIR") {
        if !env_dir.trim().is_empty() {
            return PathBuf::from(env_dir);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Desktop")
        .join("Projects")
        .join("Speed Test")
        .join("Inkling")
}

fn shared_rt() -> Result<&'static tokio::runtime::Runtime, String> {
    static RT: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("jac-neuro-io")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

fn shared_http() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| reqwest::Client::builder().build().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NeuroTab {
    Steering,
    Surgery,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ControlVector {
    id: u64,
    name: String,
    neg_label: String,
    pos_label: String,
    strength: f32,
    layer_range: String,
    enabled: bool,
}

#[derive(Debug, Clone)]
struct AbTestResult {
    prompt: String,
    baseline: String,
    steered: String,
    baseline_ms: u128,
    steered_ms: u128,
    backend: String,
}

#[derive(Debug, Clone, Default)]
struct ModelInfo {
    model_name: String,
    num_layers: Option<usize>,
    hidden_size: Option<usize>,
    device: String,
    raw_summary: String,
}

#[derive(Debug, Clone)]
struct GeneratedToken {
    index: usize,
    text: String,
    token_id: Option<i64>,
    prob: Option<f32>,
}

#[derive(Debug, Clone)]
struct NeuronContributor {
    layer: usize,
    neuron: usize,
    score: f32,
    activation: f32,
    label: String,
}

#[derive(Debug, Clone)]
struct AppliedEdit {
    layer: usize,
    neuron: usize,
    alpha: f32,
    note: String,
}

enum NeuroAsyncMsg {
    AbDone(Result<AbTestResult, String>),
    SurgeryInfo(Result<ModelInfo, String>),
    SurgeryGenerate {
        is_baseline: bool,
        result: Result<(String, Vec<GeneratedToken>), String>,
    },
    SurgeryAttribute(Result<(usize, Vec<NeuronContributor>), String>),
    SurgeryEdit(Result<AppliedEdit, String>),
    SurgeryRevertAll(Result<String, String>),
    SurgeryBake(Result<String, String>),
}

pub struct NeuroPanel {
    tab: NeuroTab,
    cfg_synced: bool,

    // Steering state
    selected_preset: String,
    custom_persona: String,
    vectors: Vec<ControlVector>,
    next_vec_id: u64,
    new_vec_name: String,
    new_vec_neg: String,
    new_vec_pos: String,
    new_vec_layers: String,
    ab_prompt: String,
    ab_running: bool,
    ab_result: Option<AbTestResult>,
    steering_status: String,

    // Surgery state
    surgery_url: String,
    surgery_connected: bool,
    surgery_busy: bool,
    surgery_status: String,
    model_info: Option<ModelInfo>,
    surgery_prompt: String,
    surgery_max_tokens: u32,
    surgery_temp: f32,
    baseline_output: String,
    current_output: String,
    tokens: Vec<GeneratedToken>,
    selected_token_idx: Option<usize>,
    contributors: Vec<NeuronContributor>,
    selected_neuron: Option<(usize, usize)>,
    manual_layer: usize,
    manual_neuron: usize,
    edit_alpha: f32,
    edit_stack: Vec<AppliedEdit>,
    bake_path: String,

    tx: Sender<NeuroAsyncMsg>,
    rx: Receiver<NeuroAsyncMsg>,
}

impl Default for NeuroPanel {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        Self {
            tab: NeuroTab::Steering,
            cfg_synced: false,
            selected_preset: "default".to_string(),
            custom_persona: String::new(),
            vectors: vec![
                ControlVector {
                    id: 1,
                    name: "Conciseness".into(),
                    neg_label: "Verbose".into(),
                    pos_label: "Terse".into(),
                    strength: 0.0,
                    layer_range: "L12-L20".into(),
                    enabled: true,
                },
                ControlVector {
                    id: 2,
                    name: "Skepticism".into(),
                    neg_label: "Agreeable".into(),
                    pos_label: "Adversarial".into(),
                    strength: 0.0,
                    layer_range: "L14-L24".into(),
                    enabled: true,
                },
                ControlVector {
                    id: 3,
                    name: "Code First".into(),
                    neg_label: "Prose".into(),
                    pos_label: "Code".into(),
                    strength: 0.0,
                    layer_range: "L10-L18".into(),
                    enabled: true,
                },
                ControlVector {
                    id: 4,
                    name: "Rigorousness".into(),
                    neg_label: "Casual".into(),
                    pos_label: "Formal".into(),
                    strength: 0.0,
                    layer_range: "L16-L26".into(),
                    enabled: true,
                },
            ],
            next_vec_id: 5,
            new_vec_name: String::new(),
            new_vec_neg: "Low".into(),
            new_vec_pos: "High".into(),
            new_vec_layers: "L12-L20".into(),
            ab_prompt: "Explain why lock-free ring buffers avoid mutex contention in 3 sentences.".into(),
            ab_running: false,
            ab_result: None,
            steering_status: String::new(),

            surgery_url: DEFAULT_SURGERY_URL.into(),
            surgery_connected: false,
            surgery_busy: false,
            surgery_status: "Not connected. Click Ping /info to inspect local surgery server.".into(),
            model_info: None,
            surgery_prompt: "The capital of France is".into(),
            surgery_max_tokens: 48,
            surgery_temp: 0.0,
            baseline_output: String::new(),
            current_output: String::new(),
            tokens: Vec::new(),
            selected_token_idx: None,
            contributors: Vec::new(),
            selected_neuron: None,
            manual_layer: 12,
            manual_neuron: 0,
            edit_alpha: 0.0,
            edit_stack: Vec::new(),
            bake_path: "baked_checkpoint.safetensors".into(),

            tx,
            rx,
        }
    }
}

impl NeuroPanel {
    fn sync_from_cfg(&mut self, ctx: &PanelContext<'_>) {
        if self.cfg_synced {
            return;
        }
        let cfg = ctx.cfg.read();
        self.selected_preset = cfg.strata_behavior_preset.clone();
        self.custom_persona = cfg.strata_custom_persona.clone();
        if let Some(val) = cfg.extra.get("neuroControlVectors") {
            if let Ok(vecs) = serde_json::from_value::<Vec<ControlVector>>(val.clone()) {
                if !vecs.is_empty() {
                    self.next_vec_id = vecs.iter().map(|v| v.id).max().unwrap_or(0) + 1;
                    self.vectors = vecs;
                }
            }
        }
        self.cfg_synced = true;
    }

    fn poll_async(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                NeuroAsyncMsg::AbDone(res) => {
                    self.ab_running = false;
                    match res {
                        Ok(r) => {
                            self.steering_status = format!(
                                "A/B completed via {} (A: {}ms, B: {}ms)",
                                r.backend, r.baseline_ms, r.steered_ms
                            );
                            self.ab_result = Some(r);
                        }
                        Err(e) => {
                            self.steering_status = format!("A/B test error: {e}");
                        }
                    }
                }
                NeuroAsyncMsg::SurgeryInfo(res) => {
                    self.surgery_busy = false;
                    match res {
                        Ok(info) => {
                            self.surgery_connected = true;
                            self.surgery_status = format!("Connected: {}", info.model_name);
                            self.model_info = Some(info);
                        }
                        Err(e) => {
                            self.surgery_connected = false;
                            self.surgery_status = format!("Connection failed: {e}");
                        }
                    }
                }
                NeuroAsyncMsg::SurgeryGenerate { is_baseline, result } => {
                    self.surgery_busy = false;
                    match result {
                        Ok((text, toks)) => {
                            self.surgery_connected = true;
                            if is_baseline || self.baseline_output.is_empty() {
                                self.baseline_output = text.clone();
                            }
                            self.current_output = text;
                            self.tokens = toks;
                            self.selected_token_idx = None;
                            self.surgery_status = format!(
                                "Generated {} tokens. Click any token chip to attribute neurons.",
                                self.tokens.len()
                            );
                        }
                        Err(e) => {
                            self.surgery_status = format!("Generate failed: {e}");
                        }
                    }
                }
                NeuroAsyncMsg::SurgeryAttribute(res) => {
                    self.surgery_busy = false;
                    match res {
                        Ok((tok_idx, list)) => {
                            self.selected_token_idx = Some(tok_idx);
                            if let Some(first) = list.first() {
                                self.selected_neuron = Some((first.layer, first.neuron));
                                self.manual_layer = first.layer;
                                self.manual_neuron = first.neuron;
                            }
                            self.surgery_status = format!(
                                "Attributed token #{tok_idx}: {} top contributor neurons.",
                                list.len()
                            );
                            self.contributors = list;
                        }
                        Err(e) => {
                            self.surgery_status = format!("Attribution failed: {e}");
                        }
                    }
                }
                NeuroAsyncMsg::SurgeryEdit(res) => {
                    self.surgery_busy = false;
                    match res {
                        Ok(edit) => {
                            self.surgery_status = format!(
                                "Applied edit L{}::N{} alpha={:.2}. Re-run Generate to inspect diff.",
                                edit.layer, edit.neuron, edit.alpha
                            );
                            // Replace existing edit on same (layer, neuron) or push
                            if let Some(existing) = self
                                .edit_stack
                                .iter_mut()
                                .find(|e| e.layer == edit.layer && e.neuron == edit.neuron)
                            {
                                existing.alpha = edit.alpha;
                                existing.note = edit.note;
                            } else {
                                self.edit_stack.push(edit);
                            }
                        }
                        Err(e) => {
                            self.surgery_status = format!("Edit failed: {e}");
                        }
                    }
                }
                NeuroAsyncMsg::SurgeryRevertAll(res) => {
                    self.surgery_busy = false;
                    match res {
                        Ok(msg) => {
                            self.edit_stack.clear();
                            self.surgery_status = msg;
                        }
                        Err(e) => {
                            self.surgery_status = format!("Revert all failed: {e}");
                        }
                    }
                }
                NeuroAsyncMsg::SurgeryBake(res) => {
                    self.surgery_busy = false;
                    match res {
                        Ok(msg) => self.surgery_status = msg,
                        Err(e) => self.surgery_status = format!("Bake failed: {e}"),
                    }
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut PanelContext<'_>) {
        self.sync_from_cfg(ctx);
        self.poll_async();

        let pal = ctx.pal;

        // Top segmented switcher header
        Frame::NONE
            .fill(pal.chrome)
            .stroke(Stroke::new(1.0, pal.border))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("NEURO LAB").strong().size(13.0).color(pal.fg));
                    ui.add_space(10.0);

                    Frame::NONE
                        .fill(pal.bg)
                        .stroke(Stroke::new(1.0, pal.border))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(3, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                for (t, label) in [
                                    (NeuroTab::Steering, "Steering"),
                                    (NeuroTab::Surgery, "Surgery"),
                                ] {
                                    let active = self.tab == t;
                                    let fill = if active { pal.accent } else { Color32::TRANSPARENT };
                                    let fg = if active { Color32::WHITE } else { pal.dim };
                                    let btn = egui::Button::new(RichText::new(label).strong().color(fg))
                                        .fill(fill)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(6));
                                    if ui.add(btn).clicked() {
                                        self.tab = t;
                                    }
                                }
                            });
                        });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.ab_running || self.surgery_busy {
                            ui.spinner();
                            ui.label(RichText::new("Running...").small().color(pal.amber));
                        } else if self.tab == NeuroTab::Surgery {
                            let dot = if self.surgery_connected { pal.success } else { pal.dim };
                            let txt = if self.surgery_connected { "Server Online" } else { "Offline" };
                            ui.label(RichText::new(txt).small().color(dot));
                        }
                    });
                });
            });

        match self.tab {
            NeuroTab::Steering => self.ui_steering(ui, ctx),
            NeuroTab::Surgery => self.ui_surgery(ui, pal),
        }
    }

    fn ui_steering(&mut self, ui: &mut egui::Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;
        ScrollArea::vertical()
            .id_salt("neuro_steering_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::NONE
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        // 1. Launchers Row
                        section_card(ui, pal, "Inkling 1-Click Launchers", |ui| {
                            ui.horizontal_wrapped(|ui| {
                                for (label, file_name, color) in [
                                    ("Open Neuron Explorer", "Start Neuron Explorer.cmd", pal.accent),
                                    ("Open Atlas", "Start Atlas.cmd", pal.violet),
                                    ("Plan with Inkling", "Plan with Inkling.cmd", pal.success),
                                ] {
                                    let btn = egui::Button::new(
                                        RichText::new(label).strong().color(pal.fg),
                                    )
                                    .fill(color.gamma_multiply(0.18))
                                    .stroke(Stroke::new(1.0, color.gamma_multiply(0.55)))
                                    .corner_radius(CornerRadius::same(7));
                                    if ui.add(btn).clicked() {
                                        let path = inkling_dir().join(file_name);
                                        if path.exists() {
                                            match open::that(&path) {
                                                Ok(_) => {
                                                    self.steering_status =
                                                        format!("Launched {}", path.display());
                                                }
                                                Err(e) => {
                                                    self.steering_status =
                                                        format!("Failed to launch {}: {e}", file_name);
                                                }
                                            }
                                        } else {
                                            self.steering_status =
                                                format!("Launcher not found: {}", path.display());
                                        }
                                    }
                                }
                            });
                        });

                        ui.add_space(10.0);

                        // 2. Behavioral Preset Picker & Custom Persona
                        section_card(ui, pal, "Inkling Behavioral Preset & Persona", |ui| {
                            ui.horizontal_wrapped(|ui| {
                                for &(id, label, _prompt) in BEHAVIOR_PRESETS {
                                    let active = self.selected_preset == id;
                                    let fill = if active {
                                        pal.accent.gamma_multiply(0.24)
                                    } else {
                                        pal.bg
                                    };
                                    let stroke = if active {
                                        Stroke::new(1.2, pal.accent)
                                    } else {
                                        Stroke::new(1.0, pal.border)
                                    };
                                    let btn = egui::Button::new(
                                        RichText::new(label).color(if active { pal.fg } else { pal.dim }),
                                    )
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius::same(6));
                                    if ui.add(btn).clicked() {
                                        self.selected_preset = id.to_string();
                                    }
                                }
                            });

                            ui.add_space(6.0);
                            if let Some((_, label, text)) =
                                BEHAVIOR_PRESETS.iter().find(|(id, _, _)| *id == self.selected_preset)
                            {
                                if self.selected_preset != "custom" {
                                    let preview = if text.is_empty() {
                                        "Standard balanced JAC engineering persona."
                                    } else {
                                        text
                                    };
                                    Frame::NONE
                                        .fill(pal.tool_bg)
                                        .stroke(Stroke::new(1.0, pal.border))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(8, 6))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(format!("{label}:"))
                                                    .small()
                                                    .strong()
                                                    .color(pal.accent),
                                            );
                                            ui.label(RichText::new(preview).small().color(pal.dim));
                                        });
                                }
                            }

                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Custom Persona Prompt").strong().color(pal.fg));
                                if self.selected_preset != "custom" {
                                    if ui.small_button("Switch to Custom").clicked() {
                                        self.selected_preset = "custom".into();
                                    }
                                }
                            });
                            ui.add(
                                egui::TextEdit::multiline(&mut self.custom_persona)
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Describe custom behavioral instructions for Inkling / JAC..."),
                            );

                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let save_btn = egui::Button::new(
                                    RichText::new("Save Behavioral Config").strong().color(Color32::WHITE),
                                )
                                .fill(pal.accent)
                                .corner_radius(CornerRadius::same(6));
                                if ui.add(save_btn).clicked() {
                                    let mut cfg = ctx.cfg.write();
                                    cfg.strata_behavior_preset = self.selected_preset.clone();
                                    cfg.strata_custom_persona = self.custom_persona.clone();
                                    if let Ok(v) = serde_json::to_value(&self.vectors) {
                                        cfg.extra.insert("neuroControlVectors".into(), v);
                                    }
                                    let snapshot = cfg.clone();
                                    drop(cfg);
                                    let _ = ctx.cmd_tx.send(UiCommand::SaveConfig(Box::new(snapshot)));
                                    self.steering_status =
                                        format!("Saved preset '{}' & {} vectors to config.", self.selected_preset, self.vectors.len());
                                }

                                if ui.button("Reload from Config").clicked() {
                                    self.cfg_synced = false;
                                    self.sync_from_cfg(ctx);
                                    self.steering_status = "Reloaded config.".into();
                                }
                            });
                        });

                        ui.add_space(10.0);

                        // 3. Bipolar Control Vectors (-3..+3)
                        section_card(ui, pal, "Bipolar Control Vectors (-3.0 .. +3.0)", |ui| {
                            let mut remove_id: Option<u64> = None;

                            for vec_item in &mut self.vectors {
                                ui.push_id(vec_item.id, |ui| {
                                    Frame::NONE
                                        .fill(pal.bg)
                                        .stroke(Stroke::new(1.0, pal.border))
                                        .corner_radius(CornerRadius::same(7))
                                        .inner_margin(Margin::symmetric(10, 7))
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.checkbox(&mut vec_item.enabled, "");
                                                ui.label(
                                                    RichText::new(&vec_item.name)
                                                        .strong()
                                                        .color(if vec_item.enabled { pal.fg } else { pal.dim }),
                                                );
                                                ui.label(
                                                    RichText::new(&vec_item.layer_range)
                                                        .small()
                                                        .monospace()
                                                        .color(pal.dim),
                                                );

                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        if ui.small_button("X").on_hover_text("Remove vector").clicked() {
                                                            remove_id = Some(vec_item.id);
                                                        }
                                                        if ui.small_button("0").on_hover_text("Reset to 0.0").clicked() {
                                                            vec_item.strength = 0.0;
                                                        }
                                                        let val_color = if vec_item.strength > 0.05 {
                                                            pal.accent
                                                        } else if vec_item.strength < -0.05 {
                                                            pal.amber
                                                        } else {
                                                            pal.dim
                                                        };
                                                        ui.label(
                                                            RichText::new(format!("{:+.2}", vec_item.strength))
                                                                .monospace()
                                                                .strong()
                                                                .color(val_color),
                                                        );
                                                    },
                                                );
                                            });

                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(&vec_item.neg_label)
                                                        .small()
                                                        .color(pal.amber),
                                                );
                                                let slider = egui::Slider::new(&mut vec_item.strength, -3.0..=3.0)
                                                    .show_value(false)
                                                    .step_by(0.05);
                                                ui.add_sized([220.0, 18.0], slider);
                                                ui.label(
                                                    RichText::new(&vec_item.pos_label)
                                                        .small()
                                                        .color(pal.accent),
                                                );

                                                // Mini visual bipolar meter
                                                let (bar_rect, _) = ui.allocate_exact_size(
                                                    Vec2::new(ui.available_width().max(40.0), 8.0),
                                                    Sense::hover(),
                                                );
                                                let p = ui.painter();
                                                p.rect_filled(bar_rect, CornerRadius::same(4), pal.tool_bg);
                                                let mid_x = bar_rect.center().x;
                                                let norm = (vec_item.strength / 3.0).clamp(-1.0, 1.0);
                                                let half_w = bar_rect.width() * 0.5;
                                                if norm.abs() > 0.01 {
                                                    let fill_rect = if norm > 0.0 {
                                                        egui::Rect::from_min_max(
                                                            egui::pos2(mid_x, bar_rect.top()),
                                                            egui::pos2(mid_x + half_w * norm, bar_rect.bottom()),
                                                        )
                                                    } else {
                                                        egui::Rect::from_min_max(
                                                            egui::pos2(mid_x + half_w * norm, bar_rect.top()),
                                                            egui::pos2(mid_x, bar_rect.bottom()),
                                                        )
                                                    };
                                                    let c = if norm > 0.0 { pal.accent } else { pal.amber };
                                                    p.rect_filled(fill_rect, CornerRadius::same(4), c);
                                                }
                                                p.line_segment(
                                                    [
                                                        egui::pos2(mid_x, bar_rect.top() - 1.0),
                                                        egui::pos2(mid_x, bar_rect.bottom() + 1.0),
                                                    ],
                                                    Stroke::new(1.0, pal.border_strong),
                                                );
                                            });
                                        });
                                    ui.add_space(4.0);
                                });
                            }

                            if let Some(id) = remove_id {
                                self.vectors.retain(|v| v.id != id);
                            }

                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_vec_name)
                                        .desired_width(130.0)
                                        .hint_text("Vector name"),
                                );
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_vec_neg)
                                        .desired_width(80.0)
                                        .hint_text("- Pole"),
                                );
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_vec_pos)
                                        .desired_width(80.0)
                                        .hint_text("+ Pole"),
                                );
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.new_vec_layers)
                                        .desired_width(80.0)
                                        .hint_text("L12-L20"),
                                );
                                if ui.button("+ Add Vector").clicked() && !self.new_vec_name.trim().is_empty() {
                                    let id = self.next_vec_id;
                                    self.next_vec_id += 1;
                                    self.vectors.push(ControlVector {
                                        id,
                                        name: self.new_vec_name.trim().to_string(),
                                        neg_label: if self.new_vec_neg.trim().is_empty() {
                                            "Low".into()
                                        } else {
                                            self.new_vec_neg.trim().to_string()
                                        },
                                        pos_label: if self.new_vec_pos.trim().is_empty() {
                                            "High".into()
                                        } else {
                                            self.new_vec_pos.trim().to_string()
                                        },
                                        strength: 0.0,
                                        layer_range: if self.new_vec_layers.trim().is_empty() {
                                            "L12-L20".into()
                                        } else {
                                            self.new_vec_layers.trim().to_string()
                                        },
                                        enabled: true,
                                    });
                                    self.new_vec_name.clear();
                                }
                                if ui.button("Zero All").clicked() {
                                    for v in &mut self.vectors {
                                        v.strength = 0.0;
                                    }
                                }
                            });
                        });

                        ui.add_space(10.0);

                        // 4. A/B Test Prompt Runner
                        section_card(ui, pal, "A/B Steering Prompt Runner", |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.ab_prompt)
                                    .desired_rows(2)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Enter a test prompt to compare Baseline vs Steered output..."),
                            );
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let run_btn = egui::Button::new(
                                    RichText::new(if self.ab_running { "Running A/B..." } else { "Run A/B Test" })
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(pal.violet)
                                .corner_radius(CornerRadius::same(6));
                                if ui.add_enabled(!self.ab_running && !self.ab_prompt.trim().is_empty(), run_btn).clicked() {
                                    self.spawn_ab_test(ui.ctx().clone(), ctx);
                                }

                                if ui.button("Send Steered Prompt to Chat").clicked() && !self.ab_prompt.trim().is_empty() {
                                    let (directives, _) = self.build_steering_directives();
                                    let steered_msg = if directives.is_empty() {
                                        self.ab_prompt.clone()
                                    } else {
                                        format!(
                                            "[Neuro Steering — preset: {}]\n{}\n\n{}",
                                            self.selected_preset,
                                            directives.join("\n"),
                                            self.ab_prompt
                                        )
                                    };
                                    ctx.seed_chat = Some(steered_msg);
                                    ctx.open_panel = Some(jac_core::types::PanelId::Chat);
                                }
                            });

                            if let Some(res) = &self.ab_result {
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new(format!("Prompt: {}", res.prompt))
                                        .small()
                                        .color(pal.dim),
                                );
                                ui.columns(2, |cols| {
                                    Frame::NONE
                                        .fill(pal.bg)
                                        .stroke(Stroke::new(1.0, pal.border))
                                        .corner_radius(CornerRadius::same(7))
                                        .inner_margin(Margin::symmetric(10, 8))
                                        .show(&mut cols[0], |ui| {
                                            ui.horizontal(|ui| {
                                                ui.label(RichText::new("A: Baseline").strong().color(pal.dim));
                                                ui.label(
                                                    RichText::new(format!("{} ms", res.baseline_ms))
                                                        .small()
                                                        .monospace()
                                                        .color(pal.dim),
                                                );
                                            });
                                            ui.separator();
                                            ui.label(RichText::new(&res.baseline).color(pal.fg));
                                        });

                                    Frame::NONE
                                        .fill(pal.bg)
                                        .stroke(Stroke::new(1.0, pal.accent.gamma_multiply(0.6)))
                                        .corner_radius(CornerRadius::same(7))
                                        .inner_margin(Margin::symmetric(10, 8))
                                        .show(&mut cols[1], |ui| {
                                            ui.horizontal(|ui| {
                                                ui.label(RichText::new("B: Steered").strong().color(pal.accent));
                                                ui.label(
                                                    RichText::new(format!("{} ms", res.steered_ms))
                                                        .small()
                                                        .monospace()
                                                        .color(pal.accent),
                                                );
                                            });
                                            ui.separator();
                                            ui.label(RichText::new(&res.steered).color(pal.fg));
                                        });
                                });
                            }
                        });

                        if !self.steering_status.is_empty() {
                            ui.add_space(8.0);
                            ui.label(RichText::new(&self.steering_status).small().color(pal.dim));
                        }
                    });
            });
    }

    fn build_steering_directives(&self) -> (Vec<String>, Vec<Value>) {
        let mut steering_directives = Vec::new();
        if self.selected_preset == "custom" && !self.custom_persona.trim().is_empty() {
            steering_directives.push(self.custom_persona.trim().to_string());
        } else if let Some((_, _, text)) =
            BEHAVIOR_PRESETS.iter().find(|(id, _, _)| *id == self.selected_preset)
        {
            if !text.is_empty() {
                steering_directives.push((*text).to_string());
            }
        }
        let active_vecs: Vec<Value> = self
            .vectors
            .iter()
            .filter(|v| v.enabled && v.strength.abs() > 0.05)
            .map(|v| {
                let dir = if v.strength > 0.0 { &v.pos_label } else { &v.neg_label };
                steering_directives.push(format!(
                    "Control vector '{}' ({}): bias {:+.2} toward {}",
                    v.name, v.layer_range, v.strength, dir
                ));
                json!({
                    "name": v.name,
                    "strength": v.strength,
                    "layers": v.layer_range,
                })
            })
            .collect();
        (steering_directives, active_vecs)
    }

    fn spawn_ab_test(&mut self, egui_ctx: egui::Context, ctx: &PanelContext<'_>) {
        self.ab_running = true;
        self.steering_status = "Running Baseline (A) and Steered (B)...".into();

        let prompt = self.ab_prompt.clone();
        let surgery_url = self.surgery_url.trim_end_matches('/').to_string();
        let cfg = ctx.cfg.read();
        let api_key = cfg.openrouter_api_key.clone();
        let active_model = cfg.active_model_id();
        drop(cfg);

        let (steering_directives, active_vecs) = self.build_steering_directives();

        let steered_system = if steering_directives.is_empty() {
            "You are a helpful assistant.".to_string()
        } else {
            steering_directives.join("\n")
        };

        let tx = self.tx.clone();
        let rt = match shared_rt() {
            Ok(rt) => rt,
            Err(e) => {
                self.ab_running = false;
                self.steering_status = format!("A/B runtime error: {e}");
                return;
            }
        };
        rt.spawn(async move {
            let res: Result<AbTestResult, String> = async {
                let client = shared_http()?;

                // Prefer local surgery server if reachable
                let local_ok = client
                    .get(format!("{surgery_url}/info"))
                    .timeout(Duration::from_secs(2))
                    .send()
                    .await
                    .map(|r| r.status().is_success())
                    .unwrap_or(false);

                if local_ok {
                    let t0 = Instant::now();
                    let r_a = client
                        .post(format!("{surgery_url}/generate"))
                        .timeout(Duration::from_secs(45))
                        .json(&json!({ "prompt": prompt, "max_tokens": 128, "temperature": 0.2 }))
                        .send()
                        .await
                        .map_err(|e| e.to_string())?;
                    let v_a: Value = r_a.json().await.map_err(|e| e.to_string())?;
                    let baseline = extract_text_from_json(&v_a);
                    let baseline_ms = t0.elapsed().as_millis();

                    let t1 = Instant::now();
                    let steered_prompt = format!("[Steering]\n{steered_system}\n\n[User]\n{prompt}");
                    let r_b = client
                        .post(format!("{surgery_url}/generate"))
                        .timeout(Duration::from_secs(45))
                        .json(&json!({
                            "prompt": steered_prompt,
                            "max_tokens": 128,
                            "temperature": 0.2,
                            "vectors": active_vecs,
                        }))
                        .send()
                        .await
                        .map_err(|e| e.to_string())?;
                    let v_b: Value = r_b.json().await.map_err(|e| e.to_string())?;
                    let steered = extract_text_from_json(&v_b);
                    let steered_ms = t1.elapsed().as_millis();

                    return Ok(AbTestResult {
                        prompt,
                        baseline,
                        steered,
                        baseline_ms,
                        steered_ms,
                        backend: format!("Local ({surgery_url})"),
                    });
                }

                // Fallback to OpenRouter if configured
                if !api_key.trim().is_empty() {
                    let model = active_model
                        .strip_prefix("or:")
                        .unwrap_or("anthropic/claude-sonnet-4")
                        .to_string();
                    let t0 = Instant::now();
                    let baseline = call_openrouter(client, &api_key, &model, "You are a helpful assistant.", &prompt).await?;
                    let baseline_ms = t0.elapsed().as_millis();

                    let t1 = Instant::now();
                    let steered = call_openrouter(client, &api_key, &model, &steered_system, &prompt).await?;
                    let steered_ms = t1.elapsed().as_millis();

                    return Ok(AbTestResult {
                        prompt,
                        baseline,
                        steered,
                        baseline_ms,
                        steered_ms,
                        backend: format!("OpenRouter ({model})"),
                    });
                }

                Err(format!(
                    "Local server ({surgery_url}) unreachable and no OpenRouter API key configured."
                ))
            }
            .await;
            let _ = tx.send(NeuroAsyncMsg::AbDone(res));
            egui_ctx.request_repaint();
        });
    }

    fn ui_surgery(&mut self, ui: &mut egui::Ui, pal: &JacPalette) {
        // Connection & Controls Toolbar
        Frame::NONE
            .fill(pal.surface)
            .stroke(Stroke::new(1.0, pal.border))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Server:").small().color(pal.dim));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.surgery_url)
                            .desired_width(180.0),
                    );
                    if ui.add_enabled(!self.surgery_busy, egui::Button::new("Ping /info")).clicked() {
                        self.spawn_surgery_info(ui.ctx().clone());
                    }

                    ui.separator();

                    let revert_btn = egui::Button::new(
                        RichText::new("Revert All").color(pal.amber),
                    )
                    .fill(pal.amber.gamma_multiply(0.14))
                    .stroke(Stroke::new(1.0, pal.amber.gamma_multiply(0.5)));
                    if ui.add_enabled(!self.surgery_busy, revert_btn).clicked() {
                        self.spawn_surgery_revert_all(ui.ctx().clone());
                    }

                    ui.add(
                        egui::TextEdit::singleline(&mut self.bake_path)
                            .desired_width(175.0)
                            .hint_text("Bake output path"),
                    );
                    let bake_btn = egui::Button::new(
                        RichText::new("Bake /bake").strong().color(pal.success),
                    )
                    .fill(pal.success.gamma_multiply(0.15))
                    .stroke(Stroke::new(1.0, pal.success.gamma_multiply(0.5)));
                    if ui.add_enabled(!self.surgery_busy, bake_btn).clicked() {
                        self.spawn_surgery_bake(ui.ctx().clone());
                    }
                });

                if let Some(info) = &self.model_info {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        pill(ui, &info.model_name, pal.accent).on_hover_text(&info.raw_summary);
                        if let Some(l) = info.num_layers {
                            pill(ui, &format!("{l} layers"), pal.violet);
                        }
                        if let Some(h) = info.hidden_size {
                            pill(ui, &format!("d_model {h}"), pal.dim);
                        }
                        if !info.device.is_empty() {
                            pill(ui, &info.device, pal.success);
                        }
                    });
                }
            });

        ScrollArea::vertical()
            .id_salt("neuro_surgery_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::NONE
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        // Prompt & Generate
                        section_card(ui, pal, "Prompt & Token Generation (/generate)", |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.surgery_prompt)
                                    .desired_rows(2)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Enter prompt for mechanistic inspection..."),
                            );
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("Max tokens:").small().color(pal.dim));
                                ui.add(egui::DragValue::new(&mut self.surgery_max_tokens).range(1..=512));
                                ui.label(RichText::new("Temp:").small().color(pal.dim));
                                ui.add(
                                    egui::DragValue::new(&mut self.surgery_temp)
                                        .speed(0.05)
                                        .range(0.0..=2.0),
                                );

                                let gen_btn = egui::Button::new(
                                    RichText::new("Generate").strong().color(Color32::WHITE),
                                )
                                .fill(pal.accent)
                                .corner_radius(CornerRadius::same(6));
                                if ui.add_enabled(!self.surgery_busy, gen_btn).clicked() {
                                    let is_base = self.edit_stack.is_empty();
                                    self.spawn_surgery_generate(ui.ctx().clone(), is_base);
                                }

                                if ui
                                    .add_enabled(!self.surgery_busy, egui::Button::new("Capture Baseline"))
                                    .clicked()
                                {
                                    self.spawn_surgery_generate(ui.ctx().clone(), true);
                                }
                            });

                            // Interactive clickable token chips
                            if !self.tokens.is_empty() {
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new("Interactive Tokens (click any token to run /attribute):")
                                        .small()
                                        .color(pal.dim),
                                );
                                ui.add_space(4.0);
                                let mut clicked_tok: Option<usize> = None;
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                    for tok in &self.tokens {
                                        let selected = self.selected_token_idx == Some(tok.index);
                                        let display = tok.text.replace('\n', "\\n");
                                        let fill = if selected {
                                            pal.violet.gamma_multiply(0.32)
                                        } else {
                                            pal.bg
                                        };
                                        let stroke = if selected {
                                            Stroke::new(1.3, pal.violet)
                                        } else {
                                            Stroke::new(1.0, pal.border)
                                        };
                                        let btn = egui::Button::new(
                                            RichText::new(if display.is_empty() { "·" } else { &display })
                                                .monospace()
                                                .color(if selected { pal.fg } else { pal.fg.gamma_multiply(0.9) }),
                                        )
                                        .fill(fill)
                                        .stroke(stroke)
                                        .corner_radius(CornerRadius::same(5));
                                        let resp = ui.add(btn);
                                        let hover = match (tok.token_id, tok.prob) {
                                            (Some(id), Some(p)) => format!("Token #{} (id={id}, p={p:.3})", tok.index),
                                            (Some(id), None) => format!("Token #{} (id={id})", tok.index),
                                            (None, Some(p)) => format!("Token #{} (p={p:.3})", tok.index),
                                            (None, None) => format!("Token #{}", tok.index),
                                        };
                                        let resp = resp.on_hover_text(hover);
                                        if resp.clicked() && !self.surgery_busy {
                                            clicked_tok = Some(tok.index);
                                        }
                                    }
                                });
                                if let Some(idx) = clicked_tok {
                                    self.spawn_surgery_attribute(ui.ctx().clone(), idx);
                                }
                            }
                        });

                        ui.add_space(10.0);

                        // Middle 2-column split: Top Contributor Neuron Bars | Alpha Editor + Edit Stack
                        ui.columns(2, |cols| {
                            section_card(&mut cols[0], pal, "Top Contributor Neurons (/attribute)", |ui| {
                                if self.contributors.is_empty() {
                                    ui.label(
                                        RichText::new("Click a token chip above to compute neuron attributions.")
                                            .small()
                                            .color(pal.dim),
                                    );
                                } else {
                                    let max_abs = self
                                        .contributors
                                        .iter()
                                        .map(|c| c.score.abs())
                                        .fold(0.001f32, f32::max);

                                    ScrollArea::vertical()
                                        .id_salt("neuro_contributors_scroll")
                                        .max_height(240.0)
                                        .show(ui, |ui| {
                                            for c in &self.contributors {
                                                let is_sel = self.selected_neuron == Some((c.layer, c.neuron));
                                                let row_fill = if is_sel {
                                                    pal.accent.gamma_multiply(0.18)
                                                } else {
                                                    pal.bg
                                                };
                                                let resp = Frame::NONE
                                                    .fill(row_fill)
                                                    .stroke(Stroke::new(
                                                        1.0,
                                                        if is_sel { pal.accent } else { pal.border },
                                                    ))
                                                    .corner_radius(CornerRadius::same(6))
                                                    .inner_margin(Margin::symmetric(8, 5))
                                                    .show(ui, |ui| {
                                                        ui.horizontal(|ui| {
                                                            ui.label(
                                                                RichText::new(format!("L{}::N{}", c.layer, c.neuron))
                                                                    .monospace()
                                                                    .strong()
                                                                    .color(pal.fg),
                                                            );
                                                            if !c.label.is_empty() {
                                                                ui.label(
                                                                    RichText::new(&c.label)
                                                                        .small()
                                                                        .color(pal.dim),
                                                                );
                                                            }
                                                            ui.with_layout(
                                                                egui::Layout::right_to_left(egui::Align::Center),
                                                                |ui| {
                                                                    let sc = if c.score >= 0.0 {
                                                                        pal.success
                                                                    } else {
                                                                        pal.error
                                                                    };
                                                                    ui.label(
                                                                        RichText::new(format!("{:+.3} (act {:.2})", c.score, c.activation))
                                                                            .monospace()
                                                                            .small()
                                                                            .color(sc),
                                                                    );
                                                                },
                                                            );
                                                        });

                                                        let (bar_rect, _) = ui.allocate_exact_size(
                                                            Vec2::new(ui.available_width().max(40.0), 6.0),
                                                            Sense::hover(),
                                                        );
                                                        let p = ui.painter();
                                                        p.rect_filled(bar_rect, CornerRadius::same(3), pal.tool_bg);
                                                        let frac = (c.score.abs() / max_abs).clamp(0.0, 1.0);
                                                        let fill_r = egui::Rect::from_min_size(
                                                            bar_rect.min,
                                                            Vec2::new(bar_rect.width() * frac, bar_rect.height()),
                                                        );
                                                        let bar_c = if c.score >= 0.0 { pal.success } else { pal.error };
                                                        p.rect_filled(fill_r, CornerRadius::same(3), bar_c);
                                                    })
                                                    .response
                                                    .interact(Sense::click());

                                                if resp.clicked() {
                                                    self.selected_neuron = Some((c.layer, c.neuron));
                                                    self.manual_layer = c.layer;
                                                    self.manual_neuron = c.neuron;
                                                }
                                                ui.add_space(4.0);
                                            }
                                        });
                                }
                            });

                            section_card(&mut cols[1], pal, "Neuron Intervention (/edit) & Edit Stack", |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Layer:").small().color(pal.dim));
                                    ui.add(egui::DragValue::new(&mut self.manual_layer).range(0..=128));
                                    ui.label(RichText::new("Neuron:").small().color(pal.dim));
                                    ui.add(egui::DragValue::new(&mut self.manual_neuron).range(0..=65536));
                                });

                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Alpha:").strong().color(pal.fg));
                                    ui.add(
                                        egui::Slider::new(&mut self.edit_alpha, -5.0..=5.0)
                                            .step_by(0.05),
                                    );
                                });

                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button("Zero (0.0)").on_hover_text("Ablate neuron").clicked() {
                                        self.edit_alpha = 0.0;
                                    }
                                    if ui.button("Reset (1.0)").on_hover_text("Identity scale").clicked() {
                                        self.edit_alpha = 1.0;
                                    }
                                    let apply_btn = egui::Button::new(
                                        RichText::new("Apply Edit").strong().color(Color32::WHITE),
                                    )
                                    .fill(pal.accent)
                                    .corner_radius(CornerRadius::same(6));
                                    if ui.add_enabled(!self.surgery_busy, apply_btn).clicked() {
                                        self.spawn_surgery_edit(ui.ctx().clone(), self.manual_layer, self.manual_neuron, self.edit_alpha);
                                    }
                                    if ui.add_enabled(!self.surgery_busy, egui::Button::new("Revert")).clicked() {
                                        self.spawn_surgery_edit(ui.ctx().clone(), self.manual_layer, self.manual_neuron, 1.0);
                                    }
                                });

                                ui.add_space(8.0);
                                ui.separator();
                                ui.label(
                                    RichText::new(format!("Active Edit Stack ({})", self.edit_stack.len()))
                                        .small()
                                        .strong()
                                        .color(pal.dim),
                                );
                                if self.edit_stack.is_empty() {
                                    ui.label(RichText::new("No active edits.").small().color(pal.dim));
                                } else {
                                    ScrollArea::vertical()
                                        .id_salt("neuro_edit_stack")
                                        .max_height(120.0)
                                        .show(ui, |ui| {
                                            for e in &self.edit_stack {
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(format!("L{}::N{}", e.layer, e.neuron))
                                                            .monospace()
                                                            .strong()
                                                            .color(pal.violet),
                                                    );
                                                    let c = if e.alpha == 0.0 {
                                                        pal.error
                                                    } else if e.alpha > 1.0 {
                                                        pal.success
                                                    } else {
                                                        pal.amber
                                                    };
                                                    ui.label(
                                                        RichText::new(format!("alpha = {:.2}", e.alpha))
                                                            .monospace()
                                                            .color(c),
                                                    );
                                                    if !e.note.is_empty() {
                                                        ui.label(RichText::new(&e.note).small().color(pal.dim));
                                                    }
                                                });
                                            }
                                        });
                                }
                            });
                        });

                        ui.add_space(10.0);

                        // Bottom: Before / After Output Diff
                        section_card(ui, pal, "Before / After Output Diff", |ui| {
                            if self.baseline_output.is_empty() && self.current_output.is_empty() {
                                ui.label(
                                    RichText::new("Run Generate to capture baseline, apply neuron edits, and re-run Generate to inspect the diff.")
                                        .small()
                                        .color(pal.dim),
                                );
                            } else {
                                ui.columns(2, |cols| {
                                    Frame::NONE
                                        .fill(pal.bg)
                                        .stroke(Stroke::new(1.0, pal.border))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(8, 6))
                                        .show(&mut cols[0], |ui| {
                                            ui.label(RichText::new("Before (Baseline)").small().strong().color(pal.dim));
                                            ui.separator();
                                            ui.label(RichText::new(&self.baseline_output).monospace().color(pal.fg));
                                        });

                                    Frame::NONE
                                        .fill(pal.bg)
                                        .stroke(Stroke::new(1.0, pal.violet.gamma_multiply(0.55)))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(8, 6))
                                        .show(&mut cols[1], |ui| {
                                            ui.label(RichText::new("After (Current)").small().strong().color(pal.violet));
                                            ui.separator();
                                            render_word_diff(ui, &self.baseline_output, &self.current_output, pal);
                                        });
                                });
                            }
                        });

                        if !self.surgery_status.is_empty() {
                            ui.add_space(8.0);
                            ui.label(RichText::new(&self.surgery_status).small().color(pal.dim));
                        }
                    });
            });
    }

    fn spawn_surgery_info(&mut self, egui_ctx: egui::Context) {
        let rt = match shared_rt() {
            Ok(rt) => rt,
            Err(e) => {
                self.surgery_status = format!("Runtime error: {e}");
                return;
            }
        };
        self.surgery_busy = true;
        self.surgery_status = "Querying /info...".into();
        let url = format!("{}/info", self.surgery_url.trim_end_matches('/'));
        let tx = self.tx.clone();
        rt.spawn(async move {
            let res = async_json_get(&url).await.map(|v| ModelInfo {
                model_name: v
                    .get("model")
                    .or_else(|| v.get("model_name"))
                    .or_else(|| v.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown Model")
                    .to_string(),
                num_layers: v
                    .get("num_layers")
                    .or_else(|| v.get("n_layers"))
                    .and_then(Value::as_u64)
                    .map(|x| x as usize),
                hidden_size: v
                    .get("hidden_size")
                    .or_else(|| v.get("d_model"))
                    .and_then(Value::as_u64)
                    .map(|x| x as usize),
                device: v
                    .get("device")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                raw_summary: v.to_string(),
            });
            let _ = tx.send(NeuroAsyncMsg::SurgeryInfo(res));
            egui_ctx.request_repaint();
        });
    }

    fn spawn_surgery_generate(&mut self, egui_ctx: egui::Context, is_baseline: bool) {
        let rt = match shared_rt() {
            Ok(rt) => rt,
            Err(e) => {
                self.surgery_status = format!("Runtime error: {e}");
                return;
            }
        };
        self.surgery_busy = true;
        self.surgery_status = "Calling /generate...".into();
        let url = format!("{}/generate", self.surgery_url.trim_end_matches('/'));
        let body = json!({
            "prompt": self.surgery_prompt,
            "max_tokens": self.surgery_max_tokens,
            "temperature": self.surgery_temp,
        });
        let tx = self.tx.clone();
        rt.spawn(async move {
            let res = async_json_post(&url, body).await.map(|v| {
                let text = extract_text_from_json(&v);
                let mut toks = Vec::new();
                if let Some(arr) = v.get("tokens").and_then(Value::as_array) {
                    for (i, item) in arr.iter().enumerate() {
                        if let Some(s) = item.as_str() {
                            toks.push(GeneratedToken {
                                index: i,
                                text: s.to_string(),
                                token_id: None,
                                prob: None,
                            });
                        } else if let Some(obj) = item.as_object() {
                            let t = obj
                                .get("text")
                                .or_else(|| obj.get("token"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let tid = obj.get("id").or_else(|| obj.get("token_id")).and_then(Value::as_i64);
                            let prob = obj.get("prob").and_then(Value::as_f64).map(|x| x as f32);
                            toks.push(GeneratedToken {
                                index: obj.get("index").and_then(Value::as_u64).map(|x| x as usize).unwrap_or(i),
                                text: t,
                                token_id: tid,
                                prob,
                            });
                        }
                    }
                }
                if toks.is_empty() && !text.is_empty() {
                    for (i, piece) in text.split_inclusive(' ').enumerate() {
                        toks.push(GeneratedToken {
                            index: i,
                            text: piece.to_string(),
                            token_id: None,
                            prob: None,
                        });
                    }
                }
                (text, toks)
            });
            let _ = tx.send(NeuroAsyncMsg::SurgeryGenerate {
                is_baseline,
                result: res,
            });
            egui_ctx.request_repaint();
        });
    }

    fn spawn_surgery_attribute(&mut self, egui_ctx: egui::Context, token_idx: usize) {
        let rt = match shared_rt() {
            Ok(rt) => rt,
            Err(e) => {
                self.surgery_status = format!("Runtime error: {e}");
                return;
            }
        };
        self.surgery_busy = true;
        self.surgery_status = format!("Calling /attribute for token #{token_idx}...");
        let url = format!("{}/attribute", self.surgery_url.trim_end_matches('/'));
        let tok_text = self
            .tokens
            .iter()
            .find(|t| t.index == token_idx)
            .map(|t| t.text.clone())
            .unwrap_or_default();
        let body = json!({
            "prompt": self.surgery_prompt,
            "token_index": token_idx,
            "token": tok_text,
            "top_k": 24,
        });
        let tx = self.tx.clone();
        rt.spawn(async move {
            let res = async_json_post(&url, body).await.map(|v| {
                let mut list = Vec::new();
                let arr = v
                    .get("neurons")
                    .or_else(|| v.get("contributors"))
                    .or_else(|| v.get("attributions"))
                    .and_then(Value::as_array);
                if let Some(items) = arr {
                    for item in items {
                        let layer = item.get("layer").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let neuron = item
                            .get("neuron")
                            .or_else(|| item.get("index"))
                            .or_else(|| item.get("unit"))
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as usize;
                        let score = item
                            .get("score")
                            .or_else(|| item.get("attribution"))
                            .or_else(|| item.get("contribution"))
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0) as f32;
                        let activation = item
                            .get("activation")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0) as f32;
                        let label = item
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        list.push(NeuronContributor {
                            layer,
                            neuron,
                            score,
                            activation,
                            label,
                        });
                    }
                }
                (token_idx, list)
            });
            let _ = tx.send(NeuroAsyncMsg::SurgeryAttribute(res));
            egui_ctx.request_repaint();
        });
    }

    fn spawn_surgery_edit(&mut self, egui_ctx: egui::Context, layer: usize, neuron: usize, alpha: f32) {
        let rt = match shared_rt() {
            Ok(rt) => rt,
            Err(e) => {
                self.surgery_status = format!("Runtime error: {e}");
                return;
            }
        };
        self.surgery_busy = true;
        self.surgery_status = format!("Applying /edit L{layer}::N{neuron} alpha={alpha:.2}...");
        let url = format!("{}/edit", self.surgery_url.trim_end_matches('/'));
        let body = json!({
            "layer": layer,
            "neuron": neuron,
            "alpha": alpha,
        });
        let tx = self.tx.clone();
        rt.spawn(async move {
            let res = async_json_post(&url, body).await.map(|v| AppliedEdit {
                layer,
                neuron,
                alpha,
                note: v
                    .get("status")
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("applied")
                    .to_string(),
            });
            let _ = tx.send(NeuroAsyncMsg::SurgeryEdit(res));
            egui_ctx.request_repaint();
        });
    }

    fn spawn_surgery_revert_all(&mut self, egui_ctx: egui::Context) {
        let rt = match shared_rt() {
            Ok(rt) => rt,
            Err(e) => {
                self.surgery_status = format!("Runtime error: {e}");
                return;
            }
        };
        self.surgery_busy = true;
        self.surgery_status = "Calling /revert_all...".into();
        let url = format!("{}/revert_all", self.surgery_url.trim_end_matches('/'));
        let tx = self.tx.clone();
        rt.spawn(async move {
            let res = async_json_post(&url, json!({})).await.map(|v| {
                v.get("message")
                    .or_else(|| v.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("Reverted all surgery edits.")
                    .to_string()
            });
            let _ = tx.send(NeuroAsyncMsg::SurgeryRevertAll(res));
            egui_ctx.request_repaint();
        });
    }

    fn spawn_surgery_bake(&mut self, egui_ctx: egui::Context) {
        let rt = match shared_rt() {
            Ok(rt) => rt,
            Err(e) => {
                self.surgery_status = format!("Runtime error: {e}");
                return;
            }
        };
        self.surgery_busy = true;
        self.surgery_status = "Calling /bake...".into();
        let url = format!("{}/bake", self.surgery_url.trim_end_matches('/'));
        let path = self.bake_path.clone();
        let tx = self.tx.clone();
        rt.spawn(async move {
            let res = async_json_post(&url, json!({ "output_path": path })).await.map(|v| {
                v.get("message")
                    .or_else(|| v.get("path"))
                    .or_else(|| v.get("status"))
                    .and_then(Value::as_str)
                    .map(|s| format!("Baked: {s}"))
                    .unwrap_or_else(|| "Baked edits successfully.".to_string())
            });
            let _ = tx.send(NeuroAsyncMsg::SurgeryBake(res));
            egui_ctx.request_repaint();
        });
    }

}

fn section_card(ui: &mut egui::Ui, pal: &JacPalette, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    Frame::NONE
        .fill(pal.surface)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.label(RichText::new(title).strong().size(13.0).color(pal.fg));
            ui.add_space(6.0);
            body(ui);
        });
}

fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    Frame::NONE
        .fill(color.gamma_multiply(0.16))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().monospace().color(color));
        })
        .response
}

fn render_word_diff(ui: &mut egui::Ui, before: &str, after: &str, pal: &JacPalette) {
    let b_words: Vec<&str> = before.split_whitespace().collect();
    let a_words: Vec<&str> = after.split_whitespace().collect();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let max_len = b_words.len().max(a_words.len());
        for i in 0..max_len {
            let bw = b_words.get(i).copied();
            let aw = a_words.get(i).copied();
            match (bw, aw) {
                (Some(b), Some(a)) if b == a => {
                    ui.label(RichText::new(a).monospace().color(pal.fg));
                }
                (Some(b), Some(a)) => {
                    ui.label(
                        RichText::new(b)
                            .monospace()
                            .strikethrough()
                            .color(pal.error.gamma_multiply(0.85)),
                    );
                    ui.label(
                        RichText::new(a)
                            .monospace()
                            .strong()
                            .color(pal.success),
                    );
                }
                (None, Some(a)) => {
                    ui.label(RichText::new(a).monospace().strong().color(pal.success));
                }
                (Some(b), None) => {
                    ui.label(
                        RichText::new(b)
                            .monospace()
                            .strikethrough()
                            .color(pal.error.gamma_multiply(0.85)),
                    );
                }
                (None, None) => {}
            }
        }
    });
}

fn extract_text_from_json(v: &Value) -> String {
    v.get("text")
        .or_else(|| v.get("output"))
        .or_else(|| v.get("completion"))
        .or_else(|| v.get("generated_text"))
        .and_then(Value::as_str)
        .map(|s| s.to_string())
        .unwrap_or_else(|| v.to_string())
}

async fn call_openrouter(
    client: &reqwest::Client,
    api_key: &str,
    model: &str,
    system: &str,
    prompt: &str,
) -> Result<String, String> {
    let resp = client
        .post("https://openrouter.ai/api/v1/chat/completions")
        .timeout(Duration::from_secs(45))
        .bearer_auth(api_key)
        .json(&json!({
            "model": model,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": prompt },
            ],
            "max_tokens": 256,
            "temperature": 0.3,
        }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {v}"));
    }
    Ok(v["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .to_string())
}

async fn async_json_get(url: &str) -> Result<Value, String> {
    let client = shared_http()?;
    let resp = client
        .get(url)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {text}"));
    }
    serde_json::from_str::<Value>(&text).map_err(|e| format!("Invalid JSON: {e}"))
}

async fn async_json_post(url: &str, body: Value) -> Result<Value, String> {
    let client = shared_http()?;
    let resp = client
        .post(url)
        .timeout(Duration::from_secs(60))
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("HTTP {status}: {text}"));
    }
    serde_json::from_str::<Value>(&text).map_err(|e| format!("Invalid JSON: {e}"))
}
