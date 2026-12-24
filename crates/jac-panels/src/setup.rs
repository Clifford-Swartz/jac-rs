use crate::context::PanelContext;
use crossbeam_channel::Receiver;
use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Ui, Vec2};
use jac_core::config::{jac_home_dir, JacConfig};
use jac_core::strata::{discover_local_gguf_models, discover_strata_http_configs};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckStatus {
    Ready,
    Partial,
    Missing,
}

impl CheckStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Partial => "Partial",
            Self::Missing => "Missing",
        }
    }
}

#[derive(Debug, Clone)]
struct ComponentCheck {
    name: &'static str,
    feature: &'static str,
    desc: &'static str,
    status: CheckStatus,
    detail: String,
    size_hint: String,
}

#[derive(Default)]
pub struct SetupPanel {
    components: Vec<ComponentCheck>,
    checked_once: bool,
    checking: bool,
    last_checked: Option<String>,
    check_rx: Option<Receiver<(Vec<ComponentCheck>, String)>>,
}

impl SetupPanel {
    fn poll_recheck(&mut self) {
        if let Some(rx) = &self.check_rx {
            if let Ok((comps, ts)) = rx.try_recv() {
                self.components = comps;
                self.last_checked = Some(ts);
                self.checking = false;
                self.check_rx = None;
            }
        }
    }

