pub mod browser;
pub mod cad;
pub mod capture;
pub mod context;
pub mod mcp;
pub mod models;
pub mod music;
pub mod neuro;
pub mod pcb;
pub mod pcb_3d;
pub mod projects;
pub mod schematic;
pub mod settings;
pub mod setup;
pub mod sim;
pub mod sim_bench;
pub mod sim_code;
pub mod sim_hw;
pub mod stocks;
pub mod vesuvius;
pub mod workflow;
pub mod zeldovich;

pub use context::PanelContext;

use egui::{CornerRadius, RichText, Stroke, Vec2};
use jac_core::types::PanelId;
use jac_ui::icons::{paint_icon, Icon};
use jac_ui::theme::JacPalette;

#[derive(Default)]
pub struct PanelDeck {
    pub browser: browser::BrowserPanel,
    pub projects: projects::ProjectsPanel,
    pub models: models::ModelsPanel,
    pub mcp: mcp::McpPanel,
    pub settings: settings::SettingsPanel,
    pub setup: setup::SetupPanel,
    pub neuro: neuro::NeuroPanel,
    pub workflow: workflow::WorkflowPanel,
    pub music: music::MusicPanel,
    pub capture: capture::CapturePanel,
    pub pcb: pcb::PcbPanel,
    pub schematic: schematic::SchematicPanel,
    pub sim: sim::SimulatorPanel,
    pub cad: cad::CadPanel,
    pub stocks: stocks::StocksPanel,
    pub zeldovich: zeldovich::ZeldovichPanel,
    pub vesuvius: vesuvius::VesuviusPanel,
}

impl PanelDeck {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ui(&mut self, id: PanelId, ui: &mut egui::Ui, ctx: &mut PanelContext<'_>) {
        match id {
            PanelId::Chat => {}
            PanelId::Browser => self.browser.ui(ui, ctx),
            PanelId::Projects => self.projects.ui(ui, ctx),
            PanelId::Workflow => self.workflow.ui(ui, ctx),
            PanelId::Models => self.models.ui(ui, ctx),
            PanelId::Music => self.music.ui(ui, ctx),
            PanelId::Mcp => self.mcp.ui(ui, ctx),
            PanelId::Pcb => self.pcb.ui(ui, ctx),
            PanelId::Schematic => self.schematic.ui(ui, ctx),
            PanelId::Sim => self.sim.ui(ui, ctx),
            PanelId::Cad => self.cad.ui(ui, ctx),
            PanelId::Capture => self.capture.ui(ui, ctx),
            PanelId::Stocks => self.stocks.ui(ui, ctx),
            PanelId::Neuro => self.neuro.ui(ui, ctx),
            PanelId::Zeldovich => self.zeldovich.ui(ui, ctx),
            PanelId::Vesuvius => self.vesuvius.ui(ui, ctx),
            PanelId::Setup => self.setup.ui(ui, ctx),
            PanelId::Settings => self.settings.ui(ui, ctx),
        }
    }

    /// Whisper-quiet corner mini-music pill:
    /// - Idle: tiny 30×30 circular obsidian icon button (matching Electron JAC)
    /// - Playing: compact transport bar with open button
    pub fn mini_music_ui(&mut self, ui: &mut egui::Ui, pal: &JacPalette) -> bool {
        let playing = self.music.is_playing();
        let mut open_music = false;

        if !playing {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::click());
            let bg = if resp.hovered() { pal.surface_hover } else { pal.surface };
            let brd = if resp.hovered() { pal.border_strong } else { pal.border };
            ui.painter().circle_filled(rect.center(), 15.0, bg);
            ui.painter()
                .circle_stroke(rect.center(), 15.0, Stroke::new(1.0_f32, brd));
            let col = if resp.hovered() { pal.fg } else { pal.dim };
            paint_icon(ui.painter(), Icon::Music, rect.center(), 13.0, col);
            if resp.on_hover_text("Open Music studio").clicked() {
                open_music = true;
            }
            return open_music;
        }

        let frame = egui::Frame::NONE
            .fill(pal.surface)
            .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.55)))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(egui::Margin::symmetric(10, 4));

        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                self.music.mini_transport_ui(ui, pal);
                if ui
                    .add(
                        egui::Button::new(RichText::new("↗").size(11.0).color(pal.dim))
                            .fill(egui::Color32::TRANSPARENT)
                            .frame(false),
                    )
                    .on_hover_text("Open Music studio")
                    .clicked()
                {
                    open_music = true;
                }
            });
        });

        open_music
    }
}
