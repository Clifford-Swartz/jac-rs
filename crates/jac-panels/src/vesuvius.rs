use crate::context::PanelContext;
use egui::{
    Align2, Color32, ColorImage, CornerRadius, FontId, Key, Margin, Painter, Pos2, Rect, RichText,
    Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};

const NUM_TRIALS: usize = 8;
const CAND_LABELS: [&str; 3] = ["Α", "Β", "Γ"];
const IMG_W: usize = 520;
const IMG_H: usize = 340;
const HALF_W: usize = IMG_W / 2;

#[derive(Debug, Clone)]
struct SeamTrial {
    index: usize,
    scroll_ref: &'static str,
    cue_note: &'static str,
    seed: u64,
    correct_idx: usize, // 0=A, 1=B, 2=G
    picked_idx: Option<usize>,
}

pub struct VesuviusPanel {
    trials: Vec<SeamTrial>,
    session_round: u64,
    current_trial: usize,
    active_cand: usize, // 0..3
    overlay_mode: bool,
    pan_offset: Vec2,
    finished: bool,
    // Cached textures for current trial: [cand 0..3] normal & [cand 0..3] overlay
    cached_trial_idx: Option<(u64, usize)>,
    tex_normal: [Option<TextureHandle>; 3],
    tex_overlay: [Option<TextureHandle>; 3],
}

impl Default for VesuviusPanel {
    fn default() -> Self {
        Self {
            trials: build_trials(0),
            session_round: 0,
            current_trial: 0,
            active_cand: 0,
            overlay_mode: false,
            pan_offset: Vec2::ZERO,
            finished: false,
            cached_trial_idx: None,
            tex_normal: [None, None, None],
            tex_overlay: [None, None, None],
        }
    }
}