    fn start_recheck(&mut self, cfg: JacConfig, egui_ctx: egui::Context) {
        if self.checking {
            return;
        }
        self.checked_once = true;
        self.checking = true;
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.check_rx = Some(rx);
        std::thread::spawn(move || {
            let comps = vec![
                check_strata_engine(&cfg),
                check_qwen4_strata_q4lite(&cfg),
                check_inkling_sq15(&cfg),
                check_inkling_vision(&cfg),
                check_llama_server(&cfg),
                check_adlx_gpu_tune(&cfg),
                check_python_312(),
                check_ollama(),
                check_comfyui(&cfg),
                check_whisper_stt(&cfg),
                check_kicad_pcb(&cfg),
                check_cad_server(&cfg),
                check_sleep_mode(&cfg),
            ];
            let ts = chrono::Local::now().format("%H:%M:%S").to_string();
            let _ = tx.send((comps, ts));
            egui_ctx.request_repaint();
        });
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        self.poll_recheck();
        if !self.checked_once {
            let cfg = ctx.cfg.read().clone();
            self.start_recheck(cfg, ui.ctx().clone());
        }

        let pal = ctx.pal;
        let ready_n = self
            .components
            .iter()
            .filter(|c| c.status == CheckStatus::Ready)
            .count();
        let partial_n = self
            .components
            .iter()
            .filter(|c| c.status == CheckStatus::Partial)
            .count();
        let missing_n = self
            .components
            .iter()
            .filter(|c| c.status == CheckStatus::Missing)
            .count();

        let mut trigger_recheck = false;

        let panel_avail_w = (ui.available_width() - 48.0).clamp(260.0, 1060.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(Margin::symmetric(24, 22))
                    .show(ui, |ui| {
                        ui.set_width(panel_avail_w);
                        ui.set_max_width(panel_avail_w);

                        // ── Header ──────────────────────────────────────────────────
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("ENVIRONMENT · COMPONENT READINESS")
                                        .monospace()
                                        .size(10.5)
                                        .color(pal.accent),
                                );
                                ui.add_space(2.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new("Setup")
                                            .size(24.0)
                                            .strong()
                                            .color(pal.fg),
                                    );
                                    ui.add_space(8.0);
                                    summary_pill(
                                        ui,
                                        &format!("{ready_n} Ready"),
                                        pal.success,
                                        pal.surface,
                                    );
                                    if partial_n > 0 {
                                        summary_pill(
                                            ui,
                                            &format!("{partial_n} Partial"),
                                            pal.amber,
                                            pal.surface,
                                        );
                                    }
                                    if missing_n > 0 {
                                        summary_pill(
                                            ui,
                                            &format!("{missing_n} Missing"),
                                            pal.dim,
                                            pal.surface,
                                        );
                                    }
                                });
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(
                                        "JAC installs light. Check local runtimes, model packs, and hardware toolchains on disk.",
                                    )
                                    .size(13.0)
                                    .color(pal.dim),
                                );
                            });

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let btn_lbl = if self.checking {
                                        "Checking…"
                                    } else {
                                        "↻ Re-check all"
                                    };
                                    if ui
                                        .add_enabled(
                                            !self.checking,
                                            egui::Button::new(
                                                RichText::new(btn_lbl)
                                                    .size(12.0)
                                                    .strong()
                                                    .color(pal.fg),
                                            )
                                            .fill(pal.surface)
                                            .stroke(Stroke::new(1.0, pal.border))
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        trigger_recheck = true;
                                    }

                                    if self.checking {
                                        ui.spinner();
                                    } else if let Some(ts) = &self.last_checked {
                                        ui.label(
                                            RichText::new(format!("Checked {ts}"))
                                                .monospace()
                                                .size(10.5)
                                                .color(pal.dim),
                                        );
                                    }
                                },
                            );
                        });

                        ui.add_space(20.0);

                        // ── Responsive Readiness Card Grid ──────────────────────────
                        let avail_w = panel_avail_w;
                        let gap = 14.0f32;
                        let cols = ((avail_w + gap) / 315.0).floor().clamp(1.0, 3.0) as usize;
                        let card_w =
                            ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(240.0);

                        if self.components.is_empty() && self.checking {
                            egui::Frame::NONE
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(CornerRadius::same(12))
                                .inner_margin(Margin::symmetric(18, 20))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label(
                                            RichText::new("Scanning local runtimes, model packs, and hardware toolchains…")
                                                .size(13.0)
                                                .color(pal.dim),
                                        );
                                    });
                                });
                        }

                        for row in self.components.chunks(cols) {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for comp in row {
                                    let (badge_col, border_tint) = match comp.status {
                                        CheckStatus::Ready => {
                                            (pal.success, pal.success.gamma_multiply(0.30))
                                        }
                                        CheckStatus::Partial => {
                                            (pal.amber, pal.amber.gamma_multiply(0.35))
                                        }
                                        CheckStatus::Missing => (pal.dim, pal.border),
                                    };

                                    ui.allocate_ui_with_layout(
                                        Vec2::new(card_w, 0.0),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                        egui::Frame::NONE
                                            .fill(pal.surface)
                                            .stroke(Stroke::new(
                                                1.0,
                                                border_tint.lerp_to_gamma(pal.border, 0.45),
                                            ))
                                            .corner_radius(CornerRadius::same(12))
                                            .inner_margin(Margin::symmetric(15, 13))
                                            .show(ui, |ui| {
                                                let inner_card_w = (card_w - 30.0).max(200.0);
                                                ui.set_width(inner_card_w);
                                                ui.set_max_width(inner_card_w);

                                                // Top: component name + status badge
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(comp.name)
                                                            .size(14.5)
                                                            .strong()
                                                            .color(pal.fg),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            summary_pill(
                                                                ui,
                                                                comp.status.label(),
                                                                badge_col,
                                                                pal.surface,
                                                            );
                                                        },
                                                    );
                                                });

                                                ui.add_space(2.0);
                                                ui.label(
                                                    RichText::new(comp.feature.to_uppercase())
                                                        .monospace()
                                                        .size(9.5)
                                                        .color(pal.dim),
                                                );

                                                ui.add_space(6.0);
                                                ui.label(
                                                    RichText::new(comp.desc)
                                                        .size(12.2)
                                                        .color(pal.fg.gamma_multiply(0.86)),
                                                );

                                                ui.add_space(8.0);
                                                ui.horizontal(|ui| {
                                                    let max_detail_chars = ((inner_card_w - 64.0) / 6.6).clamp(18.0, 46.0) as usize;
                                                    let short = truncate_middle(&comp.detail, max_detail_chars);
                                                    ui.label(
                                                        RichText::new(short)
                                                            .monospace()
                                                            .size(10.5)
                                                            .color(pal.dim),
                                                    )
                                                    .on_hover_text(&comp.detail);

                                                    if !comp.size_hint.is_empty() {
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.label(
                                                                    RichText::new(&comp.size_hint)
                                                                        .monospace()
                                                                        .size(10.5)
                                                                        .color(pal.dim),
                                                                );
                                                            },
                                                        );
                                                    }
                                                });

                                                ui.add_space(10.0);
                                                ui.horizontal(|ui| {
                                                    let seed_btn = egui::Button::new(
                                                        RichText::new("Set me up ↗")
                                                            .size(11.5)
                                                            .strong()
                                                            .color(
                                                                if comp.status == CheckStatus::Ready
                                                                {
                                                                    pal.fg
                                                                } else {
                                                                    Color32::WHITE
                                                                },
                                                            ),
                                                    )
                                                    .fill(if comp.status == CheckStatus::Ready {
                                                        pal.tool_bg
                                                    } else {
                                                        pal.accent
                                                    })
                                                    .stroke(if comp.status == CheckStatus::Ready {
                                                        Stroke::new(1.0, pal.border)
                                                    } else {
                                                        Stroke::NONE
                                                    })
                                                    .corner_radius(CornerRadius::same(7));

                                                    if ui
                                                        .add(seed_btn)
                                                        .on_hover_text(
                                                            "Ask JAC Chat to inspect, install, and verify this component",
                                                        )
                                                        .clicked()
                                                    {
                                                        ctx.seed_chat = Some(format!(
                                                            "Help me set up {} in JAC. Current check status: {} ({}). First verify what is missing or misconfigured, then install or configure what is needed and confirm it works.",
                                                            comp.name,
                                                            comp.status.label(),
                                                            comp.detail
                                                        ));
                                                    }

                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new("Re-check")
                                                                    .size(11.5)
                                                                    .color(pal.dim),
                                                            )
                                                            .fill(Color32::TRANSPARENT)
                                                            .stroke(Stroke::new(1.0, pal.border))
                                                            .corner_radius(CornerRadius::same(7)),
                                                        )
                                                        .clicked()
                                                    {
                                                        trigger_recheck = true;
                                                    }
                                                });
                                            });
                                    });
                                }
                            });
                            ui.add_space(gap);
                        }
                    });
            });

        if trigger_recheck {
            let cfg = ctx.cfg.read().clone();
            self.start_recheck(cfg, ui.ctx().clone());
        }
    }
}

