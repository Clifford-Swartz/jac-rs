use crate::context::PanelContext;
use egui::{Color32, CornerRadius, CursorIcon, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use jac_core::types::PanelId;

#[derive(Default)]
pub struct ProjectsPanel;

#[derive(Clone, Copy)]
enum ProjectIcon {
    Scroll,
    Sliders,
    Flask,
    Cube,
    Board,
    Chart,
}

struct ProjectCardDef {
    name: &'static str,
    desc: &'static str,
    tags: &'static [(&'static str, bool)],
    icon: ProjectIcon,
    panel: PanelId,
}

const PROJECTS: &[ProjectCardDef] = &[
    ProjectCardDef {
        name: "Vesuvius Challenge",
        desc: "Read the carbonized Herculaneum scroll — normal-averaged ink, seam-reader loop.",
        tags: &[("reader", true), ("scroll", false)],
        icon: ProjectIcon::Scroll,
        panel: PanelId::Vesuvius,
    },
    ProjectCardDef {
        name: "Steering & Surgery",
        desc: "Control-vector personality mixer + neuron-level attribution and editing.",
        tags: &[("open", false), ("neuro", false)],
        icon: ProjectIcon::Sliders,
        panel: PanelId::Neuro,
    },
    ProjectCardDef {
        name: "Zeldovich",
        desc: "Plasma N₂-fixation research — provenance-tiered experiment ledger + solver.",
        tags: &[("open", false), ("plasma", false)],
        icon: ProjectIcon::Flask,
        panel: PanelId::Zeldovich,
    },
    ProjectCardDef {
        name: "CAD",
        desc: "Parametric modelling — build, inspect, and export STL/GLTF assemblies.",
        tags: &[("open", false), ("3d", false)],
        icon: ProjectIcon::Cube,
        panel: PanelId::Cad,
    },
    ProjectCardDef {
        name: "PCB",
        desc: "Place footprints, route traces, fabricate — schematic to finished board.",
        tags: &[("open", false), ("kicad", false)],
        icon: ProjectIcon::Board,
        panel: PanelId::Pcb,
    },
    ProjectCardDef {
        name: "Stocks",
        desc: "Watchlist tracking, live price strips, and market readout.",
        tags: &[("open", false), ("market", false)],
        icon: ProjectIcon::Chart,
        panel: PanelId::Stocks,
    },
];

impl ProjectsPanel {
    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail_w = ui.available_width();
                let max_w = 1040.0f32;
                let content_w = (avail_w - 48.0).min(max_w).max(240.0);
                let side_pad = ((avail_w - content_w) * 0.5).max(24.0);

                ui.add_space(28.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(side_pad);
                    ui.vertical(|ui| {
                        ui.set_width(content_w);

                        // Header
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("JAC · HOME BASE")
                                        .monospace()
                                        .size(10.5)
                                        .color(pal.accent),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Projects")
                                        .size(26.0)
                                        .strong()
                                        .color(pal.fg),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("The work I actually care about — jump straight in.")
                                        .size(13.5)
                                        .color(pal.dim),
                                );
                            });

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Max),
                                |ui| {
                                    egui::Frame::NONE
                                        .fill(pal.surface)
                                        .stroke(Stroke::new(1.0, pal.border))
                                        .corner_radius(CornerRadius::same(99))
                                        .inner_margin(Margin::symmetric(10, 4))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(format!("{} projects", PROJECTS.len()))
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(pal.dim),
                                            );
                                        });
                                },
                            );
                        });

                        ui.add_space(22.0);

                        // Responsive card grid
                        let grid_w = content_w.max(240.0);
                        let gap = 14.0f32;
                        let cols = ((grid_w + gap) / 280.0).floor().clamp(1.0, 3.0) as usize;
                        let card_w = ((grid_w - gap * (cols as f32 - 1.0)) / cols as f32).max(200.0);
                        let card_h = 172.0f32;

                        for row in PROJECTS.chunks(cols) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for proj in row {
                                    if draw_project_card(ui, pal, proj, Vec2::new(card_w, card_h)) {
                                        ctx.open_panel = Some(proj.panel);
                                    }
                                }
                            });
                            ui.add_space(gap);
                        }

                        ui.add_space(16.0);
                        ui.label(
                            RichText::new("Click any card to open its native workbench tab.")
                                .monospace()
                                .size(11.0)
                                .color(pal.dim),
                        );
                    });
                });
                ui.add_space(40.0);
            });
    }
}

