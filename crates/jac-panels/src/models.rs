use crate::context::PanelContext;
use crossbeam_channel::Receiver;
use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Ui, Vec2};
use jac_core::types::{ModelEntry, UiCommand};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ModelSourceFilter {
    #[default]
    All,
    Strata,
    Ollama,
    LmStudio,
    Mlx,
    Gguf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelKind {
    Strata,
    Ollama,
    LmStudio,
    Mlx,
    Gguf,
}

fn normalize_model_id(id: &str) -> String {
    id.trim().replace('\\', "/").to_lowercase()
}

struct QuickTestResult {
    output: String,
    error: Option<String>,
    meta: String,
}

pub struct ModelsPanel {
    search: String,
    source_filter: ModelSourceFilter,
    quick_prompt: String,
    selected_test_model: String,
    test_running: bool,
    test_output: String,
    test_error: Option<String>,
    test_meta: Option<String>,
    test_rx: Option<Receiver<QuickTestResult>>,
}

impl Default for ModelsPanel {
    fn default() -> Self {
        Self {
            search: String::new(),
            source_filter: ModelSourceFilter::All,
            quick_prompt: "Reply with a one-sentence readiness check and confirm your model name.".into(),
            selected_test_model: String::new(),
            test_running: false,
            test_output: String::new(),
            test_error: None,
            test_meta: None,
            test_rx: None,
        }
    }
}

fn classify_model(m: &ModelEntry) -> ModelKind {
    let lower = normalize_model_id(&m.id);
    if lower.starts_with("ollama:") {
        ModelKind::Ollama
    } else if lower.starts_with("lmstudio:") {
        ModelKind::LmStudio
    } else if lower.starts_with("mlx:") {
        ModelKind::Mlx
    } else if lower.ends_with(".strata")
        || (lower.starts_with("local:") && lower.ends_with(".json"))
    {
        ModelKind::Strata
    } else {
        ModelKind::Gguf
    }
}

impl ModelsPanel {
    fn poll_test_result(&mut self) {
        if let Some(rx) = &self.test_rx {
            if let Ok(res) = rx.try_recv() {
                self.test_running = false;
                self.test_output = res.output;
                self.test_error = res.error;
                self.test_meta = Some(res.meta);
                self.test_rx = None;
            }
        }
    }

    fn spawn_ollama_test(&mut self, model_name: String, prompt: String, egui_ctx: egui::Context) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.test_rx = Some(rx);
        self.test_running = true;
        self.test_error = None;
        self.test_output.clear();
        self.test_meta = Some(format!("Querying http://127.0.0.1:11434 ({model_name})…"));

        std::thread::spawn(move || {
            let t0 = Instant::now();
            let result = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt.block_on(async move {
                    let client = reqwest::Client::builder()
                        .timeout(Duration::from_secs(90))
                        .build()
                        .map_err(|e| format!("HTTP client error: {e}"))?;

                    let body = json!({
                        "model": model_name,
                        "messages": [{ "role": "user", "content": prompt }],
                        "stream": false
                    });

                    let resp = client
                        .post("http://127.0.0.1:11434/api/chat")
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| format!("Ollama unreachable at 127.0.0.1:11434: {e}"))?;

                    if !resp.status().is_success() {
                        let code = resp.status();
                        let txt = resp.text().await.unwrap_or_default();
                        return Err(format!("Ollama HTTP {code}: {txt}"));
                    }

                    let v: Value = resp
                        .json()
                        .await
                        .map_err(|e| format!("Invalid JSON from Ollama: {e}"))?;

                    let content = v
                        .pointer("/message/content")
                        .and_then(|x| x.as_str())
                        .or_else(|| v.get("response").and_then(|x| x.as_str()))
                        .unwrap_or("")
                        .trim()
                        .to_string();

                    let eval_count = v.get("eval_count").and_then(|x| x.as_u64());
                    let eval_ns = v.get("eval_duration").and_then(|x| x.as_u64());
                    let elapsed = t0.elapsed().as_secs_f32();
                    let tps = match (eval_count, eval_ns) {
                        (Some(c), Some(ns)) if ns > 0 => {
                            format!(" · {:.1} tok/s", (c as f64) / (ns as f64 / 1e9))
                        }
                        _ => String::new(),
                    };

                    Ok((
                        content,
                        format!("Ollama ({model_name}) · {elapsed:.2}s{tps}"),
                    ))
                }),
                Err(e) => Err(format!("Tokio runtime error: {e}")),
            };

            let msg = match result {
                Ok((output, meta)) => QuickTestResult {
                    output,
                    error: None,
                    meta,
                },
                Err(err) => QuickTestResult {
                    output: String::new(),
                    error: Some(err),
                    meta: format!("Failed after {:.2}s", t0.elapsed().as_secs_f32()),
                },
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        self.poll_test_result();
        let pal = ctx.pal;

        let active_model_id = ctx.cfg.read().active_model_id();

        if self.selected_test_model.is_empty() {
            if let Some(first_ollama) = ctx
                .local_models
                .iter()
                .find(|m| m.id.starts_with("ollama:"))
            {
                self.selected_test_model = first_ollama.id.clone();
            } else if let Some(first) = ctx.local_models.first() {
                self.selected_test_model = first.id.clone();
            } else {
                self.selected_test_model = active_model_id.clone();
            }
        }

        let mut strata_count = 0usize;
        let mut ollama_count = 0usize;
        let mut lmstudio_count = 0usize;
        let mut mlx_count = 0usize;
        let mut gguf_count = 0usize;
        for m in ctx.local_models {
            match classify_model(m) {
                ModelKind::Strata => strata_count += 1,
                ModelKind::Ollama => ollama_count += 1,
                ModelKind::LmStudio => lmstudio_count += 1,
                ModelKind::Mlx => mlx_count += 1,
                ModelKind::Gguf => gguf_count += 1,
            }
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(Margin::symmetric(24, 22))
                    .show(ui, |ui| {
                        ui.set_max_width(1040.0);

                        // ── Header Bar ──────────────────────────────────────────────
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("LOCAL INFERENCE · OLLAMA + STRATA + GGUF")
                                        .monospace()
                                        .size(10.5)
                                        .color(pal.violet),
                                );
                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("Local Models")
                                            .size(23.0)
                                            .strong()
                                            .color(pal.fg),
                                    );
                                    ui.add_space(8.0);
                                    let (runtime_lbl, has_adlx) = {
                                        let cfg_r = ctx.cfg.read();
                                        let active_id = cfg_r.active_model_id();
                                        let is_gguf = cfg_r.is_gguf_model(&active_id);
                                        let adlx_ok = !cfg_r.gpu_tune_exe.trim().is_empty()
                                            && std::path::Path::new(cfg_r.gpu_tune_exe.trim()).is_file();
                                        let lbl = if active_id.to_lowercase().contains("glimmer") {
                                            "W4A8 + DFlash-2"
                                        } else if is_gguf {
                                            "Local"
                                        } else {
                                            "Strata"
                                        };
                                        (lbl, adlx_ok)
                                    };
                                    let (s_txt, s_col) = if ctx.strata_loaded {
                                        if let Some(tps) = ctx.strata_tok_s {
                                            (format!("● {runtime_lbl} Loaded · {tps:.1} tok/s"), pal.success)
                                        } else {
                                            (format!("● {runtime_lbl} Loaded"), pal.success)
                                        }
                                    } else {
                                        (format!("○ {runtime_lbl} Unloaded"), pal.dim)
                                    };
                                    egui::Frame::NONE
                                        .fill(s_col.gamma_multiply(0.12).lerp_to_gamma(pal.surface, 0.5))
                                        .stroke(Stroke::new(1.0, s_col.gamma_multiply(0.4)))
                                        .corner_radius(CornerRadius::same(99))
                                        .inner_margin(Margin::symmetric(9, 3))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(s_txt).monospace().size(11.0).color(s_col),
                                            );
                                        });
                                });
                            });

                            let (runtime_lbl, has_adlx) = {
                                let cfg_r = ctx.cfg.read();
                                let is_gguf = cfg_r.is_gguf_model(&cfg_r.active_model_id());
                                let adlx_ok = !cfg_r.gpu_tune_exe.trim().is_empty()
                                    && std::path::Path::new(cfg_r.gpu_tune_exe.trim()).is_file();
                                (if is_gguf { "Local" } else { "Strata" }, adlx_ok)
                            };
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("↻ Refresh").size(12.0).color(pal.fg),
                                            )
                                            .fill(pal.surface)
                                            .stroke(Stroke::new(1.0, pal.border))
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        let _ = ctx.cmd_tx.send(UiCommand::RefreshModels);
                                    }

                                    if has_adlx {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("⚡ ADLX GPU Tune")
                                                        .size(12.0)
                                                        .color(pal.amber),
                                                )
                                                .fill(
                                                    pal.amber
                                                        .gamma_multiply(0.12)
                                                        .lerp_to_gamma(pal.surface, 0.55),
                                                )
                                                .stroke(Stroke::new(1.0, pal.amber.gamma_multiply(0.45)))
                                                .corner_radius(CornerRadius::same(7)),
                                            )
                                            .on_hover_text("Apply configured ADLX GPU tuning profile")
                                            .clicked()
                                        {
                                            let _ = ctx.cmd_tx.send(UiCommand::RunGpuTune);
                                        }
                                    }

                                    if ctx.strata_loaded {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(format!("■ Unload {runtime_lbl}"))
                                                        .size(12.0)
                                                        .color(pal.error),
                                                )
                                                .fill(
                                                    pal.error
                                                        .gamma_multiply(0.12)
                                                        .lerp_to_gamma(pal.surface, 0.55),
                                                )
                                                .stroke(Stroke::new(
                                                    1.0,
                                                    pal.error.gamma_multiply(0.45),
                                                ))
                                                .corner_radius(CornerRadius::same(7)),
                                            )
                                            .clicked()
                                        {
                                            let _ = ctx.cmd_tx.send(UiCommand::UnloadStrata);
                                        }
                                    } else if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(format!("▶ Load {runtime_lbl}"))
                                                    .size(12.0)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(pal.violet)
                                            .stroke(Stroke::NONE)
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        let _ = ctx.cmd_tx.send(UiCommand::LoadStrata);
                                    }
                                },
                            );
                        });

                        ui.add_space(16.0);

                        // ── Search & Filter Bar ─────────────────────────────────────
                        egui::Frame::NONE
                            .fill(pal.surface)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(12, 9))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.search)
                                            .desired_width(280.0)
                                            .hint_text("Search local models (Strata, Ollama, GGUF)…"),
                                    );
                                    ui.add_space(8.0);

                                    let mut filters = vec![
                                        (
                                            ModelSourceFilter::All,
                                            format!("All ({})", ctx.local_models.len()),
                                        ),
                                        (
                                            ModelSourceFilter::Strata,
                                            format!("Strata ({strata_count})"),
                                        ),
                                        (
                                            ModelSourceFilter::Ollama,
                                            format!("Ollama ({ollama_count})"),
                                        ),
                                        (
                                            ModelSourceFilter::Gguf,
                                            format!("GGUF ({gguf_count})"),
                                        ),
                                    ];
                                    if lmstudio_count > 0 || self.source_filter == ModelSourceFilter::LmStudio {
                                        filters.push((
                                            ModelSourceFilter::LmStudio,
                                            format!("LM Studio ({lmstudio_count})"),
                                        ));
                                    }
                                    if mlx_count > 0 || self.source_filter == ModelSourceFilter::Mlx {
                                        filters.push((
                                            ModelSourceFilter::Mlx,
                                            format!("MLX ({mlx_count})"),
                                        ));
                                    }

                                    for (f, lbl) in filters {
                                        let sel = self.source_filter == f;
                                        let btn = egui::Button::new(
                                            RichText::new(lbl)
                                                .size(11.5)
                                                .color(if sel { pal.fg } else { pal.dim }),
                                        )
                                        .fill(if sel {
                                            pal.accent
                                                .gamma_multiply(0.22)
                                                .lerp_to_gamma(pal.surface, 0.35)
                                        } else {
                                            pal.tool_bg
                                        })
                                        .stroke(Stroke::new(
                                            1.0,
                                            if sel { pal.accent } else { pal.border },
                                        ))
                                        .corner_radius(CornerRadius::same(6));
                                        if ui.add(btn).clicked() {
                                            self.source_filter = f;
                                        }
                                    }

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new("Ollama: 127.0.0.1:11434")
                                                    .monospace()
                                                    .size(10.5)
                                                    .color(pal.dim),
                                            );
                                        },
                                    );
                                });
                            });

                        ui.add_space(14.0);

                        // ── Models List ─────────────────────────────────────────────
                        let active_norm = normalize_model_id(&active_model_id);
                        let q = self.search.trim().to_lowercase();
                        let filtered: Vec<&ModelEntry> = ctx
                            .local_models
                            .iter()
                            .filter(|m| {
                                let kind = classify_model(m);
                                let kind_ok = match self.source_filter {
                                    ModelSourceFilter::All => true,
                                    ModelSourceFilter::Strata => kind == ModelKind::Strata,
                                    ModelSourceFilter::Ollama => kind == ModelKind::Ollama,
                                    ModelSourceFilter::LmStudio => kind == ModelKind::LmStudio,
                                    ModelSourceFilter::Mlx => kind == ModelKind::Mlx,
                                    ModelSourceFilter::Gguf => kind == ModelKind::Gguf,
                                };
                                if !kind_ok {
                                    return false;
                                }
                                if q.is_empty() {
                                    return true;
                                }
                                m.label.to_lowercase().contains(&q)
                                    || m.id.to_lowercase().contains(&q)
                                    || m.size_label.to_lowercase().contains(&q)
                            })
                            .collect();

                        if filtered.is_empty() {
                            egui::Frame::NONE
                                .fill(pal.tool_bg)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::symmetric(18, 22))
                                .show(ui, |ui| {
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new("No local models match this filter.")
                                                .size(13.5)
                                                .color(pal.dim),
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(
                                                "Make sure Ollama is running on 127.0.0.1:11434, Strata pack paths are set in Settings, or place .gguf files in ~/.jac/models.",
                                            )
                                            .size(11.5)
                                            .color(pal.dim),
                                        );
                                    });
                                });
                        } else {
                            for m in filtered {
                                let kind = classify_model(m);
                                let is_active = normalize_model_id(&m.id) == active_norm;
                                let is_loaded = m.loaded;

                                let (badge_txt, badge_col) = match kind {
                                    ModelKind::Strata => ("STRATA", pal.violet),
                                    ModelKind::Ollama => ("OLLAMA", pal.accent),
                                    ModelKind::LmStudio => ("LM STUDIO", pal.success),
                                    ModelKind::Mlx => ("MLX", pal.success),
                                    ModelKind::Gguf => ("GGUF", pal.amber),
                                };

                                egui::Frame::NONE
                                    .fill(pal.surface)
                                    .stroke(Stroke::new(
                                        1.0,
                                        if is_active {
                                            pal.accent.gamma_multiply(0.75)
                                        } else {
                                            pal.border
                                        },
                                    ))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::symmetric(14, 11))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.vertical(|ui| {
                                                ui.horizontal_wrapped(|ui| {
                                                    egui::Frame::NONE
                                                        .fill(
                                                            badge_col
                                                                .gamma_multiply(0.14)
                                                                .lerp_to_gamma(pal.surface, 0.4),
                                                        )
                                                        .stroke(Stroke::new(
                                                            1.0,
                                                            badge_col.gamma_multiply(0.4),
                                                        ))
                                                        .corner_radius(CornerRadius::same(5))
                                                        .inner_margin(Margin::symmetric(6, 2))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                RichText::new(badge_txt)
                                                                    .monospace()
                                                                    .size(9.5)
                                                                    .strong()
                                                                    .color(badge_col),
                                                            );
                                                        });

                                                    ui.label(
                                                        RichText::new(&m.label)
                                                            .size(14.0)
                                                            .strong()
                                                            .color(pal.fg),
                                                    );

                                                    if !m.size_label.is_empty() {
                                                        ui.label(
                                                            RichText::new(&m.size_label)
                                                                .monospace()
                                                                .size(11.0)
                                                                .color(pal.dim),
                                                        );
                                                    }

                                                    if is_loaded {
                                                        ui.label(
                                                            RichText::new("● LOADED")
                                                                .monospace()
                                                                .size(10.0)
                                                                .color(pal.success),
                                                        );
                                                    }

                                                    if is_active {
                                                        ui.label(
                                                            RichText::new("★ ACTIVE")
                                                                .monospace()
                                                                .size(10.0)
                                                                .color(pal.accent),
                                                        );
                                                    }
                                                });

                                                ui.add_space(3.0);
                                                ui.label(
                                                    RichText::new(&m.id)
                                                        .monospace()
                                                        .size(10.5)
                                                        .color(pal.dim),
                                                );
                                            });

                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let use_btn = egui::Button::new(
                                                        RichText::new(if is_active {
                                                            "Active"
                                                        } else {
                                                            "Use"
                                                        })
                                                        .size(11.5)
                                                        .color(if is_active {
                                                            pal.accent
                                                        } else {
                                                            pal.fg
                                                        }),
                                                    )
                                                    .fill(if is_active {
                                                        pal.accent
                                                            .gamma_multiply(0.15)
                                                            .lerp_to_gamma(pal.surface, 0.4)
                                                    } else {
                                                        pal.tool_bg
                                                    })
                                                    .stroke(Stroke::new(
                                                        1.0,
                                                        if is_active {
                                                            pal.accent
                                                        } else {
                                                            pal.border
                                                        },
                                                    ))
                                                    .corner_radius(CornerRadius::same(6));
                                                    if ui.add_enabled(!is_active, use_btn).clicked()
                                                    {
                                                        let _ = ctx
                                                            .cmd_tx
                                                            .send(UiCommand::SetModel(m.id.clone()));
                                                    }

                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new("Test")
                                                                    .size(11.5)
                                                                    .color(pal.dim),
                                                            )
                                                            .fill(Color32::TRANSPARENT)
                                                            .stroke(Stroke::new(1.0, pal.border))
                                                            .corner_radius(CornerRadius::same(6)),
                                                        )
                                                        .on_hover_text(
                                                            "Select this model in Quick Test below",
                                                        )
                                                        .clicked()
                                                    {
                                                        self.selected_test_model = m.id.clone();
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(8.0);
                            }
                        }

                        ui.add_space(14.0);

                        // ── Quick Test Prompt Box ───────────────────────────────────
                        egui::Frame::NONE
                            .fill(pal.surface)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(16, 14))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new("Quick Test")
                                            .size(15.0)
                                            .strong()
                                            .color(pal.fg),
                                    );
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new("Target:")
                                            .size(12.0)
                                            .color(pal.dim),
                                    );

                                    let selected_label: String = ctx
                                        .local_models
                                        .iter()
                                        .find(|m| m.id == self.selected_test_model)
                                        .map(|m| m.label.clone())
                                        .unwrap_or_else(|| {
                                            if self.selected_test_model.is_empty() {
                                                "Active model".to_string()
                                            } else {
                                                self.selected_test_model.clone()
                                            }
                                        });

                                    egui::ComboBox::from_id_salt("models_quick_test_target")
                                        .selected_text(selected_label)
                                        .width(260.0)
                                        .show_ui(ui, |ui| {
                                            for m in ctx.local_models {
                                                ui.selectable_value(
                                                    &mut self.selected_test_model,
                                                    m.id.clone(),
                                                    &m.label,
                                                );
                                            }
                                        });
                                });

                                ui.add_space(8.0);
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.quick_prompt)
                                        .desired_rows(3)
                                        .desired_width(f32::INFINITY)
                                        .hint_text("Enter a test prompt to verify local inference…"),
                                );
                                ui.add_space(10.0);

                                let target_is_ollama =
                                    self.selected_test_model.starts_with("ollama:");
                                let prompt_ready = !self.quick_prompt.trim().is_empty();

                                ui.horizontal(|ui| {
                                    let run_label = if self.test_running {
                                        "Running…"
                                    } else if target_is_ollama {
                                        "▶ Run Ollama HTTP Test"
                                    } else {
                                        "▶ Run in Chat"
                                    };
                                    let run_btn = egui::Button::new(
                                        RichText::new(run_label)
                                            .size(12.0)
                                            .strong()
                                            .color(Color32::WHITE),
                                    )
                                    .fill(pal.accent)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(7))
                                    .min_size(Vec2::new(120.0, 28.0));

                                    if ui
                                        .add_enabled(!self.test_running && prompt_ready, run_btn)
                                        .clicked()
                                    {
                                        let prompt = self.quick_prompt.trim().to_string();
                                        if let Some(ollama_name) =
                                            self.selected_test_model.strip_prefix("ollama:")
                                        {
                                            self.spawn_ollama_test(
                                                ollama_name.to_string(),
                                                prompt,
                                                ui.ctx().clone(),
                                            );
                                        } else {
                                            let model_id = if self.selected_test_model.is_empty() {
                                                active_model_id.clone()
                                            } else {
                                                self.selected_test_model.clone()
                                            };
                                            if !model_id.is_empty()
                                                && normalize_model_id(&model_id) != active_norm
                                            {
                                                let _ = ctx
                                                    .cmd_tx
                                                    .send(UiCommand::SetModel(model_id));
                                            }
                                            ctx.seed_chat = Some(prompt);
                                        }
                                    }

                                    if target_is_ollama {
                                        if ui
                                            .add_enabled(
                                                prompt_ready,
                                                egui::Button::new(
                                                    RichText::new("Send to Chat ↗")
                                                        .size(12.0)
                                                        .color(pal.dim),
                                                )
                                                .fill(pal.tool_bg)
                                                .stroke(Stroke::new(1.0, pal.border))
                                                .corner_radius(CornerRadius::same(7)),
                                            )
                                            .clicked()
                                        {
                                            if !self.selected_test_model.is_empty()
                                                && normalize_model_id(&self.selected_test_model)
                                                    != active_norm
                                            {
                                                let _ = ctx.cmd_tx.send(UiCommand::SetModel(
                                                    self.selected_test_model.clone(),
                                                ));
                                            }
                                            ctx.seed_chat =
                                                Some(self.quick_prompt.trim().to_string());
                                        }
                                    }

                                    if let Some(meta) = &self.test_meta {
                                        ui.add_space(6.0);
                                        ui.label(
                                            RichText::new(meta)
                                                .monospace()
                                                .size(11.0)
                                                .color(if self.test_error.is_some() {
                                                    pal.error
                                                } else {
                                                    pal.dim
                                                }),
                                        );
                                    }
                                });

                                if self.test_error.is_some() || !self.test_output.is_empty() {
                                    ui.add_space(10.0);
                                    let is_err = self.test_error.is_some();
                                    egui::Frame::NONE
                                        .fill(pal.tool_bg)
                                        .stroke(Stroke::new(
                                            1.0,
                                            if is_err {
                                                pal.error.gamma_multiply(0.55)
                                            } else {
                                                pal.border
                                            },
                                        ))
                                        .corner_radius(CornerRadius::same(8))
                                        .inner_margin(Margin::symmetric(12, 10))
                                        .show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            if let Some(err) = &self.test_error {
                                                ui.label(
                                                    RichText::new(err)
                                                        .monospace()
                                                        .size(11.5)
                                                        .color(pal.error),
                                                );
                                            } else {
                                                ui.label(
                                                    RichText::new(&self.test_output)
                                                        .size(12.5)
                                                        .color(pal.fg),
                                                );
                                            }
                                        });
                                }
                            });
                    });
            });
    }
}