fn summary_pill(ui: &mut Ui, text: &str, color: Color32, surface: Color32) {
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.13).lerp_to_gamma(surface, 0.45))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(format!("● {}", text.to_uppercase()))
                    .monospace()
                    .size(9.5)
                    .color(color),
            );
        });
}

fn truncate_middle(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars || max_chars < 8 {
        return s.to_string();
    }
    let head = max_chars / 2 - 2;
    let tail = max_chars - head - 1;
    let a: String = chars[..head].iter().collect();
    let b: String = chars[chars.len() - tail..].iter().collect();
    format!("{a}…{b}")
}

fn format_size_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else if bytes >= 1_000_000 {
        format!("{:.0} MB", bytes as f64 / 1e6)
    } else if bytes > 0 {
        format!("{} KB", (bytes + 1023) / 1024)
    } else {
        String::new()
    }
}

fn format_bytes_gb(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(m) => format_size_bytes(m.len()),
        _ => String::new(),
    }
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .or_else(|| jac_home_dir().parent().map(Path::to_path_buf))
}

fn find_in_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(exe_name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Cross-platform executable lookup (handles `.exe` on Windows and common Homebrew/system dirs on macOS/Linux).
fn find_exe(base_name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let with_ext = if base_name.to_ascii_lowercase().ends_with(".exe") {
            base_name.to_string()
        } else {
            format!("{base_name}.exe")
        };
        find_in_path(&with_ext).or_else(|| find_in_path(base_name))
    }
    #[cfg(not(windows))]
    {
        if let Some(p) = find_in_path(base_name) {
            return Some(p);
        }
        for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            let cand = Path::new(dir).join(base_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
        None
    }
}

fn check_tcp_open(addr: &str) -> bool {
    let normalized = addr.replace("localhost:", "127.0.0.1:");
    if let Ok(sock) = normalized.parse::<SocketAddr>() {
        TcpStream::connect_timeout(&sock, Duration::from_millis(60)).is_ok()
    } else {
        false
    }
}

fn jac_repo_server_dir() -> Option<PathBuf> {
    let mut cands = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(6) {
            cands.push(anc.join("server"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors().take(5) {
            cands.push(anc.join("server"));
        }
    }
    cands.push(PathBuf::from(
        r"C:\Users\Black Mamba\Desktop\Projects\AI Infrastructure\model Bridge\jac\server",
    ));
    cands.into_iter().find(|p| p.is_dir())
}

// ── Individual Real-Disk Readiness Checks ───────────────────────────────────

fn check_strata_engine(cfg: &JacConfig) -> ComponentCheck {
    #[cfg(target_os = "linux")]
    {
        let rocm_llama = Path::new("/vault/build/llama.cpp-glimmer15/build-rocm714/bin/llama-server");
        if rocm_llama.is_file() {
            return ComponentCheck {
                name: "ROCm W4A8 Engine",
                feature: "Local Runtime",
                desc: "Bare-metal RDNA3 (gfx1100) llama-server with W4A8 NT+U8 + fused DFlash-2.",
                status: CheckStatus::Ready,
                detail: rocm_llama.display().to_string(),
                size_hint: format_bytes_gb(rocm_llama),
            };
        }
    }
    let engine = PathBuf::from(cfg.strata_engine_path.trim());
    let tok_dir = if !cfg.strata_tokenizer_dir.trim().is_empty() {
        PathBuf::from(cfg.strata_tokenizer_dir.trim())
    } else {
        engine
            .parent()
            .map(|p| p.join("hf-tokenizer"))
            .unwrap_or_else(|| PathBuf::from("hf-tokenizer"))
    };
    let tok_file = tok_dir.join("tokenizer.json");

    let (status, detail, size_hint) = if engine.is_file() && tok_file.is_file() {
        (
            CheckStatus::Ready,
            engine.display().to_string(),
            format_bytes_gb(&engine),
        )
    } else if engine.is_file() {
        (
            CheckStatus::Partial,
            format!("Engine found; missing {}", tok_file.display()),
            format_bytes_gb(&engine),
        )
    } else {
        (
            CheckStatus::Missing,
            format!("Not found: {}", engine.display()),
            String::new(),
        )
    };

    ComponentCheck {
        name: "Strata engine",
        feature: "Local Runtime",
        desc: "Native Vulkan/ROCm Strata inference binary + HuggingFace tokenizer.",
        status,
        detail,
        size_hint,
    }
}

fn check_qwen4_strata_q4lite(cfg: &JacConfig) -> ComponentCheck {
    let specs = discover_strata_http_configs(cfg);
    let (status, detail, size_hint) = if let Some(first) = specs.first() {
        let live = check_tcp_open(&format!("127.0.0.1:{}", first.port));
        let suffix = if live {
            format!(" · live on :{}", first.port)
        } else {
            String::new()
        };
        let detail = if specs.len() == 1 {
            format!("{}{}", first.config_path.display(), suffix)
        } else {
            format!("{} configs ({}){}", specs.len(), first.label, suffix)
        };
        (
            CheckStatus::Ready,
            detail,
            format_size_bytes(first.size_bytes),
        )
    } else if Path::new("E:/models/qwen4-35b-a3b/strata-q4lite").is_dir() {
        (
            CheckStatus::Partial,
            "E:/models/qwen4-35b-a3b/strata-q4lite exists, no valid strata-*.json found".into(),
            String::new(),
        )
    } else {
        (
            CheckStatus::Missing,
            "No strata-*.json configs found in E:/models/*/strata-q4lite or extra dirs".into(),
            String::new(),
        )
    };

    ComponentCheck {
        name: "Qwen4 strata-q4lite",
        feature: "Local MoE LLM",
        desc: "Qwen4 35B-A3B Strata q4_lite HTTP runtime configs (Plato / Stock).",
        status,
        detail,
        size_hint,
    }
}

fn check_llama_server(cfg: &JacConfig) -> ComponentCheck {
    let bin_name = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    let bin = [
        PathBuf::from("/vault/build/llama.cpp-glimmer15/build-rocm714/bin").join(bin_name),
        jac_home_dir().join("bin").join(bin_name),
        PathBuf::from("/opt/homebrew/bin").join(bin_name),
        PathBuf::from("/usr/local/bin").join(bin_name),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .or_else(|| find_exe("llama-server"));

    let ggufs = discover_local_gguf_models(cfg);
    let running = check_tcp_open("127.0.0.1:18882");
    let first_size = ggufs
        .first()
        .map(|g| format_size_bytes(g.size_bytes))
        .unwrap_or_default();

    let (status, detail, size_hint) = match (bin, ggufs.len(), running) {
        (Some(b), n @ 1.., true) => (
            CheckStatus::Ready,
            format!("Live on :18882 · {n} GGUF(s) ({})", b.display()),
            first_size,
        ),
        (Some(b), n @ 1.., false) => (
            CheckStatus::Ready,
            format!("{n} GGUF(s) ready · {}", b.display()),
            first_size,
        ),
        (Some(b), 0, _) => (
            CheckStatus::Partial,
            format!("Binary ready ({}); no .gguf models in ~/.jac/models", b.display()),
            format_bytes_gb(&b),
        ),
        (None, n, true) => (
            CheckStatus::Ready,
            format!("Listening on 127.0.0.1:18882 · {n} GGUF(s)"),
            first_size,
        ),
        (None, n @ 1.., false) => (
            CheckStatus::Partial,
            format!("{n} .gguf model(s) found; llama-server binary missing"),
            first_size,
        ),
        (None, 0, false) => (
            CheckStatus::Missing,
            "llama-server not found in PATH / ~/.jac/bin & no .gguf models".into(),
            String::new(),
        ),
    };

    ComponentCheck {
        name: "llama-server (GGUF)",
        feature: "Metal / Vulkan GGUF",
        desc: "Local llama.cpp HTTP server for .gguf models and sibling mmproj vision.",
        status,
        detail,
        size_hint,
    }
}

fn check_inkling_sq15(cfg: &JacConfig) -> ComponentCheck {
    #[cfg(target_os = "linux")]
    {
        let glimmer_pack = Path::new("/vault/models/muse-glimmer-1.5/gguf/Muse-Glimmer-1.5-30B-Plato-v2-Heretic-INT4-Q4_K.gguf");
        let dflash_v3 = Path::new("/vault/models/muse-glimmer-1.5/gguf/dflash-Muse-Glimmer-1.5-30B-Plato-v3-Q4_K.gguf");
        if glimmer_pack.is_file() {
            let detail = if dflash_v3.is_file() {
                "Plato-v2-Heretic + Plato-v3 DFlash-2 (NVMe hot)".to_string()
            } else {
                glimmer_pack.display().to_string()
            };
            return ComponentCheck {
                name: "Glimmer-1.5 Plato v2",
                feature: "Local LLM",
                desc: "30B Native-INT4 trunk + Plato-v3 STE-KL DFlash-2 speculative drafter.",
                status: CheckStatus::Ready,
                detail,
                size_hint: format_bytes_gb(glimmer_pack),
            };
        }
    }
    let pack = PathBuf::from(cfg.strata_model_path.trim());
    let (status, detail, size_hint) = if pack.is_file() {
        (
            CheckStatus::Ready,
            pack.display().to_string(),
            format_bytes_gb(&pack),
        )
    } else if let Some(parent) = pack.parent() {
        let alt = std::fs::read_dir(parent)
            .ok()
            .and_then(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .find(|p| p.extension().and_then(|s| s.to_str()) == Some("strata"))
            });
        if let Some(other) = alt {
            (
                CheckStatus::Partial,
                format!("Configured pack missing; found {}", other.display()),
                format_bytes_gb(&other),
            )
        } else {
            (
                CheckStatus::Missing,
                format!("Not found: {}", pack.display()),
                String::new(),
            )
        }
    } else {
        (
            CheckStatus::Missing,
            "strata_model_path not configured".into(),
            String::new(),
        )
    };

    ComponentCheck {
        name: "Inkling SQ-15 pack",
        feature: "Local LLM",
        desc: "Inkling-2-Mini SQ-15 quantized Strata weight pack for fast local reasoning.",
        status,
        detail,
        size_hint,
    }
}

fn check_inkling_vision(cfg: &JacConfig) -> ComponentCheck {
    #[cfg(target_os = "linux")]
    {
        let mmproj = Path::new("/vault/models/muse-glimmer-1.5/gguf/mmproj-Muse-Glimmer-1.5-30B-INT4.gguf");
        if mmproj.is_file() {
            return ComponentCheck {
                name: "ViT-G/14 Vision",
                feature: "Multimodal",
                desc: "ViT-G/14 perception projector for screenshot, datasheet, and OCR vision.",
                status: CheckStatus::Ready,
                detail: mmproj.display().to_string(),
                size_hint: format_bytes_gb(mmproj),
            };
        }
    }
    let vision = if !cfg.strata_vision_path.trim().is_empty() {
        PathBuf::from(cfg.strata_vision_path.trim())
    } else {
        Path::new(cfg.strata_model_path.trim())
            .parent()
            .map(|p| p.join("Inkling-2-Mini-Vision.strata"))
            .unwrap_or_else(|| PathBuf::from("E:/models/inkling-2-mini/Inkling-2-Mini-Vision.strata"))
    };

    let (status, detail, size_hint) = if vision.is_file() {
        (
            CheckStatus::Ready,
            vision.display().to_string(),
            format_bytes_gb(&vision),
        )
    } else {
        (
            CheckStatus::Missing,
            format!("Not found: {}", vision.display()),
            String::new(),
        )
    };

    ComponentCheck {
        name: "Inkling Vision shard",
        feature: "Multimodal",
        desc: "Vision projector shard for screenshot, diagram, and image understanding.",
        status,
        detail,
        size_hint,
    }
}

fn check_adlx_gpu_tune(cfg: &JacConfig) -> ComponentCheck {
    #[cfg(target_os = "linux")]
    {
        if let Ok(rd) = std::fs::read_dir("/sys/class/drm") {
            for ent in rd.flatten() {
                let tot_p = ent.path().join("device").join("mem_info_vram_total");
                if let Ok(raw) = std::fs::read_to_string(&tot_p) {
                    if let Ok(bytes) = raw.trim().parse::<u64>() {
                        if bytes > 8 * (1024 * 1024 * 1024) {
                            return ComponentCheck {
                                name: "AMDGPU ROCm (gfx1100)",
                                feature: "AMD RX 7900 XTX",
                                desc: "Direct Linux amdgpu drm/sysfs VRAM telemetry & ROCm 7.14 execution.",
                                status: CheckStatus::Ready,
                                detail: tot_p.parent().unwrap_or(Path::new("/sys/class/drm")).display().to_string(),
                                size_hint: format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0)),
                            };
                        }
                    }
                }
            }
        }
    }
    let configured = cfg.gpu_tune_exe.trim();
    if !configured.is_empty() && Path::new(configured).is_file() {
        return ComponentCheck {
            name: "ADLX GPU tune",
            feature: "AMD RX 7900 XTX",
            desc: "Silent ADLX clock/power/fan tuning utility for peak local token throughput.",
            status: CheckStatus::Ready,
            detail: configured.to_string(),
            size_hint: format_bytes_gb(Path::new(configured)),
        };
    }

    let fallbacks = [
        PathBuf::from("E:/SpeedTest-Inkling/adlx-tune.exe"),
        PathBuf::from("E:/SpeedTest-Inkling/gpu_tune.exe"),
        jac_home_dir().join("adlx-tune.exe"),
    ];
    if let Some(found) = fallbacks.into_iter().find(|p| p.is_file()) {
        return ComponentCheck {
            name: "ADLX GPU tune",
            feature: "AMD RX 7900 XTX",
            desc: "Silent ADLX clock/power/fan tuning utility for peak local token throughput.",
            status: CheckStatus::Partial,
            detail: format!("Found unconfigured: {}", found.display()),
            size_hint: format_bytes_gb(&found),
        };
    }

    ComponentCheck {
        name: "ADLX GPU tune",
        feature: "AMD RX 7900 XTX",
        desc: "Silent ADLX clock/power/fan tuning utility for peak local token throughput.",
        status: CheckStatus::Missing,
        detail: if configured.is_empty() {
            "gpu_tune_exe not configured".into()
        } else {
            format!("Missing: {configured}")
        },
        size_hint: String::new(),
    }
}

fn check_python_312() -> ComponentCheck {
    let mut py312_cands: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            py312_cands.push(
                PathBuf::from(local_app)
                    .join("Programs")
                    .join("Python")
                    .join("Python312")
                    .join("python.exe"),
            );
        }
        py312_cands.push(PathBuf::from("C:/Python312/python.exe"));
        py312_cands.push(PathBuf::from("C:/Program Files/Python312/python.exe"));
    }
    #[cfg(not(windows))]
    {
        py312_cands.push(PathBuf::from("/opt/homebrew/bin/python3.12"));
        py312_cands.push(PathBuf::from("/usr/local/bin/python3.12"));
        py312_cands.push(PathBuf::from(
            "/Library/Frameworks/Python.framework/Versions/3.12/bin/python3.12",
        ));
        if let Some(p) = find_exe("python3.12") {
            py312_cands.push(p);
        }
    }

    if let Some(p) = py312_cands.into_iter().find(|p| p.is_file()) {
        return ComponentCheck {
            name: "Python 3.12",
            feature: "Scripting & Tooling",
            desc: "Python 3.12 runtime powering CAD, PCB, Zeldovich, and bridge utilities.",
            status: CheckStatus::Ready,
            detail: p.display().to_string(),
            size_hint: String::new(),
        };
    }

    let fallback = find_exe("python3")
        .or_else(|| find_exe("python"))
        .or_else(|| find_exe("py"));
    if let Some(p) = fallback {
        let s = p.to_string_lossy();
        let is_ready = cfg!(target_os = "linux") || s.contains("312") || s.contains("3.12") || s.contains("3.13") || s.contains("3.14");
        return ComponentCheck {
            name: if cfg!(target_os = "linux") { "Python 3 Runtime" } else { "Python 3.12" },
            feature: "Scripting & Tooling",
            desc: "Python 3 runtime powering CAD, PCB, Zeldovich, and MCP utilities.",
            status: if is_ready {
                CheckStatus::Ready
            } else {
                CheckStatus::Partial
            },
            detail: p.display().to_string(),
            size_hint: String::new(),
        };
    }

    ComponentCheck {
        name: "Python 3.12",
        feature: "Scripting & Tooling",
        desc: "Python 3.12 runtime powering CAD, PCB, Zeldovich, and bridge utilities.",
        status: CheckStatus::Missing,
        detail: "Python (3.12 / python3) not found in standard paths or PATH".into(),
        size_hint: String::new(),
    }
}