fn draw_project_card(
    ui: &mut Ui,
    pal: &jac_ui::theme::JacPalette,
    proj: &ProjectCardDef,
    size: Vec2,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let bg = if hovered { pal.surface_hover } else { pal.surface };
    let border_col = if hovered {
        pal.accent.gamma_multiply(0.65).lerp_to_gamma(pal.border, 0.35)
    } else {
        pal.border
    };

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(13), bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(13),
        Stroke::new(1.0, border_col),
        egui::StrokeKind::Inside,
    );

    if hovered {
        let glow_rect = Rect::from_min_max(
            Pos2::new(rect.left() + 12.0, rect.top()),
            Pos2::new(rect.right() - 12.0, rect.top() + 2.0),
        );
        painter.rect_filled(glow_rect, CornerRadius::same(2), pal.accent.gamma_multiply(0.7));
    }

    let inner = rect.shrink2(Vec2::new(16.0, 15.0));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );

    // Icon badge
    let icon_rect = child.allocate_exact_size(Vec2::splat(36.0), Sense::empty()).0;
    let icon_bg = pal.accent.gamma_multiply(0.15).lerp_to_gamma(bg, 0.35);
    child
        .painter()
        .rect_filled(icon_rect, CornerRadius::same(9), icon_bg);
    paint_icon(child.painter(), icon_rect.center(), proj.icon, pal.accent, bg);

    child.add_space(10.0);
    child.add(
        egui::Label::new(RichText::new(proj.name).size(15.0).strong().color(pal.fg))
            .selectable(false),
    );
    child.add_space(4.0);
    child.add(
        egui::Label::new(RichText::new(proj.desc).size(12.2).color(pal.dim))
            .selectable(false),
    );

    // Bottom tag row pinned near bottom of card
    let bottom_rect = Rect::from_min_max(
        Pos2::new(inner.left(), inner.bottom() - 22.0),
        inner.max,
    );
    let mut bottom = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(bottom_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );

    for &(tag, is_live) in proj.tags {
        let (txt_col, st_col) = if is_live {
            (
                pal.accent,
                pal.accent.gamma_multiply(0.45).lerp_to_gamma(pal.border, 0.4),
            )
        } else {
            (pal.dim, pal.border)
        };
        egui::Frame::NONE
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, st_col))
            .corner_radius(CornerRadius::same(5))
            .inner_margin(Margin::symmetric(6, 2))
            .show(&mut bottom, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(tag.to_uppercase())
                            .monospace()
                            .size(9.5)
                            .color(txt_col),
                    )
                    .selectable(false),
                );
            });
    }

    bottom.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.add(
            egui::Label::new(
                RichText::new("→")
                    .size(14.5)
                    .color(if hovered { pal.accent } else { pal.dim.gamma_multiply(0.5) }),
            )
            .selectable(false),
        );
    });

    resp.clicked()
}

