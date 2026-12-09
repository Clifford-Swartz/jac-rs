use crate::icons::{paint_icon, Icon};
use crate::theme::JacPalette;
use egui::{Color32, CornerRadius, RichText, Stroke, Ui, Vec2};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct DirItem {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

pub enum ExplorerAction {
    OpenFile(PathBuf),
    StartChatInFolder(PathBuf),
    CwdChanged(PathBuf),
}

pub struct ExplorerState {
    pub current_dir: PathBuf,
    pub selected: Option<PathBuf>,
    pub nav_stack: Vec<PathBuf>,
    pub entries: Vec<DirItem>,
    pub filter: String,
    pub show_hidden: bool,
}

impl ExplorerState {
    pub fn new(initial: PathBuf) -> Self {
        let dir = if initial.is_dir() {
            initial
        } else {
            dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
        };
        let mut s = Self {
            current_dir: dir,
            selected: None,
            nav_stack: Vec::new(),
            entries: Vec::new(),
            filter: String::new(),
            show_hidden: false,
        };
        s.refresh();
        s
    }

    pub fn refresh(&mut self) {
        self.entries.clear();
        let Ok(rd) = std::fs::read_dir(&self.current_dir) else {
            return;
        };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            let lower = name.to_lowercase();
            if !self.show_hidden
                && (name.starts_with('.')
                    || lower.starts_with("ntuser.dat")
                    || matches!(lower.as_str(), "desktop.ini" | "thumbs.db"))
            {
                continue;
            }
            let path = ent.path();
            // Use path.is_dir() so Windows directory symlinks and NTFS junctions resolve as folders.
            let is_dir = path.is_dir();
            self.entries.push(DirItem { name, path, is_dir });
        }
        self.entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }

    pub fn short_path(&self) -> String {
        let full = self.current_dir.to_string_lossy().to_string();
        if let Some(home) = dirs::home_dir() {
            let hs = home.to_string_lossy().to_string();
            if let Some(rest) = full.strip_prefix(&hs) {
                return format!("~{rest}");
            }
        }
        full
    }

    pub fn ui(&mut self, ui: &mut Ui, pal: &JacPalette) -> Option<ExplorerAction> {
        let mut action = None;

        // ── Slim 32px EXPLORER Header with crisp vector icons ─────────────────
        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(egui::Margin::symmetric(12, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("EXPLORER")
                            .size(10.5)
                            .strong()
                            .color(pal.dim),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if icon_btn(ui, Icon::Reveal, 13.0, pal, "Reveal in File Explorer") {
                            let target = self.selected.as_ref().unwrap_or(&self.current_dir);
                            let _ = open::that(target);
                        }
                        if icon_btn(ui, Icon::Home, 13.0, pal, "Home folder") {
                            if let Some(h) = dirs::home_dir() {
                                self.nav_stack.push(self.current_dir.clone());
                                self.current_dir = h.clone();
                                self.selected = None;
                                self.refresh();
                                action = Some(ExplorerAction::CwdChanged(h));
                            }
                        }
                        if icon_btn(ui, Icon::FolderOpen, 13.0, pal, "Open folder…") {
                            if let Some(chosen) = rfd::FileDialog::new().pick_folder() {
                                self.nav_stack.clear();
                                self.current_dir = chosen.clone();
                                self.selected = None;
                                self.refresh();
                                action = Some(ExplorerAction::CwdChanged(chosen));
                            }
                        }
                        if text_icon_btn(ui, "↻", false, pal, "Refresh folder") {
                            self.refresh();
                        }
                        if text_icon_btn(
                            ui,
                            ".*",
                            self.show_hidden,
                            pal,
                            if self.show_hidden {
                                "Hide dotfiles"
                            } else {
                                "Show hidden dotfiles"
                            },
                        ) {
                            self.show_hidden = !self.show_hidden;
                            self.refresh();
                        }
                    });
                });
            });

        // ── Subtle Breadcrumb Row ─────────────────────────────────────────────
        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let can_back = !self.nav_stack.is_empty() || self.current_dir.parent().is_some();
                    if can_back && icon_btn(ui, Icon::Back, 11.5, pal, "Up / Back") {
                        if let Some(prev) = self.nav_stack.pop() {
                            self.current_dir = prev.clone();
                            self.selected = None;
                            self.refresh();
                            action = Some(ExplorerAction::CwdChanged(prev));
                        } else if let Some(parent) = self.current_dir.parent().map(|p| p.to_path_buf()) {
                            self.current_dir = parent.clone();
                            self.selected = None;
                            self.refresh();
                            action = Some(ExplorerAction::CwdChanged(parent));
                        }
                    }
                    ui.add(
                        egui::Label::new(
                            RichText::new(self.short_path())
                                .monospace()
                                .size(10.5)
                                .color(pal.dim.gamma_multiply(0.85)),
                        )
                        .truncate(),
                    );
                });
            });

        // ── Compact Filter Input Row ──────────────────────────────────────────
        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(egui::Margin {
                left: 10,
                right: 10,
                top: 0,
                bottom: 6,
            })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let has_filter = !self.filter.is_empty();
                    let clear_w = if has_filter { 22.0 } else { 0.0 };
                    let w = (ui.available_width() - clear_w).max(60.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.filter)
                            .hint_text(RichText::new("Filter files…").size(11.0).color(pal.dim))
                            .font(egui::FontId::proportional(11.5))
                            .desired_width(w),
                    );
                    if has_filter && ui.small_button("×").on_hover_text("Clear filter").clicked() {
                        self.filter.clear();
                    }
                });
            });

        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0_f32, pal.border),
        );

        // ── File Tree List ────────────────────────────────────────────────────
        let footer_h = 54.0;
        let list_h = (ui.available_height() - footer_h).max(60.0);
        let filter_q = self.filter.trim().to_ascii_lowercase();
        egui::ScrollArea::vertical()
            .id_salt("explorer_tree_scroll")
            .max_height(list_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                let mut enter_dir: Option<PathBuf> = None;
                for ent in &self.entries {
                    if !filter_q.is_empty() && !ent.name.to_ascii_lowercase().contains(&filter_q) {
                        continue;
                    }
                    let is_sel = self.selected.as_ref() == Some(&ent.path);
                    let (icon, icon_col) = file_icon(&ent.name, ent.is_dir, pal);
                    let avail_w = ui.available_width();
                    let (row_rect, resp) = ui.allocate_exact_size(
                        Vec2::new((avail_w - 8.0).max(40.0), 24.0),
                        egui::Sense::click(),
                    );
                    let row_rect = row_rect.translate(Vec2::new(4.0, 0.0));

                    if is_sel {
                        ui.painter().rect_filled(
                            row_rect,
                            CornerRadius::same(5),
                            pal.accent.gamma_multiply(0.15),
                        );
                    } else if resp.hovered() {
                        ui.painter().rect_filled(
                            row_rect,
                            CornerRadius::same(5),
                            pal.fg.gamma_multiply(0.05),
                        );
                    }

                    // Crisp vector folder / file icon
                    let ic_center = egui::pos2(row_rect.left() + 14.0, row_rect.center().y);
                    paint_icon(ui.painter(), icon, ic_center, 12.5, icon_col);

                    let text_col = if is_sel {
                        pal.accent
                    } else if ent.is_dir {
                        pal.fg.gamma_multiply(0.92)
                    } else {
                        pal.fg.gamma_multiply(0.84)
                    };

                    // Truncated filename
                    let text_rect = egui::Rect::from_min_max(
                        egui::pos2(row_rect.left() + 26.0, row_rect.top()),
                        egui::pos2(row_rect.right() - 8.0, row_rect.bottom()),
                    );
                    let clipped = ui.painter().with_clip_rect(text_rect);
                    clipped.text(
                        egui::pos2(text_rect.left(), row_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        &ent.name,
                        egui::FontId::proportional(12.2),
                        text_col,
                    );

                    if resp.clicked() {
                        if ent.is_dir {
                            enter_dir = Some(ent.path.clone());
                        } else {
                            self.selected = Some(ent.path.clone());
                            action = Some(ExplorerAction::OpenFile(ent.path.clone()));
                        }
                    }
                }
                if let Some(d) = enter_dir {
                    self.nav_stack.push(self.current_dir.clone());
                    self.current_dir = d.clone();
                    self.selected = None;
                    self.refresh();
                    action = Some(ExplorerAction::CwdChanged(d));
                }
            });

        // ── Bottom Footer CTA ("+ Chat in folder") ────────────────────────────
        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0_f32, pal.border),
        );
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(10, 9))
            .show(ui, |ui| {
                let btn = egui::Button::new(
                    RichText::new("+  Chat in folder")
                        .size(12.0)
                        .color(pal.accent),
                )
                .fill(pal.accent.gamma_multiply(0.10))
                .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.28)))
                .corner_radius(7.0)
                .min_size(Vec2::new(ui.available_width(), 28.0));
                if ui.add(btn).clicked() {
                    let target = self
                        .selected
                        .as_ref()
                        .filter(|p| p.is_dir())
                        .cloned()
                        .unwrap_or_else(|| self.current_dir.clone());
                    action = Some(ExplorerAction::StartChatInFolder(target));
                }
            });

        action
    }
}