fn check_ollama() -> ComponentCheck {
    let mut bin_cands: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            bin_cands.push(
                PathBuf::from(local_app)
                    .join("Programs")
                    .join("Ollama")
                    .join("ollama.exe"),
            );
        }
        bin_cands.push(PathBuf::from("C:/Program Files/Ollama/ollama.exe"));
    }
    #[cfg(not(windows))]
    {
        bin_cands.push(PathBuf::from("/opt/homebrew/bin/ollama"));
        bin_cands.push(PathBuf::from("/usr/local/bin/ollama"));
        bin_cands.push(PathBuf::from(
            "/Applications/Ollama.app/Contents/Resources/ollama",
        ));
    }
    let bin = bin_cands
        .into_iter()
        .find(|p| p.is_file())
        .or_else(|| find_exe("ollama"));

    let running = check_tcp_open("127.0.0.1:11434");
    let models_dir = user_home_dir()
        .map(|h| h.join(".ollama").join("models"))
        .filter(|p| p.is_dir());

    let (status, detail) = match (bin, running, models_dir) {
        (Some(b), true, _) => (
            CheckStatus::Ready,
            format!("Running on 127.0.0.1:11434 ({})", b.display()),
        ),
        (Some(b), false, Some(_)) => (
            CheckStatus::Partial,
            format!("Installed ({}); daemon not listening on :11434", b.display()),
        ),
        (Some(b), false, None) => (
            CheckStatus::Partial,
            format!("Installed ({}); no models downloaded yet", b.display()),
        ),
        (None, true, _) => (
            CheckStatus::Ready,
            "Listening on 127.0.0.1:11434".into(),
        ),
        (None, false, _) => (
            CheckStatus::Missing,
            "ollama not found & :11434 closed".into(),
        ),
    };

    ComponentCheck {
        name: "Ollama",
        feature: "Local Model Server",
        desc: "Local OpenAI-compatible GGUF model daemon at http://127.0.0.1:11434.",
        status,
        detail,
        size_hint: String::new(),
    }
}