fn build_trials(round: u64) -> Vec<SeamTrial> {
    let specs: [(&'static str, &'static str, u64, usize); NUM_TRIALS] = [
        ("PHerc. 1425 · Col. IV → V", "Horizontal recto fiber bundle and upper-line kappa cross-bar continue across seam.", 0xA1F3_4091, 1),
        ("PHerc. 332 · Fr. 12 → 13", "Mid-sheet carbonized crack trajectory and baseline row 4 align continuously.", 0xB82E_7721, 0),
        ("PHerc. 1005 · Col. IX → X", "Dense horizontal fiber striation at y=62% and sigma-omega ligature bridge the join.", 0xC449_118B, 2),
        ("PHerc. 1471 · Col. II → III", "Matched charcoal sheen gradient and continuous 7-line rhythmic interline spacing.", 0xD902_551E, 1),
        ("PHerc. 1672 · Col. VI → VII", "Upper margin lacuna contour and fine papyrus pith grain lock without phase jump.", 0xE317_8824, 2),
        ("PHerc. 1050 · Col. XI → XII", "Three consecutive ink stroke endings on the left edge resume cleanly on the head.", 0xF184_2309, 0),
        ("PHerc. 817 · Fr. 4 → 5", "Broad verso-bleed fiber band and tilted cursive cross-strokes preserve slope.", 0x7712_9C4D, 1),
        ("PHerc. 1427 · Col. XV → XVI", "Matched horizontal fiber cadence and continuous marginal gloss line across seam.", 0x5539_E6A2, 0),
    ];

    specs
        .iter()
        .enumerate()
        .map(|(index, &(scroll_ref, cue_note, base_seed, base_correct))| {
            let (seed, correct_idx) = if round == 0 {
                (base_seed, base_correct)
            } else {
                let mix = hash_u64(
                    round.wrapping_mul(0x9E37_79B9_7F4A_7C15)
                        ^ (index as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
                        ^ base_seed,
                );
                let new_correct = (base_correct + (mix as usize % 3)) % 3;
                (base_seed ^ mix, new_correct)
            };
            SeamTrial {
                index,
                scroll_ref,
                cue_note,
                seed,
                correct_idx,
                picked_idx: None,
            }
        })
        .collect()
}

/// Deterministic fast hash noise in [0.0, 1.0]
fn hash_u64(mut x: u64) -> u64 {
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    x ^= x >> 33;
    x
}

fn value_noise_2d(x: f32, y: f32, seed: u64) -> f32 {
    let xi = x.floor() as i64;
    let yi = y.floor() as i64;
    let xf = x - x.floor();
    let yf = y - y.floor();
    let u = xf * xf * (3.0 - 2.0 * xf);
    let v = yf * yf * (3.0 - 2.0 * yf);
    let h = |ix: i64, iy: i64| -> f32 {
        let k = (ix as u64).wrapping_mul(73856093) ^ (iy as u64).wrapping_mul(19349663) ^ seed;
        (hash_u64(k) & 0xFFFF) as f32 / 65535.0
    };
    let a = h(xi, yi);
    let b = h(xi + 1, yi);
    let c = h(xi, yi + 1);
    let d = h(xi + 1, yi + 1);
    let top = a + (b - a) * u;
    let bot = c + (d - c) * u;
    top + (bot - top) * v
}

/// Evaluates realistic Herculaneum carbonized papyrus background + carbon ink signal at (x, y)
/// Returns (papyrus_luma 0..1, ink_strength 0..1)
fn sample_scroll_field(x: f32, y: f32, seed: u64, line_phase: f32, fiber_phase: f32) -> (f32, f32) {
    // 1. Horizontal recto papyrus fibers (high-frequency + broad bundles)
    let f1 = (y * 0.42 + fiber_phase + value_noise_2d(x * 0.025, y * 0.08, seed) * 2.2).sin() * 0.5 + 0.5;
    let f2 = (y * 1.15 + fiber_phase * 1.7 + value_noise_2d(x * 0.04, y * 0.15, seed ^ 0x99).sin()).sin() * 0.5 + 0.5;
    let verso = value_noise_2d(x * 0.18, y * 0.03, seed ^ 0x3311);
    let charcoal = value_noise_2d(x * 0.014, y * 0.014, seed ^ 0x55AA);
    let micro = value_noise_2d(x * 0.35, y * 0.35, seed ^ 0x7711);

    // Subtle organic horizontal crack running across the sheet
    let crack_y = 110.0 + (seed % 120) as f32 + (x * 0.018 + fiber_phase).sin() * 14.0;
    let crack_dist = (y - crack_y).abs();
    let crack_dark = if crack_dist < 2.2 { (1.0 - crack_dist / 2.2) * 0.45 } else { 0.0 };

    let papyrus = (0.20 + charcoal * 0.18 + f1 * 0.14 + f2 * 0.07 + verso * 0.06 + micro * 0.05 - crack_dark).clamp(0.05, 0.85);

    // 2. Ancient Greek-style uncial ink rows crossing x seamlessly!
    let row_h = 34.0f32;
    let y_shifted = y + line_phase;
    let row_idx = (y_shifted / row_h).floor() as i64;
    let row_local = (y_shifted - row_idx as f32 * row_h) / row_h; // 0..1 inside line

    let mut ink = 0.0f32;
    if row_idx >= 1 && row_idx <= 8 && row_local > 0.16 && row_local < 0.84 {
        let glyph_w = 19.0f32;
        let col_idx = (x / glyph_w).floor() as i64;
        let gx = (x - col_idx as f32 * glyph_w) / glyph_w; // 0..1
        let gy = (row_local - 0.16) / 0.68; // 0..1 inside glyph box

        let gseed = hash_u64((row_idx as u64).wrapping_mul(1315423911) ^ (col_idx as u64).wrapping_mul(2654435761) ^ seed);
        let style = (gseed % 7) as u32;
        // Skip occasional word spaces
        if (gseed >> 8) % 9 != 0 {
            let mut d = 1.0f32;
            match style {
                0 => {
                    // Circle / Omicron / Theta-like ring
                    let r = ((gx - 0.5).powi(2) + (gy - 0.5).powi(2)).sqrt();
                    d = d.min((r - 0.34).abs());
                    if (gseed >> 4) & 1 == 1 {
                        d = d.min((gy - 0.5).abs().max((gx - 0.5).abs() - 0.32));
                    }
                }
                1 => {
                    // Pi / Eta-like verticals + crossbar
                    d = d.min((gx - 0.22).abs()).min((gx - 0.78).abs());
                    d = d.min((gy - 0.24).abs().max((gx - 0.5).abs() - 0.32));
                }
                2 => {
                    // Lambda / Alpha diagonal strokes
                    d = d.min(((gx - 0.5) * 1.45 + (gy - 0.12) * 0.72).abs());
                    d = d.min(((gx - 0.5) * 1.45 - (gy - 0.12) * 0.72).abs());
                    if (gseed >> 5) & 1 == 1 {
                        d = d.min((gy - 0.62).abs().max((gx - 0.5).abs() - 0.24));
                    }
                }
                3 => {
                    // Sigma / Epsilon curved + center bar
                    let r = ((gx - 0.55).powi(2) + (gy - 0.5).powi(2)).sqrt();
                    if gx < 0.78 {
                        d = d.min((r - 0.34).abs());
                    }
                    d = d.min((gy - 0.5).abs().max((gx - 0.45).abs() - 0.28));
                }
                4 => {
                    // Tau / Gamma / Iota
                    d = d.min((gx - 0.48).abs());
                    d = d.min((gy - 0.18).abs().max((gx - 0.48).abs() - 0.36));
                }
                5 => {
                    // Mu / Nu diagonal + verticals
                    d = d.min((gx - 0.2).abs()).min((gx - 0.8).abs());
                    d = d.min(((gx - 0.2) - (gy - 0.15) * 0.72).abs());
                }
                _ => {
                    // Horizontal ligature / Phi stroke crossing glyph boundaries!
                    d = d.min((gy - 0.48).abs());
                    d = d.min((gx - 0.5).abs().max((gy - 0.48).abs() - 0.36));
                }
            }
            // Add organic carbon-ink edge roughness
            let jitter = (value_noise_2d(x * 0.45, y * 0.45, seed ^ 0xBEEF) - 0.5) * 0.06;
            let stroke_w = 0.088;
            if d + jitter < stroke_w {
                ink = (1.0 - (d + jitter).max(0.0) / stroke_w).powf(0.65);
            }
        }
    }

    (papyrus, ink.clamp(0.0, 1.0))
}

fn generate_seam_images(trial: &SeamTrial, cand_idx: usize) -> (ColorImage, ColorImage) {
    let is_true = cand_idx == trial.correct_idx;
    let base_seed = trial.seed;
    let base_line_phase = ((hash_u64(base_seed ^ 0x11) % 24) as f32) - 12.0;
    let base_fiber_phase = ((hash_u64(base_seed ^ 0x22) % 628) as f32) / 100.0;

    // Decoy candidates have different scroll region seed + subtly shifted baseline & fiber phase
    let (head_seed, head_x_offset, head_line_phase, head_fiber_phase) = if is_true {
        (base_seed, 0.0f32, base_line_phase, base_fiber_phase)
    } else {
        let decoy_k = (cand_idx as u64 + 1).wrapping_mul(0x9E37_79B9);
        let shift_line = if cand_idx % 2 == 0 { 9.5 } else { -11.0 };
        let shift_fiber = if cand_idx % 2 == 0 { 2.35 } else { -1.85 };
        (
            base_seed ^ decoy_k,
            137.0 * (cand_idx as f32 + 1.0),
            base_line_phase + shift_line,
            base_fiber_phase + shift_fiber,
        )
    };

    let mut rgba_norm = vec![0u8; IMG_W * IMG_H * 4];
    let mut rgba_ovl = vec![0u8; IMG_W * IMG_H * 4];

    for y in 0..IMG_H {
        let yf = y as f32;
        for x in 0..IMG_W {
            let xf = x as f32;
            let is_left = x < HALF_W;

            let (pap, ink) = if is_left {
                sample_scroll_field(xf, yf, base_seed, base_line_phase, base_fiber_phase)
            } else {
                sample_scroll_field(xf + head_x_offset, yf, head_seed, head_line_phase, head_fiber_phase)
            };

            // Warm carbonized Herculaneum papyrus palette + silvery-dark carbon ink reflectance
            let base_r = pap * 126.0 + 18.0;
            let base_g = pap * 112.0 + 16.0;
            let base_b = pap * 94.0 + 14.0;

            // Carbon ink shows as crisp bright-ochre/charcoal CT-ink enhancement (like Vesuvius ink visibility!)
            let r = (base_r * (1.0 - ink * 0.35) + ink * 148.0).clamp(0.0, 255.0) as u8;
            let g = (base_g * (1.0 - ink * 0.42) + ink * 124.0).clamp(0.0, 255.0) as u8;
            let b = (base_b * (1.0 - ink * 0.55) + ink * 82.0).clamp(0.0, 255.0) as u8;

            let idx = (y * IMG_W + x) * 4;
            rgba_norm[idx] = r;
            rgba_norm[idx + 1] = g;
            rgba_norm[idx + 2] = b;
            rgba_norm[idx + 3] = 255;

            // Overlay RGB ink-channel blend:
            // Compare tail ink/fiber (Cyan/Red) vs candidate head ink/fiber (Amber/Green) across seam!
            let dist_from_seam = (xf - HALF_W as f32).abs();
            let seam_blend = (1.0 - dist_from_seam / 115.0).clamp(0.0, 1.0);

            // Sample mirrored/projected opposite side to visualize continuity at the seam
            let (tail_p, tail_i) = sample_scroll_field(
                if is_left { xf } else { HALF_W as f32 - (xf - HALF_W as f32) * 0.35 },
                yf,
                base_seed,
                base_line_phase,
                base_fiber_phase,
            );
            let (head_p, head_i) = sample_scroll_field(
                if is_left { HALF_W as f32 + (HALF_W as f32 - xf) * 0.35 + head_x_offset } else { xf + head_x_offset },
                yf,
                head_seed,
                head_line_phase,
                head_fiber_phase,
            );

            let t_sig = (tail_i * 0.85 + tail_p * 0.45).clamp(0.0, 1.0);
            let h_sig = (head_i * 0.85 + head_p * 0.45).clamp(0.0, 1.0);

            let ov_r = (base_r * (1.0 - seam_blend * 0.55) + seam_blend * (h_sig * 235.0 + t_sig * 45.0)).clamp(0.0, 255.0) as u8;
            let ov_g = (base_g * (1.0 - seam_blend * 0.55) + seam_blend * (t_sig * 175.0 + h_sig * 170.0)).clamp(0.0, 255.0) as u8;
            let ov_b = (base_b * (1.0 - seam_blend * 0.55) + seam_blend * (t_sig * 245.0 + h_sig * 35.0)).clamp(0.0, 255.0) as u8;

            rgba_ovl[idx] = ov_r;
            rgba_ovl[idx + 1] = ov_g;
            rgba_ovl[idx + 2] = ov_b;
            rgba_ovl[idx + 3] = 255;
        }
    }

    (
        ColorImage::from_rgba_unmultiplied([IMG_W, IMG_H], &rgba_norm),
        ColorImage::from_rgba_unmultiplied([IMG_W, IMG_H], &rgba_ovl),
    )
}

impl VesuviusPanel {
    fn ensure_textures(&mut self, egui_ctx: &egui::Context) {
        if self.cached_trial_idx == Some((self.session_round, self.current_trial)) {
            return;
        }
        let trial = &self.trials[self.current_trial];
        for c in 0..3 {
            let (norm_img, ovl_img) = generate_seam_images(trial, c);
            self.tex_normal[c] = Some(egui_ctx.load_texture(
                format!("vesuvius_r{}_t{}_c{}_norm", self.session_round, trial.index, c),
                norm_img,
                TextureOptions::LINEAR,
            ));
            self.tex_overlay[c] = Some(egui_ctx.load_texture(
                format!("vesuvius_r{}_t{}_c{}_ovl", self.session_round, trial.index, c),
                ovl_img,
                TextureOptions::LINEAR,
            ));
        }
        self.cached_trial_idx = Some((self.session_round, self.current_trial));
    }

    fn stats(&self) -> (usize, usize) {
        let mut decided = 0usize;
        let mut correct = 0usize;
        for t in &self.trials {
            if let Some(p) = t.picked_idx {
                decided += 1;
                if p == t.correct_idx {
                    correct += 1;
                }
            }
        }
        (decided, correct)
    }

    fn reset_session(&mut self, next_round: bool) {
        if next_round {
            self.session_round = self.session_round.wrapping_add(1);
        }
        self.trials = build_trials(self.session_round);
        self.current_trial = 0;
        self.active_cand = 0;
        self.overlay_mode = false;
        self.pan_offset = Vec2::ZERO;
        self.finished = false;
        self.cached_trial_idx = None;
        self.tex_normal = [None, None, None];
        self.tex_overlay = [None, None, None];
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;
        self.ensure_textures(ui.ctx());

        let (decided, correct) = self.stats();
        let acc_str = if decided == 0 {
            "—".to_string()
        } else {
            format!("{:.0}%", (correct as f32 / decided as f32) * 100.0)
        };

        // Keyboard shortcuts
        if !self.finished && !ui.ctx().wants_keyboard_input() {
            if ui.input(|i| i.key_pressed(Key::Num1)) {
                self.active_cand = 0;
            }
            if ui.input(|i| i.key_pressed(Key::Num2)) {
                self.active_cand = 1;
            }
            if ui.input(|i| i.key_pressed(Key::Num3)) {
                self.active_cand = 2;
            }
            if ui.input(|i| i.key_pressed(Key::O)) {
                self.overlay_mode = !self.overlay_mode;
            }
        }

        // Stats Header Bar
        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("VESUVIUS — SEAM READER II").strong().size(13.0).color(pal.amber));
                    ui.separator();

                    let stat_chip = |ui: &mut Ui, lbl: &str, val: String, col: Color32| {
                        egui::Frame::NONE
                            .fill(pal.surface)
                            .stroke(Stroke::new(1.0, pal.border))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(lbl).size(10.5).color(pal.dim));
                                    ui.label(RichText::new(val).monospace().strong().size(11.5).color(col));
                                });
                            });
                    };

                    stat_chip(ui, "Decisions", format!("{decided}/{NUM_TRIALS}"), pal.fg);
                    let acc_col = if decided == 0 {
                        pal.dim
                    } else if (correct as f32 / decided as f32) > 0.45 {
                        pal.success
                    } else {
                        pal.amber
                    };
                    stat_chip(ui, "Your accuracy", acc_str.clone(), acc_col);
                    stat_chip(ui, "Blind chance", "33%".into(), pal.dim);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Reset").clicked() {
                            self.reset_session(false);
                        }
                    });
                });
            });

        // Progress Rail (8 trials)
        let rail_rect = ui.allocate_space(Vec2::new(ui.available_width(), 12.0)).1;
        let rp = ui.painter();
        rp.rect_filled(rail_rect, CornerRadius::ZERO, pal.chrome);
        let seg_gap = 4.0;
        let pad_x = 12.0;
        let seg_w = ((rail_rect.width() - pad_x * 2.0 - seg_gap * (NUM_TRIALS - 1) as f32) / NUM_TRIALS as f32).max(12.0);
        for (i, t) in self.trials.iter().enumerate() {
            let x0 = rail_rect.min.x + pad_x + i as f32 * (seg_w + seg_gap);
            let sr = Rect::from_min_size(Pos2::new(x0, rail_rect.min.y + 3.0), Vec2::new(seg_w, 5.0));
            let col = if let Some(p) = t.picked_idx {
                if p == t.correct_idx { pal.success } else { pal.error }
            } else if !self.finished && i == self.current_trial {
                pal.amber
            } else {
                pal.border_strong
            };
            rp.rect_filled(sr, CornerRadius::same(3), col);
        }

        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, pal.border),
        );

        if self.finished {
            self.paint_summary_card(ui, pal, decided, correct);
            return;
        }

        let trial = self.trials[self.current_trial].clone();
        let is_locked = trial.picked_idx.is_some();

        // Sub-header: Scroll fragment title + Candidate tabs (A/B/G) + Overlay + Pick
        egui::Frame::NONE
            .fill(pal.bg)
            .inner_margin(Margin::symmetric(12, 7))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("Seam {}/{}  ·  {}", self.current_trial + 1, NUM_TRIALS, trial.scroll_ref))
                            .strong()
                            .size(12.0)
                            .color(pal.fg),
                    );
                    ui.separator();

                    ui.label(RichText::new("Candidate:").size(11.0).color(pal.dim));
                    for (c_idx, glyph) in CAND_LABELS.iter().enumerate() {
                        let active = self.active_cand == c_idx;
                        let mut fill = if active { pal.accent } else { pal.surface };
                        let mut text_col = if active { Color32::WHITE } else { pal.fg };
                        if let Some(picked) = trial.picked_idx {
                            if c_idx == trial.correct_idx {
                                fill = pal.success;
                                text_col = Color32::WHITE;
                            } else if c_idx == picked {
                                fill = pal.error;
                                text_col = Color32::WHITE;
                            }
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new(format!("  {}  ", glyph)).strong().size(13.0).color(text_col))
                                    .fill(fill)
                                    .corner_radius(CornerRadius::same(6)),
                            )
                            .clicked()
                        {
                            self.active_cand = c_idx;
                        }
                    }

                    ui.separator();

                    let ov_btn = egui::Button::new(
                        RichText::new(if self.overlay_mode { "◉ Overlay (RGB Ink)" } else { "○ Overlay" })
                            .size(11.5)
                            .color(if self.overlay_mode { Color32::WHITE } else { pal.fg }),
                    )
                    .fill(if self.overlay_mode { pal.violet } else { pal.surface })
                    .corner_radius(CornerRadius::same(6));
                    if ui.add(ov_btn).on_hover_text("Toggle RGB ink-channel blend across the seam (O)").clicked() {
                        self.overlay_mode = !self.overlay_mode;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !is_locked {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(format!("Pick {}", CAND_LABELS[self.active_cand]))
                                            .strong()
                                            .size(12.0)
                                            .color(Color32::from_rgb(16, 18, 22)),
                                    )
                                    .fill(pal.amber)
                                    .corner_radius(CornerRadius::same(6)),
                                )
                                .clicked()
                            {
                                self.trials[self.current_trial].picked_idx = Some(self.active_cand);
                            }
                        } else {
                            let next_lbl = if self.current_trial + 1 < NUM_TRIALS {
                                "Next seam →"
                            } else {
                                "View summary →"
                            };
                            if ui
                                .add(
                                    egui::Button::new(RichText::new(next_lbl).strong().size(12.0).color(Color32::WHITE))
                                        .fill(pal.accent)
                                        .corner_radius(CornerRadius::same(6)),
                                )
                                .clicked()
                            {
                                if self.current_trial + 1 < NUM_TRIALS {
                                    self.current_trial += 1;
                                    self.active_cand = 0;
                                    self.pan_offset = Vec2::ZERO;
                                } else {
                                    self.finished = true;
                                }
                            }
                        }
                    });
                });
            });

        // Verdict Banner (if already picked)
        if let Some(picked) = self.trials[self.current_trial].picked_idx {
            let ok = picked == trial.correct_idx;
            let banner_col = if ok { pal.success } else { pal.error };
            egui::Frame::NONE
                .fill(banner_col.gamma_multiply(0.16))
                .stroke(Stroke::new(1.0, banner_col))
                .inner_margin(Margin::symmetric(12, 7))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let headline = if ok {
                            format!("✓ CORRECT — Candidate {} is the true scroll continuation!", CAND_LABELS[trial.correct_idx])
                        } else {
                            format!(
                                "✕ MISMATCH — You picked {}, true continuation was {}.",
                                CAND_LABELS[picked], CAND_LABELS[trial.correct_idx]
                            )
                        };
                        ui.label(RichText::new(headline).strong().size(12.0).color(banner_col));
                        ui.label(RichText::new(format!("Cue: {}", trial.cue_note)).size(11.0).color(pal.fg));
                    });
                });
        }

        // Unified `tail | dashed seam | candidate head` Canvas with clamped pan + 260x170 hover loupe!
        let canvas_rect = ui.available_rect_before_wrap().shrink2(Vec2::new(10.0, 8.0));
        if canvas_rect.width() < 60.0 || canvas_rect.height() < 60.0 {
            return;
        }
        let resp = ui.allocate_rect(canvas_rect, Sense::click_and_drag());

        // Compute image display rect larger than viewport slightly (1.28x) so drag-panning feels tactile and clamped
        let aspect = IMG_W as f32 / IMG_H as f32;
        let base_w = canvas_rect.width().max(canvas_rect.height() * aspect) * 1.18;
        let base_h = base_w / aspect;
        let disp_w = base_w.max(canvas_rect.width() + 80.0);
        let disp_h = base_h.max(canvas_rect.height() + 60.0);

        let max_pan_x = ((disp_w - canvas_rect.width()) * 0.5).max(0.0);
        let max_pan_y = ((disp_h - canvas_rect.height()) * 0.5).max(0.0);

        if resp.dragged() {
            self.pan_offset += resp.drag_delta();
        }
        self.pan_offset.x = self.pan_offset.x.clamp(-max_pan_x, max_pan_x);
        self.pan_offset.y = self.pan_offset.y.clamp(-max_pan_y, max_pan_y);

        let img_rect = Rect::from_center_size(canvas_rect.center() + self.pan_offset, Vec2::new(disp_w, disp_h));
        let p = ui.painter_at(canvas_rect);
        p.rect_filled(canvas_rect, CornerRadius::same(8), Color32::from_rgb(10, 11, 14));

        let tex = if self.overlay_mode {
            self.tex_overlay[self.active_cand].as_ref()
        } else {
            self.tex_normal[self.active_cand].as_ref()
        };

        if let Some(tex) = tex {
            p.image(
                tex.id(),
                img_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );

            // Dashed vertical seam down center of image
            let seam_x = img_rect.center().x;
            draw_dashed_seam(
                &p,
                Pos2::new(seam_x, canvas_rect.min.y),
                Pos2::new(seam_x, canvas_rect.max.y),
                Stroke::new(1.8, Color32::from_rgba_unmultiplied(245, 198, 72, 220)),
                8.0,
                5.0,
            );

            // Tail / Candidate Head top pills
            let pill = |pos: Pos2, align: Align2, txt: &str, accent: Color32| {
                let w = txt.len() as f32 * 6.8 + 14.0;
                let r = match align {
                    Align2::LEFT_TOP => Rect::from_min_size(pos, Vec2::new(w, 20.0)),
                    _ => Rect::from_min_size(Pos2::new(pos.x - w, pos.y), Vec2::new(w, 20.0)),
                };
                p.rect_filled(r, CornerRadius::same(5), Color32::from_rgba_unmultiplied(12, 14, 18, 215));
                p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, accent), StrokeKind::Inside);
                p.text(r.center(), Align2::CENTER_CENTER, txt, FontId::monospace(10.0), accent);
            };
            pill(Pos2::new(canvas_rect.min.x + 10.0, canvas_rect.min.y + 10.0), Align2::LEFT_TOP, "TAIL · ANCHOR FRAGMENT", pal.dim);
            pill(
                Pos2::new(canvas_rect.max.x - 10.0, canvas_rect.min.y + 10.0),
                Align2::RIGHT_TOP,
                &format!("CANDIDATE HEAD · {}", CAND_LABELS[self.active_cand]),
                pal.amber,
            );

            // Hover-tracking 260x170 zoomed loupe magnifier!
            if let Some(hp) = resp.hover_pos() {
                if canvas_rect.contains(hp) && !resp.dragged() {
                    let loupe_w = 260.0f32;
                    let loupe_h = 170.0f32;
                    let zoom = 2.6f32;

                    // Normalized UV under cursor
                    let u = ((hp.x - img_rect.min.x) / img_rect.width()).clamp(0.0, 1.0);
                    let v = ((hp.y - img_rect.min.y) / img_rect.height()).clamp(0.0, 1.0);

                    let half_uv_x = (loupe_w / zoom) / img_rect.width() * 0.5;
                    let half_uv_y = (loupe_h / zoom) / img_rect.height() * 0.5;
                    let uv_rect = Rect::from_min_max(
                        Pos2::new((u - half_uv_x).clamp(0.0, (1.0 - half_uv_x * 2.0).max(0.0)), (v - half_uv_y).clamp(0.0, (1.0 - half_uv_y * 2.0).max(0.0))),
                        Pos2::new((u + half_uv_x).clamp((half_uv_x * 2.0).min(1.0), 1.0), (v + half_uv_y).clamp((half_uv_y * 2.0).min(1.0), 1.0)),
                    );

                    // Position loupe offset from cursor, flipping inside canvas_rect cleanly
                    let mut l_min = hp + Vec2::new(22.0, -loupe_h - 16.0);
                    if l_min.x + loupe_w > canvas_rect.max.x - 8.0 {
                        l_min.x = hp.x - loupe_w - 22.0;
                    }
                    if l_min.y < canvas_rect.min.y + 8.0 {
                        l_min.y = hp.y + 22.0;
                    }
                    l_min.x = l_min.x.clamp(canvas_rect.min.x + 6.0, (canvas_rect.max.x - loupe_w - 6.0).max(canvas_rect.min.x + 6.0));
                    l_min.y = l_min.y.clamp(canvas_rect.min.y + 6.0, (canvas_rect.max.y - loupe_h - 6.0).max(canvas_rect.min.y + 6.0));
                    let loupe_rect = Rect::from_min_size(l_min, Vec2::new(loupe_w, loupe_h));

                    // Target reticle on canvas
                    p.circle_stroke(hp, 8.0, Stroke::new(1.4, pal.amber));

                    // Magnifier frame + zoomed image
                    p.rect_filled(loupe_rect.expand(2.0), CornerRadius::same(8), Color32::from_rgba_unmultiplied(8, 10, 14, 235));
                    p.image(tex.id(), loupe_rect, uv_rect, Color32::WHITE);

                    // Draw seam line inside loupe if UV spans 0.5
                    if uv_rect.min.x < 0.5 && uv_rect.max.x > 0.5 {
                        let frac = (0.5 - uv_rect.min.x) / (uv_rect.max.x - uv_rect.min.x);
                        let lx = loupe_rect.min.x + frac * loupe_rect.width();
                        draw_dashed_seam(
                            &p,
                            Pos2::new(lx, loupe_rect.min.y),
                            Pos2::new(lx, loupe_rect.max.y),
                            Stroke::new(1.5, Color32::from_rgba_unmultiplied(245, 198, 72, 210)),
                            6.0,
                            4.0,
                        );
                    }

                    // Crosshair inside loupe
                    let lc = loupe_rect.center();
                    p.line_segment([lc - Vec2::new(10.0, 0.0), lc + Vec2::new(10.0, 0.0)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 130)));
                    p.line_segment([lc - Vec2::new(0.0, 10.0), lc + Vec2::new(0.0, 10.0)], Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 130)));

                    p.rect_stroke(loupe_rect, CornerRadius::same(6), Stroke::new(1.8, pal.amber), StrokeKind::Outside);
                    p.text(
                        loupe_rect.left_bottom() + Vec2::new(6.0, -5.0),
                        Align2::LEFT_BOTTOM,
                        format!("LOUPE {:.1}× · 260×170{}", zoom, if self.overlay_mode { " · RGB" } else { "" }),
                        FontId::monospace(9.5),
                        Color32::from_rgb(245, 215, 120),
                    );
                }
            }
        }

        // Bottom hint strip inside canvas
        p.text(
            Pos2::new(canvas_rect.min.x + 10.0, canvas_rect.max.y - 8.0),
            Align2::LEFT_BOTTOM,
            "Drag to pan along seam · Hover for 260×170 loupe · Keys 1/2/3: Α/Β/Γ · O: RGB Overlay",
            FontId::monospace(10.0),
            Color32::from_rgba_unmultiplied(220, 224, 232, 185),
        );
        p.rect_stroke(canvas_rect, CornerRadius::same(8), Stroke::new(1.0, pal.border_strong), StrokeKind::Inside);
    }

    fn paint_summary_card(&mut self, ui: &mut Ui, pal: &jac_ui::theme::JacPalette, decided: usize, correct: usize) {
        let pct = if decided > 0 { (correct as f32 / decided as f32) * 100.0 } else { 0.0 };
        let rank = if pct >= 85.0 {
            ("Master Papyrologist", pal.success)
        } else if pct >= 60.0 {
            ("Sharp Seam Reader", pal.accent)
        } else if pct > 35.0 {
            ("Above Blind Chance", pal.amber)
        } else {
            ("Near Blind Chance", pal.error)
        };

        ui.add_space(18.0);
        ui.vertical_centered(|ui| {
            egui::Frame::NONE
                .fill(pal.surface)
                .stroke(Stroke::new(1.5, rank.1))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(20))
                .show(ui, |ui| {
                    ui.set_max_width(520.0);
                    ui.label(RichText::new("SESSION COMPLETE").size(11.0).strong().color(pal.dim));
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("{correct} / {NUM_TRIALS}  ({pct:.0}%)")).strong().size(30.0).color(rank.1));
                    ui.label(RichText::new(format!("{}  ·  vs 33% Blind Chance", rank.0)).strong().size(14.0).color(pal.fg));
                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);

                    egui::Grid::new("vesuvius_summary_grid").num_columns(4).spacing([14.0, 5.0]).show(ui, |ui| {
                        ui.label(RichText::new("Trial").strong().size(10.5).color(pal.dim));
                        ui.label(RichText::new("Fragment").strong().size(10.5).color(pal.dim));
                        ui.label(RichText::new("Picked / True").strong().size(10.5).color(pal.dim));
                        ui.label(RichText::new("Result").strong().size(10.5).color(pal.dim));
                        ui.end_row();

                        for t in &self.trials {
                            let picked = t.picked_idx.unwrap_or(0);
                            let ok = picked == t.correct_idx;
                            ui.label(RichText::new(format!("#{}", t.index + 1)).monospace().size(11.0));
                            ui.label(RichText::new(t.scroll_ref).size(11.0));
                            ui.label(
                                RichText::new(format!("{} / {}", CAND_LABELS[picked], CAND_LABELS[t.correct_idx]))
                                    .monospace()
                                    .size(11.0),
                            );
                            ui.label(
                                RichText::new(if ok { "✓ Match" } else { "✕ Miss" })
                                    .strong()
                                    .size(11.0)
                                    .color(if ok { pal.success } else { pal.error }),
                            );
                            ui.end_row();
                        }
                    });

                    ui.add_space(14.0);
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Read Another 8 Seams").strong().size(13.0).color(Color32::from_rgb(16, 18, 22)))
                                .fill(pal.amber)
                                .min_size(Vec2::new(220.0, 34.0))
                                .corner_radius(CornerRadius::same(7)),
                        )
                        .clicked()
                    {
                        self.reset_session(true);
                    }
                });
        });
    }
}

fn draw_dashed_seam(p: &Painter, a: Pos2, b: Pos2, stroke: Stroke, dash: f32, gap: f32) {
    let v = b - a;
    let len = v.length();
    if len < 1.0 {
        return;
    }
    let dir = v / len;
    let mut t = 0.0;
    while t < len {
        let e = (t + dash).min(len);
        p.line_segment([a + dir * t, a + dir * e], stroke);
        t += dash + gap;
    }
}