fn icon_btn(ui: &mut Ui, icon: Icon, size: f32, pal: &JacPalette, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(5), pal.surface_hover);
    }
    let col = if resp.hovered() { pal.fg } else { pal.dim };
    paint_icon(ui.painter(), icon, rect.center(), size, col);
    resp.on_hover_text(tip).clicked()
}

fn text_icon_btn(ui: &mut Ui, label: &str, active: bool, pal: &JacPalette, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::click());
    if active {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(5),
            pal.accent.gamma_multiply(0.18),
        );
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(5), pal.surface_hover);
    }
    let col = if active {
        pal.accent
    } else if resp.hovered() {
        pal.fg
    } else {
        pal.dim
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::monospace(11.5),
        col,
    );
    resp.on_hover_text(tip).clicked()
}

fn file_icon(name: &str, is_dir: bool, pal: &JacPalette) -> (Icon, Color32) {
    if is_dir {
        return (Icon::Folder, Color32::from_rgb(206, 168, 106));
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "rs" => (Icon::FileCode, Color32::from_rgb(222, 147, 95)),
        "py" => (Icon::FileCode, Color32::from_rgb(88, 166, 255)),
        "ts" | "tsx" => (Icon::FileCode, Color32::from_rgb(88, 166, 255)),
        "js" | "jsx" => (Icon::FileCode, Color32::from_rgb(228, 198, 86)),
        "json" | "toml" | "yaml" | "yml" => (Icon::FileJson, Color32::from_rgb(233, 185, 73)),
        "v" | "sv" | "vhd" => (Icon::FileCode, Color32::from_rgb(63, 185, 80)),
        "c" | "h" | "cpp" | "hpp" | "cs" => (Icon::FileCode, Color32::from_rgb(122, 186, 240)),
        "ps1" | "bat" | "cmd" | "sh" => (Icon::FileText, Color32::from_rgb(138, 154, 178)),
        "png" | "jpg" | "jpeg" | "webp" | "svg" | "ico" => (Icon::FileImage, Color32::from_rgb(186, 134, 212)),
        _ => (Icon::FileText, pal.dim),
    }
}
