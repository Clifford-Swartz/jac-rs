use crate::context::PanelContext;
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{
    Align2, Color32, CornerRadius, FontId, Margin, Painter, Pos2, Rect, RichText, ScrollArea,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use serde::{Deserialize, Serialize};

pub const REACTORS: [&str; 5] = [
    "Gliding Arc",
    "Microwave",
    "Pulsed DBD",
    "Thermal Plasma",
    "Spark / Pin",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ProvenanceTier {
    T0 = 0,
    T1 = 1,
    T2 = 2,
    T3 = 3,
    T4 = 4,
}

impl ProvenanceTier {
    pub const ALL: [Self; 5] = [Self::T0, Self::T1, Self::T2, Self::T3, Self::T4];

    pub fn code(self) -> &'static str {
        match self {
            Self::T0 => "T0",
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
            Self::T4 => "T4",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::T0 => "Thermodynamic Limit",
            Self::T1 => "Peer-Reviewed Expt.",
            Self::T2 => "Bench Measurement",
            Self::T3 => "Analytical Solver",
            Self::T4 => "Unverified Claim",
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Self::T0 => Color32::from_rgb(76, 206, 232),
            Self::T1 => Color32::from_rgb(72, 204, 118),
            Self::T2 => Color32::from_rgb(138, 154, 252),
            Self::T3 => Color32::from_rgb(245, 185, 66),
            Self::T4 => Color32::from_rgb(244, 102, 108),
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZeldovichPoint {
    pub id: u32,
    pub label: String,
    pub reactor_idx: usize,
    pub tier: ProvenanceTier,
    /// Energy cost in MJ / mol N
    pub energy_mj_mol: f32,
    /// NOx concentration (%)
    pub nox_pct: f32,
    pub p_kpa: f32,
    pub n2_frac: f32,
    pub e_over_n_td: f32,
    pub t_gas_k: f32,
    pub citation: String,
    pub notes: String,
    #[serde(default)]
    pub is_solver_diamond: bool,
    /// Deterministic horizontal jitter (-0.32..0.32) inside reactor column
    #[serde(default)]
    pub jitter: f32,
}

enum ZelSyncMsg {
    Synced(Vec<ZeldovichPoint>, String),
    SolverResult(ZeldovichPoint, String),
    Status(String),
}

pub struct ZeldovichPanel {
    points: Vec<ZeldovichPoint>,
    next_id: u32,
    max_tier: usize, // show <= T{max_tier}
    tier_enabled: [bool; 5],
    selected_id: Option<u32>,
    // T3 analytical solver inputs
    solver_reactor: usize,
    solver_p_kpa: f32,
    solver_n2_frac: f32,
    solver_en_td: f32,
    solver_t_gas_k: f32,
    last_solver_id: Option<u32>,
    status_msg: String,
    sync_tx: Sender<ZelSyncMsg>,
    sync_rx: Receiver<ZelSyncMsg>,
    syncing: bool,
}

impl Default for ZeldovichPanel {
    fn default() -> Self {
        let (sync_tx, sync_rx) = unbounded();
        let points = baseline_dataset();
        let next_id = points.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        Self {
            points,
            next_id,
            max_tier: 4,
            tier_enabled: [true; 5],
            selected_id: Some(3),
            solver_reactor: 1, // Microwave
            solver_p_kpa: 25.0,
            solver_n2_frac: 0.50,
            solver_en_td: 55.0,
            solver_t_gas_k: 1650.0,
            last_solver_id: None,
            status_msg: "Baseline provenance ledger loaded (offline ready)".into(),
            sync_tx,
            sync_rx,
            syncing: false,
        }
    }
}

fn baseline_dataset() -> Vec<ZeldovichPoint> {
    let raw: &[(u32, &str, usize, ProvenanceTier, f32, f32, f32, f32, f32, f32, &str, &str, f32)] = &[
        // T0 Thermodynamic / Kinetic theoretical limits
        (1, "Non-Thermal Zeldovich Limit", 1, ProvenanceTier::T0, 0.20, 14.0, 15.0, 0.50, 45.0, 1200.0, "Fridman (2008) Plasma Chemistry", "Vibrational-pumping stimulated N2(v)+O -> NO+N limit without V-T losses.", -0.12),
        (2, "Thermal Quench Limit", 3, ProvenanceTier::T0, 0.86, 6.2, 101.3, 0.50, 18.0, 3600.0, "Zeldovich (1946) / Rouwenhorst (2020)", "Equilibrium thermal NO synthesis assuming instantaneous post-arc quenching.", 0.08),
        // T1 Peer-reviewed experimental benchmarks
        (3, "RGA Vortex (Jardali 2021)", 0, ProvenanceTier::T1, 2.50, 5.5, 101.3, 0.50, 42.0, 2400.0, "Jardali et al., Green Chem. 2021", "Rotating gliding arc at atmospheric pressure with O2-enriched air.", -0.18),
        (4, "GA Plasmatron (Vervloessem 2020)", 0, ProvenanceTier::T1, 3.60, 1.5, 101.3, 0.78, 52.0, 2100.0, "Vervloessem et al., ACS Sust. Chem. Eng.", "Reverse-vortex gliding arc plasmatron operating in ambient air.", 0.14),
        (5, "Pulsed GA (Van Alphen 2022)", 0, ProvenanceTier::T1, 2.10, 4.1, 101.3, 0.50, 58.0, 1950.0, "Van Alphen et al., Chem. Eng. J.", "Effusion-cooled gliding arc suppressing back-reaction NO destruction.", -0.02),
        (6, "MW Reduced-P (Kelly & Bogaerts 2021)", 1, ProvenanceTier::T1, 2.00, 3.8, 20.0, 0.50, 62.0, 2300.0, "Kelly & Bogaerts, Joule 2021", "2.45 GHz microwave plasma at 200 mbar with vortex stabilization.", -0.15),
        (7, "MW Supersonic (Asisov 1983)", 1, ProvenanceTier::T1, 0.29, 14.0, 6.5, 0.50, 48.0, 1100.0, "Asisov et al., Sov. Phys. Dokl. 1983", "Historic low-pressure supersonic-nozzle MW vibrational non-equilibrium run.", 0.18),
        (8, "MW Atm. Torch (Britun 2021)", 1, ProvenanceTier::T1, 3.80, 2.6, 101.3, 0.78, 35.0, 3100.0, "Britun et al., Plasma Sources Sci. Technol.", "Atmospheric microwave surfaguide torch; V-T relaxation dominates.", 0.04),
        (9, "Pulsed DBD (Patil 2016)", 2, ProvenanceTier::T1, 9.80, 0.55, 101.3, 0.50, 165.0, 420.0, "Patil et al., AIChE J. 2016", "Packed-bed dielectric barrier discharge; high E/N favors electronic excitation.", -0.12),
        (10, "ns-Pulsed DBD (Verloessem 2022)", 2, ProvenanceTier::T1, 4.80, 1.1, 101.3, 0.50, 120.0, 580.0, "Vervloessem et al., Green Chem. 2022", "Nanosecond-pulsed plasma avoiding streamer-to-spark transition.", 0.15),
        (11, "Birkeland-Eyde Arc (1905)", 3, ProvenanceTier::T1, 2.40, 2.0, 101.3, 0.78, 12.0, 3300.0, "Birkeland & Eyde, Notodden Plant", "Magnetically expanded industrial thermal AC arc furnace.", -0.14),
        (12, "DC Thermal Torch (Coudert)", 3, ProvenanceTier::T1, 4.20, 3.2, 101.3, 0.50, 14.0, 4200.0, "Thermal Arc Literature Review", "Transferred DC thermal plasma with water-cooled quench probe.", 0.16),
        (13, "Pin-to-Pin Spark (Pei 2020)", 4, ProvenanceTier::T1, 1.85, 2.9, 101.3, 0.50, 88.0, 1750.0, "Pei et al., J. Phys. D: Appl. Phys.", "Self-pulsing propulsive spark discharge with rapid post-pulse cooling.", -0.15),
        (14, "Soft-Jet Spark (Janda 2019)", 4, ProvenanceTier::T1, 3.10, 1.8, 101.3, 0.78, 95.0, 1400.0, "Janda et al., Plasma Chem. Plasma Process.", "Transient spark regime with microsecond current pulses.", 0.12),
        // T2 Bench / Lab measurements
        (15, "JAC Lab Bench RGA-04", 0, ProvenanceTier::T2, 1.92, 4.6, 101.3, 0.52, 54.0, 2050.0, "Internal Bench Log #04", "FTIR-calibrated NO+NO2 output, 380 W input, 4.5 SLPM 52/48 N2/O2.", 0.22),
        (16, "JAC Lab Bench MW-11", 1, ProvenanceTier::T2, 1.45, 5.1, 18.0, 0.50, 52.0, 1680.0, "Internal Bench Log #11", "Pulsed magnetron 1.2 kW peak / 25% duty cycle at 18 kPa.", -0.22),
        (17, "Bench Spark Array S-07", 4, ProvenanceTier::T2, 1.52, 3.4, 101.3, 0.50, 82.0, 1620.0, "Internal Bench Log #07", "Dual-gap capacitive spark discharge with fast gas sweep.", 0.02),
        // T3 Analytical kinetic estimates
        (18, "0D Vibrational Model (GA)", 0, ProvenanceTier::T3, 1.38, 6.0, 85.0, 0.50, 56.0, 1850.0, "Zeldovich 0D Treanor-VDF Model", "Predicted floor with 20 kHz modulation and rapid downstream expansion.", -0.24),
        (19, "0D Vibrational Model (Spark)", 4, ProvenanceTier::T3, 1.18, 4.8, 101.3, 0.50, 74.0, 1550.0, "Zeldovich 0D Treanor-VDF Model", "Nanosecond pre-ionization + 65 Td sustaining pulse window.", 0.24),
        // T4 Speculative / Unverified claims
        (20, "Unverified Startup Whitepaper", 1, ProvenanceTier::T4, 0.42, 9.5, 101.3, 0.78, 60.0, 900.0, "Unverified Slide Deck (2024)", "Claims sub-Haber-Bosch at 1 atm air without calorimetry audit.", 0.25),
        (21, "Blog Catalyst-DBD Claim", 2, ProvenanceTier::T4, 0.95, 4.0, 101.3, 0.78, 110.0, 450.0, "Preprint (unreplicated)", "Missing wall-plug power factor correction; likely underestimated SEC.", -0.24),
    ];

    raw.iter()
        .map(|r| ZeldovichPoint {
            id: r.0,
            label: r.1.into(),
            reactor_idx: r.2,
            tier: r.3,
            energy_mj_mol: r.4,
            nox_pct: r.5,
            p_kpa: r.6,
            n2_frac: r.7,
            e_over_n_td: r.8,
            t_gas_k: r.9,
            citation: r.10.into(),
            notes: r.11.into(),
            is_solver_diamond: false,
            jitter: r.12,
        })
        .collect()
}

impl ZeldovichPanel {
    fn is_visible(&self, pt: &ZeldovichPoint) -> bool {
        let idx = pt.tier.index();
        idx <= self.max_tier && self.tier_enabled[idx]
    }

    /// Physically grounded analytical T3 Zeldovich + V-T relaxation solver.
    fn run_local_solver(&mut self) -> ZeldovichPoint {
        let r_idx = self.solver_reactor.min(REACTORS.len() - 1);
        let p = self.solver_p_kpa.clamp(1.0, 500.0);
        let n2 = self.solver_n2_frac.clamp(0.05, 0.95);
        let en = self.solver_en_td.clamp(5.0, 400.0);
        let t_gas = self.solver_t_gas_k.clamp(300.0, 6000.0);

        // Vibrational excitation efficiency peaks around 45-65 Td for N2
        let en_opt = 54.0f32;
        let eta_vib = (-((en - en_opt) / 55.0).powi(2)).exp().clamp(0.12, 0.92);

        // Stoichiometric factor peaks near 50/50 N2/O2
        let stoich = (4.0 * n2 * (1.0 - n2)).clamp(0.18, 1.0);

        // V-T relaxation penalty rises with pressure and excessive gas temperature
        let vt_penalty = 1.0 + 0.35 * (p / 20.0).ln().max(0.0) + ((t_gas - 1500.0).max(0.0) / 1900.0).powf(1.35);

        // Reactor-specific coupling factor
        let reactor_factor = match r_idx {
            0 => 1.25, // Gliding Arc
            1 => 0.95, // Microwave
            2 => 2.10, // Pulsed DBD
            3 => 1.65, // Thermal Plasma
            _ => 1.18, // Spark / Pin
        };

        // Base Zeldovich theoretical floor ~0.20 MJ/mol N scaled by physical losses
        let energy_mj_mol = (0.20 * reactor_factor * vt_penalty / (eta_vib * stoich.sqrt()))
            .clamp(0.18, 11.5);
        let nox_pct = (9.5 * stoich * eta_vib / vt_penalty.sqrt()).clamp(0.25, 16.0);

        let id = self.next_id;
        self.next_id += 1;
        let pt = ZeldovichPoint {
            id,
            label: format!("T3 Solve · {} ({:.0}kPa)", REACTORS[r_idx], p),
            reactor_idx: r_idx,
            tier: ProvenanceTier::T3,
            energy_mj_mol,
            nox_pct,
            p_kpa: p,
            n2_frac: n2,
            e_over_n_td: en,
            t_gas_k: t_gas,
            citation: "ZELDOVICH Analytical T3 Solver".into(),
            notes: format!(
                "η_vib={:.0}% · stoich={:.2} · V-T factor={:.2} · E/N={:.0} Td · T_gas={:.0} K",
                eta_vib * 100.0,
                stoich,
                vt_penalty,
                en,
                t_gas
            ),
            is_solver_diamond: true,
            jitter: 0.0,
        };
        // Replace previous solver diamond or append cleanly
        if let Some(prev) = self.last_solver_id {
            self.points.retain(|p| p.id != prev);
        }
        self.points.push(pt.clone());
        self.last_solver_id = Some(id);
        self.selected_id = Some(id);
        // Ensure T3 is visible
        if self.max_tier < 3 {
            self.max_tier = 3;
        }
        self.tier_enabled[3] = true;
        self.status_msg = format!("Solved: {:.2} MJ/mol N · {:.2}% NOx", energy_mj_mol, nox_pct);
        pt
    }

    fn sync_5056(&mut self, egui_ctx: egui::Context, solve_payload: Option<serde_json::Value>) {
        if self.syncing {
            return;
        }
        self.syncing = true;
        let tx = self.sync_tx.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
            let msg = match rt {
                Ok(rt) => rt.block_on(async move {
                    let Ok(client) = reqwest::Client::builder().timeout(std::time::Duration::from_secs(3)).build() else {
                        return ZelSyncMsg::Status("HTTP init failed".into());
                    };
                    if let Some(payload) = solve_payload {
                        match client.post("http://127.0.0.1:5056/api/solve").json(&payload).send().await {
                            Ok(r) if r.status().is_success() => match r.json::<ZeldovichPoint>().await {
                                Ok(mut pt) => {
                                    pt.is_solver_diamond = true;
                                    ZelSyncMsg::SolverResult(pt, "Updated from :5056 solver".into())
                                }
                                Err(_) => ZelSyncMsg::Status("Solved locally (:5056 schema differed)".into()),
                            },
                            _ => ZelSyncMsg::Status("Solved locally (offline :5056)".into()),
                        }
                    } else {
                        match client.get("http://127.0.0.1:5056/api/points").send().await {
                            Ok(r) if r.status().is_success() => match r.json::<Vec<ZeldovichPoint>>().await {
                                Ok(pts) if !pts.is_empty() => ZelSyncMsg::Synced(pts, "Synced ledger from :5056".into()),
                                _ => ZelSyncMsg::Status(":5056 returned empty ledger".into()),
                            },
                            _ => ZelSyncMsg::Status("Offline (:5056 not running) — local ledger active".into()),
                        }
                    }
                }),
                Err(e) => ZelSyncMsg::Status(format!("Runtime error: {e}")),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;

        while let Ok(msg) = self.sync_rx.try_recv() {
            self.syncing = false;
            match msg {
                ZelSyncMsg::Synced(pts, st) => {
                    self.next_id = pts.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                    self.points = pts;
                    self.selected_id = self.points.first().map(|p| p.id);
                    self.status_msg = st;
                }
                ZelSyncMsg::SolverResult(mut pt, st) => {
                    let id = self.next_id;
                    self.next_id += 1;
                    pt.id = id;
                    if let Some(prev) = self.last_solver_id {
                        self.points.retain(|p| p.id != prev);
                    }
                    self.points.push(pt);
                    self.last_solver_id = Some(id);
                    self.selected_id = Some(id);
                    self.status_msg = st;
                }
                ZelSyncMsg::Status(st) => {
                    // Only overwrite if not keeping a freshly solved readout
                    if !self.status_msg.starts_with("Solved:") || st.starts_with("Updated") {
                        self.status_msg = st;
                    }
                }
            }
        }

        // Top Filter & Provenance Legend Bar
        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("ZELDOVICH").strong().color(pal.amber).size(12.5));
                    ui.label(RichText::new("Plasma N₂-Fixation").size(11.5).color(pal.dim));
                    ui.separator();

                    ui.label(RichText::new("show ≤").size(11.0).color(pal.dim));
                    for t in ProvenanceTier::ALL {
                        let active = self.max_tier == t.index();
                        if ui
                            .add(
                                egui::Button::new(RichText::new(t.code()).size(11.0).strong().color(if active { Color32::WHITE } else { pal.fg }))
                                    .fill(if active { pal.accent } else { pal.surface })
                                    .corner_radius(CornerRadius::same(4)),
                            )
                            .clicked()
                        {
                            self.max_tier = t.index();
                        }
                    }

                    ui.separator();

                    // Clickable T0..T4 legend toggles
                    for t in ProvenanceTier::ALL {
                        let idx = t.index();
                        let on = self.tier_enabled[idx] && idx <= self.max_tier;
                        let col = t.color();
                        let btn = egui::Button::new(
                            RichText::new(format!("● {} {}", t.code(), t.title()))
                                .size(10.5)
                                .color(if on { pal.fg } else { pal.dim }),
                        )
                        .fill(if on { col.gamma_multiply(0.18) } else { pal.surface })
                        .stroke(Stroke::new(1.0, if on { col } else { pal.border }))
                        .corner_radius(CornerRadius::same(12));
                        if ui.add(btn).clicked() {
                            if on {
                                self.tier_enabled[idx] = false;
                            } else {
                                self.tier_enabled[idx] = true;
                                self.max_tier = self.max_tier.max(idx);
                            }
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(!self.syncing, egui::Button::new("↻ :5056")).clicked() {
                            self.sync_5056(ui.ctx().clone(), None);
                        }
                        ui.label(RichText::new(&self.status_msg).size(10.5).color(pal.dim));
                    });
                });
            });

        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, pal.border),
        );

        // Main Split: Left Log-Scale Scatter Plot | Resizable Right Ledger + Inspector + Solver
        let avail = ui.available_rect_before_wrap();
        let max_rw = (avail.width() * 0.55).clamp(220.0, 640.0);
        let mut right_w = jac_ui::splitter::load_split(ui, "zeld_right_w", 340.0, 220.0, max_rw);
        let plot_rect = Rect::from_min_max(avail.min, Pos2::new(avail.max.x - right_w, avail.max.y));
        let right_rect = Rect::from_min_max(Pos2::new(plot_rect.max.x, avail.min.y), avail.max);

        self.paint_scatter_plot(ui, plot_rect, pal);

        ui.painter().rect_filled(right_rect, CornerRadius::ZERO, pal.chrome);
        let mut r_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(right_rect.shrink2(Vec2::new(9.0, 8.0)))
                .layout(egui::Layout::top_down(egui::Align::LEFT)),
        );
        self.paint_right_panel(&mut r_ui, pal);

        if jac_ui::splitter::v_splitter(
            ui,
            "zeld_right_split",
            right_rect.min.x,
            right_rect.y_range(),
            &mut right_w,
            340.0,
            220.0,
            max_rw,
            true,
            pal,
        ) {
            jac_ui::splitter::store_split(ui, "zeld_right_w", right_w);
        }
    }

    fn paint_scatter_plot(&mut self, ui: &mut Ui, rect: Rect, pal: &jac_ui::theme::JacPalette) {
        let resp = ui.allocate_rect(rect, Sense::click());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, CornerRadius::ZERO, pal.bg);

        let pad_l = 66.0;
        let pad_r = 22.0;
        let pad_t = 28.0;
        let pad_b = 44.0;
        let plot = Rect::from_min_max(
            Pos2::new(rect.min.x + pad_l, rect.min.y + pad_t),
            Pos2::new(rect.max.x - pad_r, rect.max.y - pad_b),
        );
        if plot.width() < 80.0 || plot.height() < 80.0 {
            return;
        }

        let y_min_val = 0.15f32;
        let y_max_val = 12.0f32;
        let log_min = y_min_val.ln();
        let log_max = y_max_val.ln();

        let y_for_mj = |mj: f32| -> f32 {
            let t = ((mj.clamp(y_min_val, y_max_val).ln() - log_min) / (log_max - log_min)).clamp(0.0, 1.0);
            plot.max.y - t * plot.height()
        };

        let col_w = plot.width() / REACTORS.len() as f32;
        let x_for_cat = |cat: usize, jitter: f32| -> f32 {
            plot.min.x + (cat as f32 + 0.5 + jitter) * col_w
        };

        // Plot frame background
        p.rect_filled(plot, CornerRadius::same(4), pal.tool_bg);

        // Thermodynamic anchor band: 0.15 - 0.22 MJ/mol N (Non-thermal Zeldovich floor)
        let band_top = y_for_mj(0.22);
        let band_bot = y_for_mj(0.15);
        p.rect_filled(
            Rect::from_min_max(Pos2::new(plot.min.x, band_top), Pos2::new(plot.max.x, band_bot)),
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(76, 206, 232, 26),
        );

        // Subtle Haber-Bosch band (0.42 - 0.55 MJ/mol N)
        let hb_top = y_for_mj(0.55);
        let hb_bot = y_for_mj(0.42);
        p.rect_filled(
            Rect::from_min_max(Pos2::new(plot.min.x, hb_top), Pos2::new(plot.max.x, hb_bot)),
            CornerRadius::ZERO,
            Color32::from_rgba_unmultiplied(63, 185, 80, 18),
        );

        // Vertical category column dividers & labels
        for (i, name) in REACTORS.iter().enumerate() {
            let cx = plot.min.x + (i as f32 + 0.5) * col_w;
            if i > 0 {
                let x_div = plot.min.x + i as f32 * col_w;
                p.vline(x_div, plot.y_range(), Stroke::new(1.0, pal.border.gamma_multiply(0.55)));
            }
            p.text(
                Pos2::new(cx, plot.max.y + 14.0),
                Align2::CENTER_TOP,
                *name,
                FontId::proportional(10.8),
                pal.fg,
            );
        }

        // Horizontal log grid ticks
        for tick in [0.15f32, 0.2, 0.3, 0.5, 1.0, 2.0, 3.0, 5.0, 10.0] {
            let y = y_for_mj(tick);
            p.hline(plot.x_range(), y, Stroke::new(1.0, pal.border.gamma_multiply(0.5)));
            let lbl = if tick < 1.0 { format!("{tick:.2}") } else { format!("{tick:.1}") };
            p.text(Pos2::new(plot.min.x - 8.0, y), Align2::RIGHT_CENTER, lbl, FontId::monospace(9.8), pal.dim);
        }

        // Dashed anchor reference lines
        let anchors = [
            (0.20f32, "Zeldovich non-thermal limit (0.20)", Color32::from_rgb(76, 206, 232)),
            (0.48f32, "Haber-Bosch benchmark (0.48)", Color32::from_rgb(63, 185, 80)),
            (2.40f32, "Birkeland-Eyde arc (2.40)", Color32::from_rgb(245, 185, 66)),
        ];
        for (val, label, col) in anchors {
            let y = y_for_mj(val);
            draw_dashed(&p, Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y), Stroke::new(1.2, col.gamma_multiply(0.85)), 6.0, 4.0);
            p.text(
                Pos2::new(plot.max.x - 6.0, y - 4.0),
                Align2::RIGHT_BOTTOM,
                label,
                FontId::monospace(9.3),
                col,
            );
        }

        // Y-axis header title
        p.text(
            Pos2::new(plot.min.x, rect.min.y + 12.0),
            Align2::LEFT_CENTER,
            "Specific Energy Consumption (MJ / mol N, log scale)",
            FontId::proportional(11.0),
            pal.dim,
        );

        // Plot border
        p.rect_stroke(plot, CornerRadius::same(4), Stroke::new(1.0, pal.border_strong), StrokeKind::Inside);

        // Draw scatter points & hit-test
        let hover_pos = resp.hover_pos();
        let click_pos = if resp.clicked() { resp.interact_pointer_pos() } else { None };
        let mut hovered_pt: Option<(Pos2, &ZeldovichPoint)> = None;
        let mut clicked_id: Option<u32> = None;

        for pt in &self.points {
            if !self.is_visible(pt) {
                continue;
            }
            let r_idx = pt.reactor_idx.min(REACTORS.len() - 1);
            let pos = Pos2::new(x_for_cat(r_idx, pt.jitter), y_for_mj(pt.energy_mj_mol));
            let is_sel = self.selected_id == Some(pt.id);
            let col = pt.tier.color();

            if let Some(hp) = hover_pos {
                if hp.distance(pos) < 11.0 {
                    hovered_pt = Some((pos, pt));
                }
            }
            if let Some(cp) = click_pos {
                if cp.distance(pos) < 12.0 {
                    clicked_id = Some(pt.id);
                }
            }

            if pt.is_solver_diamond {
                // Glowing amber diamond!
                let r = if is_sel { 10.0 } else { 8.5 };
                p.circle_filled(pos, r + 5.0, col.gamma_multiply(0.24));
                let diamond = vec![
                    Pos2::new(pos.x, pos.y - r),
                    Pos2::new(pos.x + r, pos.y),
                    Pos2::new(pos.x, pos.y + r),
                    Pos2::new(pos.x - r, pos.y),
                ];
                p.add(Shape::convex_polygon(
                    diamond,
                    Color32::from_rgb(252, 194, 62),
                    Stroke::new(if is_sel { 2.2 } else { 1.4 }, Color32::WHITE),
                ));
            } else {
                let r = if is_sel { 6.8 } else { 5.2 };
                if is_sel {
                    p.circle_stroke(pos, r + 3.5, Stroke::new(1.6, Color32::WHITE));
                }
                p.circle_filled(pos, r, col);
                p.circle_stroke(pos, r, Stroke::new(1.0, Color32::from_rgb(12, 14, 18)));
            }
        }

        if let Some(cid) = clicked_id {
            self.selected_id = Some(cid);
        }

        // Hover tooltip
        if let Some((pos, pt)) = hovered_pt {
            let txt = format!(
                "{} [{}]\n{:.2} MJ/mol N  ·  {:.1}% NOx\n{}",
                pt.label,
                pt.tier.code(),
                pt.energy_mj_mol,
                pt.nox_pct,
                REACTORS[pt.reactor_idx.min(REACTORS.len() - 1)]
            );
            let box_sz = Vec2::new(210.0, 52.0);
            let mut tl = pos + Vec2::new(12.0, -box_sz.y - 6.0);
            if tl.x + box_sz.x > rect.max.x - 6.0 {
                tl.x = pos.x - box_sz.x - 12.0;
            }
            if tl.y < rect.min.y + 6.0 {
                tl.y = pos.y + 12.0;
            }
            let tr = Rect::from_min_size(tl, box_sz);
            p.rect_filled(tr, CornerRadius::same(6), Color32::from_rgba_unmultiplied(15, 18, 25, 240));
            p.rect_stroke(tr, CornerRadius::same(6), Stroke::new(1.0, pt.tier.color()), StrokeKind::Inside);
            p.text(tr.left_top() + Vec2::new(8.0, 6.0), Align2::LEFT_TOP, txt, FontId::monospace(10.0), pal.fg);
        }
    }

    fn paint_right_panel(&mut self, ui: &mut Ui, pal: &jac_ui::theme::JacPalette) {
        // 1. Provenance Ledger
        let vis_count = self.points.iter().filter(|p| self.is_visible(p)).count();
        ui.label(RichText::new(format!("PROVENANCE LEDGER ({vis_count})")).size(10.5).strong().color(pal.dim));
        ui.add_space(4.0);

        let visible_rows: Vec<(u32, String, usize, ProvenanceTier, f32, f32, bool)> = self
            .points
            .iter()
            .filter(|p| self.is_visible(p))
            .map(|p| (p.id, p.label.clone(), p.reactor_idx, p.tier, p.energy_mj_mol, p.nox_pct, p.is_solver_diamond))
            .collect();

        ScrollArea::vertical().id_salt("zel_ledger_scroll").max_height(190.0).show(ui, |ui| {
            for (id, label, r_idx, tier, mj, nox, is_diamond) in visible_rows {
                let is_sel = self.selected_id == Some(id);
                let col = tier.color();
                let card_resp = egui::Frame::NONE
                    .fill(if is_sel { pal.accent.gamma_multiply(0.18) } else { pal.surface })
                    .stroke(Stroke::new(1.0, if is_sel { col } else { pal.border }))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(Margin::symmetric(7, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let badge = if is_diamond { "◆ T3" } else { tier.code() };
                            ui.label(RichText::new(badge).monospace().strong().size(10.0).color(col));
                            ui.label(RichText::new(&label).size(11.0).strong());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(format!("{mj:.2}")).monospace().size(10.5).color(pal.fg));
                            });
                        });
                        ui.label(
                            RichText::new(format!("{}  ·  {:.2} MJ/mol N  ·  {:.1}% NOx", REACTORS[r_idx.min(REACTORS.len() - 1)], mj, nox))
                                .size(9.5)
                                .color(pal.dim),
                        );
                    })
                    .response
                    .interact(Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if card_resp.clicked() {
                    self.selected_id = Some(id);
                }
                ui.add_space(3.0);
            }
        });

        ui.add_space(6.0);
        ui.separator();

        // 2. Selected Point Detail Inspector
        if let Some(pt) = self.selected_id.and_then(|id| self.points.iter().find(|p| p.id == id)).cloned() {
            egui::Frame::NONE
                .fill(pal.surface)
                .stroke(Stroke::new(1.0, pt.tier.color().gamma_multiply(0.65)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} · {}", pt.tier.code(), pt.tier.title())).strong().size(10.5).color(pt.tier.color()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(format!("{:.2} MJ/mol N", pt.energy_mj_mol)).monospace().strong().size(11.5).color(pal.fg));
                        });
                    });
                    ui.label(RichText::new(&pt.label).strong().size(12.0));
                    ui.label(
                        RichText::new(format!(
                            "Reactor: {}  ·  NOx: {:.2}%  ·  p: {:.1} kPa\nN₂: {:.2}  ·  E/N: {:.0} Td  ·  T_gas: {:.0} K",
                            REACTORS[pt.reactor_idx.min(4)], pt.nox_pct, pt.p_kpa, pt.n2_frac, pt.e_over_n_td, pt.t_gas_k
                        ))
                        .monospace()
                        .size(10.0)
                        .color(pal.dim),
                    );
                    ui.add_space(3.0);
                    ui.label(RichText::new(&pt.citation).italics().size(10.5).color(pal.accent));
                    ui.label(RichText::new(&pt.notes).size(10.5).color(pal.fg));
                });
        }

        ui.add_space(6.0);
        ui.separator();

        // 3. T3 Analytical Solver Form
        ui.label(RichText::new("◆ T3 ANALYTICAL SOLVER").size(10.5).strong().color(pal.amber));
        ui.add_space(4.0);
        egui::Grid::new("zel_solver_grid").num_columns(2).spacing([8.0, 5.0]).show(ui, |ui| {
            ui.label(RichText::new("Reactor").size(11.0).color(pal.dim));
            egui::ComboBox::from_id_salt("zel_reactor_combo")
                .width(170.0)
                .selected_text(REACTORS[self.solver_reactor])
                .show_ui(ui, |ui| {
                    for (i, r) in REACTORS.iter().enumerate() {
                        ui.selectable_value(&mut self.solver_reactor, i, *r);
                    }
                });
            ui.end_row();

            ui.label(RichText::new("p (kPa)").size(11.0).color(pal.dim));
            ui.add(egui::DragValue::new(&mut self.solver_p_kpa).speed(1.0).range(1.0..=500.0).suffix(" kPa"));
            ui.end_row();

            ui.label(RichText::new("N₂ frac").size(11.0).color(pal.dim));
            ui.add(egui::DragValue::new(&mut self.solver_n2_frac).speed(0.01).range(0.05..=0.95));
            ui.end_row();

            ui.label(RichText::new("E/N (Td)").size(11.0).color(pal.dim));
            ui.add(egui::DragValue::new(&mut self.solver_en_td).speed(1.0).range(5.0..=400.0).suffix(" Td"));
            ui.end_row();

            ui.label(RichText::new("T gas (K)").size(11.0).color(pal.dim));
            ui.add(egui::DragValue::new(&mut self.solver_t_gas_k).speed(25.0).range(300.0..=6000.0).suffix(" K"));
            ui.end_row();
        });

        ui.add_space(6.0);
        if ui
            .add(
                egui::Button::new(RichText::new("◆ Solve & Plot Diamond").strong().size(12.0).color(Color32::from_rgb(16, 18, 22)))
                    .fill(pal.amber)
                    .min_size(Vec2::new(ui.available_width(), 28.0))
                    .corner_radius(CornerRadius::same(6)),
            )
            .clicked()
        {
            let _pt = self.run_local_solver();
            let payload = serde_json::json!({
                "reactor": REACTORS[self.solver_reactor],
                "p_kpa": self.solver_p_kpa,
                "n2_frac": self.solver_n2_frac,
                "e_over_n_td": self.solver_en_td,
                "t_gas_k": self.solver_t_gas_k,
            });
            self.sync_5056(ui.ctx().clone(), Some(payload));
        }
    }
}

fn draw_dashed(p: &Painter, a: Pos2, b: Pos2, stroke: Stroke, dash: f32, gap: f32) {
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