fn check_comfyui(cfg: &JacConfig) -> ComponentCheck {
    let mut dirs_to_check = vec![
        PathBuf::from("E:/ComfyUI-ROCm"),
        PathBuf::from("E:/ComfyUI"),
        PathBuf::from("E:/ComfyUI_windows_portable/ComfyUI"),
        PathBuf::from("C:/ComfyUI"),
        PathBuf::from("C:/ComfyUI_windows_portable/ComfyUI"),
    ];
    if let Some(home) = user_home_dir() {
        dirs_to_check.push(home.join("ComfyUI"));
    }

    let found_dir = dirs_to_check
        .into_iter()
        .find(|d| d.join("main.py").is_file());

    let host_port = cfg
        .comfy_url
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or("127.0.0.1:8188");
    let reachable = check_tcp_open(host_port);

    let (status, detail) = match (found_dir, reachable) {
        (Some(d), true) => (
            CheckStatus::Ready,
            format!("Running at {} ({})", cfg.comfy_url, d.display()),
        ),
        (None, true) => (
            CheckStatus::Ready,
            format!("Reachable at {}", cfg.comfy_url),
        ),
        (Some(d), false) => (
            CheckStatus::Partial,
            format!("Installed at {} (not running)", d.display()),
        ),
        (None, false) => (
            CheckStatus::Missing,
            format!("Not found on disk & {} unreachable", cfg.comfy_url),
        ),
    };

    ComponentCheck {
        name: "ComfyUI",
        feature: "Image & 3D Gen",
        desc: "Node-based diffusion backend with automatic Strata VRAM handoff.",
        status,
        detail,
        size_hint: String::new(),
    }
}