fn paint_icon(painter: &egui::Painter, c: Pos2, icon: ProjectIcon, col: Color32, fill_bg: Color32) {
    let s = Stroke::new(1.5, col);
    match icon {
        ProjectIcon::Scroll => {
            let r = Rect::from_center_size(c, Vec2::new(14.0, 16.0));
            painter.rect_stroke(r, CornerRadius::same(3), s, egui::StrokeKind::Middle);
            painter.line_segment([Pos2::new(c.x - 3.5, c.y - 3.0), Pos2::new(c.x + 3.5, c.y - 3.0)], s);
            painter.line_segment([Pos2::new(c.x - 3.5, c.y + 0.5), Pos2::new(c.x + 3.5, c.y + 0.5)], s);
            painter.line_segment([Pos2::new(c.x - 3.5, c.y + 4.0), Pos2::new(c.x + 1.5, c.y + 4.0)], s);
        }
        ProjectIcon::Sliders => {
            painter.line_segment([Pos2::new(c.x - 8.0, c.y - 3.5), Pos2::new(c.x + 8.0, c.y - 3.5)], s);
            painter.circle(Pos2::new(c.x - 2.5, c.y - 3.5), 2.5, fill_bg, s);
            painter.line_segment([Pos2::new(c.x - 8.0, c.y + 3.5), Pos2::new(c.x + 8.0, c.y + 3.5)], s);
            painter.circle(Pos2::new(c.x + 3.0, c.y + 3.5), 2.5, fill_bg, s);
        }
        ProjectIcon::Flask => {
            let pts = vec![
                Pos2::new(c.x - 2.5, c.y - 7.5),
                Pos2::new(c.x - 2.5, c.y - 2.0),
                Pos2::new(c.x - 7.0, c.y + 6.5),
                Pos2::new(c.x + 7.0, c.y + 6.5),
                Pos2::new(c.x + 2.5, c.y - 2.0),
                Pos2::new(c.x + 2.5, c.y - 7.5),
            ];
            painter.add(egui::Shape::line(pts, s));
            painter.line_segment([Pos2::new(c.x - 4.0, c.y - 7.5), Pos2::new(c.x + 4.0, c.y - 7.5)], s);
            painter.line_segment([Pos2::new(c.x - 4.5, c.y + 2.5), Pos2::new(c.x + 4.5, c.y + 2.5)], s);
        }
        ProjectIcon::Cube => {
            let top = Pos2::new(c.x, c.y - 8.0);
            let lt = Pos2::new(c.x - 7.5, c.y - 3.5);
            let rt = Pos2::new(c.x + 7.5, c.y - 3.5);
            let mid = Pos2::new(c.x, c.y + 0.5);
            let lb = Pos2::new(c.x - 7.5, c.y + 4.5);
            let rb = Pos2::new(c.x + 7.5, c.y + 4.5);
            let bot = Pos2::new(c.x, c.y + 8.5);
            painter.add(egui::Shape::closed_line(vec![top, rt, rb, bot, lb, lt], s));
            painter.line_segment([lt, mid], s);
            painter.line_segment([rt, mid], s);
            painter.line_segment([mid, bot], s);
        }
        ProjectIcon::Board => {
            let r = Rect::from_center_size(c, Vec2::splat(16.0));
            painter.rect_stroke(r, CornerRadius::same(3), s, egui::StrokeKind::Middle);
            painter.circle_filled(Pos2::new(c.x - 3.5, c.y - 3.5), 1.8, col);
            painter.circle_filled(Pos2::new(c.x + 3.5, c.y + 3.5), 1.8, col);
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - 3.5, c.y - 3.5),
                    Pos2::new(c.x + 3.5, c.y - 3.5),
                    Pos2::new(c.x + 3.5, c.y + 3.5),
                ],
                s,
            ));
        }
        ProjectIcon::Chart => {
            painter.line_segment([Pos2::new(c.x - 7.5, c.y + 6.5), Pos2::new(c.x + 7.5, c.y + 6.5)], s);
            painter.line_segment([Pos2::new(c.x - 4.5, c.y + 6.5), Pos2::new(c.x - 4.5, c.y + 0.5)], s);
            painter.line_segment([Pos2::new(c.x, c.y + 6.5), Pos2::new(c.x, c.y - 5.5)], s);
            painter.line_segment([Pos2::new(c.x + 4.5, c.y + 6.5), Pos2::new(c.x + 4.5, c.y - 2.0)], s);
        }
    }
}