fn check_whisper_stt(cfg: &JacConfig) -> ComponentCheck {
    let stt_dir = jac_home_dir().join("stt");
    let exe_path = if !cfg.stt_exe.trim().is_empty() && Path::new(cfg.stt_exe.trim()).is_file() {
        Some(PathBuf::from(cfg.stt_exe.trim()))
    } else {
        let local_names: &[&str] = if cfg!(windows) {
            &["whisper-cli.exe", "main.exe", "whisper.exe"]
        } else {
            &["whisper-cli", "main", "whisper"]
        };
        local_names
            .iter()
            .map(|n| stt_dir.join(n))
            .find(|p| p.is_file())
            .or_else(|| find_exe("whisper-cli"))
            .or_else(|| find_exe("whisper"))
    };

    let model_path =
        if !cfg.stt_model.trim().is_empty() && Path::new(cfg.stt_model.trim()).is_file() {
            Some(PathBuf::from(cfg.stt_model.trim()))
        } else {
            std::fs::read_dir(&stt_dir).ok().and_then(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .find(|p| p.extension().and_then(|s| s.to_str()) == Some("bin"))
            })
        };

    let (status, detail, size_hint) = match (exe_path, model_path) {
        (Some(e), Some(m)) => (
            CheckStatus::Ready,
            format!("{} + {}", e.display(), m.file_name().and_then(|s| s.to_str()).unwrap_or("")),
            format_bytes_gb(&m),
        ),
        (Some(e), None) => (
            CheckStatus::Partial,
            format!("Binary found ({}); Whisper .bin model missing", e.display()),
            String::new(),
        ),
        (None, Some(m)) => (
            CheckStatus::Partial,
            format!("Model found ({}); whisper-cli missing", m.display()),
            format_bytes_gb(&m),
        ),
        (None, None) => (
            CheckStatus::Missing,
            format!("Not configured (checked {})", stt_dir.display()),
            String::new(),
        ),
    };

    ComponentCheck {
        name: "Whisper STT",
        feature: "Voice Dictation",
        desc: "Local whisper.cpp speech-to-text binary and ggml model for voice input.",
        status,
        detail,
        size_hint,
    }
}

fn check_kicad_pcb(cfg: &JacConfig) -> ComponentCheck {
    let kicad_cli = find_exe("kicad-cli").or_else(|| {
        #[cfg(windows)]
        {
            let base = Path::new("C:/Program Files/KiCad");
            std::fs::read_dir(base).ok().and_then(|rd| {
                rd.flatten()
                    .map(|e| e.path().join("bin").join("kicad-cli.exe"))
                    .find(|p| p.is_file())
            })
        }
        #[cfg(not(windows))]
        {
            let mac = PathBuf::from("/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli");
            if mac.is_file() {
                Some(mac)
            } else {
                None
            }
        }
    });

    let pcb_script = jac_repo_server_dir()
        .map(|d| d.join("pcb_tools.py"))
        .filter(|p| p.is_file());

    let mcp_has_pcb = cfg.mcp_servers.keys().any(|k| {
        let l = k.to_lowercase();
        l.contains("pcb") || l.contains("kicad")
    });

    let (status, detail) = match (kicad_cli, pcb_script, mcp_has_pcb) {
        (Some(k), Some(_), _) | (Some(k), _, true) => (
            CheckStatus::Ready,
            format!("KiCad + PCB tools ready ({})", k.display()),
        ),
        (Some(k), None, false) => (
            CheckStatus::Partial,
            format!("KiCad installed ({}); PCB server script not found", k.display()),
        ),
        (None, Some(s), _) => (
            CheckStatus::Partial,
            format!("PCB server found ({}); KiCad CLI not found", s.display()),
        ),
        (None, None, true) => (
            CheckStatus::Partial,
            "PCB MCP configured; kicad-cli not found".into(),
        ),
        (None, None, false) => (
            CheckStatus::Missing,
            "KiCad & PCB server not found".into(),
        ),
    };

    ComponentCheck {
        name: "KiCad / PCB server",
        feature: "Hardware EDA",
        desc: "KiCad CLI + JAC PCB footprint placement, routing, and Gerber export server.",
        status,
        detail,
        size_hint: String::new(),
    }
}

fn check_cad_server(cfg: &JacConfig) -> ComponentCheck {
    let sculta_cli = jac_home_dir()
        .join("bin")
        .join(if cfg!(windows) { "sculta.exe" } else { "sculta" });
    let sculta_mcp = jac_home_dir()
        .join("bin")
        .join(if cfg!(windows) { "sculta-mcp.exe" } else { "sculta-mcp" });
    let has_sculta_cli = sculta_cli.is_file() || find_exe("sculta").is_some();
    let has_sculta_mcp = sculta_mcp.is_file() || find_exe("sculta-mcp").is_some();
    let mcp_has_sculta = cfg
        .mcp_servers
        .iter()
        .any(|(k, v)| !v.disabled && (k.to_lowercase().contains("sculta") || k.to_lowercase().contains("cad")));

    if has_sculta_cli && has_sculta_mcp && mcp_has_sculta {
        let bin_ref = if sculta_cli.is_file() {
            sculta_cli
        } else {
            find_exe("sculta").unwrap_or(sculta_mcp)
        };
        return ComponentCheck {
            name: "Sculta 3D Engine",
            feature: "Parametric B-Rep · MCP",
            desc: "Pure-Rust watertight B-Rep CAD kernel, STEP/3MF/GLB exporter, and sculta-mcp server.",
            status: CheckStatus::Ready,
            detail: format!("sculta + sculta-mcp ready ({})", bin_ref.display()),
            size_hint: format_bytes_gb(&bin_ref),
        };
    } else if has_sculta_cli || has_sculta_mcp {
        return ComponentCheck {
            name: "Sculta 3D Engine",
            feature: "Parametric B-Rep · MCP",
            desc: "Pure-Rust watertight B-Rep CAD kernel, STEP/3MF/GLB exporter, and sculta-mcp server.",
            status: CheckStatus::Partial,
            detail: "Sculta binary found; enable `sculta` in mcpServers (~/.jac/config.json)".into(),
            size_hint: String::new(),
        };
    }

    let server_dir = jac_repo_server_dir();
    let cad_script = server_dir
        .as_ref()
        .map(|d| d.join("cad_tools.py"))
        .filter(|p| p.is_file());
    let gen3d_script = server_dir
        .as_ref()
        .map(|d| d.join("gen3d_server.py"))
        .filter(|p| p.is_file());

    let mcp_has_cad = cfg
        .mcp_servers
        .keys()
        .any(|k| k.to_lowercase().contains("cad"));

    let (status, detail) = match (cad_script, gen3d_script, mcp_has_cad) {
        (Some(c), Some(_), _) => (
            CheckStatus::Ready,
            format!("CAD + Gen3D servers ready ({})", c.display()),
        ),
        (Some(c), None, true) => (
            CheckStatus::Ready,
            format!("CAD server + MCP ready ({})", c.display()),
        ),
        (Some(c), None, false) => (
            CheckStatus::Partial,
            format!("cad_tools.py found ({}); gen3d_server.py missing", c.display()),
        ),
        (None, Some(g), _) => (
            CheckStatus::Partial,
            format!("gen3d_server.py found ({}); cad_tools.py missing", g.display()),
        ),
        (None, None, true) => (
            CheckStatus::Partial,
            "CAD MCP registered; local cad_tools.py not found".into(),
        ),
        (None, None, false) => (
            CheckStatus::Missing,
            "Install sculta / sculta-mcp into ~/.jac/bin/".into(),
        ),
    };

    ComponentCheck {
        name: "Sculta 3D / CAD",
        feature: "Parametric 3D",
        desc: "Pure-Rust Sculta B-Rep CAD kernel & STEP/3MF/GLB/STL mesh server.",
        status,
        detail,
        size_hint: String::new(),
    }
}

fn check_sleep_mode(cfg: &JacConfig) -> ComponentCheck {
    let st = jac_core::sleep::inspect_sleep_status(cfg);
    let n_donors = st.donors.len();
    let n_adapters = st.gguf_adapters.len();
    let total_bytes: u64 = st
        .gguf_adapters
        .iter()
        .map(|a| a.size_bytes)
        .sum::<u64>()
        + st.donors.iter().map(|d| d.size_bytes).sum::<u64>();
    let size_hint = if total_bytes > 0 {
        format_size_bytes(total_bytes)
    } else {
        String::new()
    };

    let (status, detail) = if st.cli_ready && n_donors > 0 && n_adapters > 0 {
        let mount_tag = if cfg.sleep.enabled { "hot-bank ON" } else { "standby" };
        let tmr_tag = if st.timer_enabled { " · 3AM timer" } else { "" };
        (
            CheckStatus::Ready,
            format!(
                "{n_adapters} LoRA(s) ({mount_tag}) · {} proj · {} traces{tmr_tag}",
                st.projects.len(),
                st.verified_trace_count
            ),
        )
    } else if st.cli_ready && (n_donors > 0 || n_adapters > 0) {
        (
            CheckStatus::Partial,
            format!(
                "CLI ready · {n_donors} donor(s) · {n_adapters} GGUF LoRA(s) · {} traces",
                st.verified_trace_count
            ),
        )
    } else if st.cli_ready {
        (
            CheckStatus::Partial,
            format!(
                "jac-sleep ready; run `jac-sleep download-donor` ({} traces)",
                st.verified_trace_count
            ),
        )
    } else {
        (
            CheckStatus::Missing,
            format!("jac-sleep not found at {}", st.cli_path.display()),
        )
    };

    ComponentCheck {
        name: "Sleep Mode (Catalyzed LoRA)",
        feature: "Continual Learning",
        desc: "Overnight catalyzed LoRA consolidation + zero-requant `--lora-scaled` hot-mounting.",
        status,
        detail,
        size_hint,
    }
}
