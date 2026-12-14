//! Native zero-GPL PDF Datasheet Viewer tab for JAC (`Windows.Data.Pdf` HiDPI rendering
//! + cached BSD-3 `pypdf` full-text search + Dark Page inversion + Ask Plato bridge).

use crate::theme::JacPalette;
use crossbeam_channel::{Receiver, Sender};
use egui::{
    Align, Color32, ColorImage, CornerRadius, FontId, Key, Layout, RichText, ScrollArea, Stroke,
    TextureHandle, TextureOptions, Ui, Vec2,
};
use jac_core::pdf::{
    extract_pdf_page_text, render_pdf_page_rgba, search_pdf_text, PdfSearchHit, RenderedPdfPage,
};
use std::collections::VecDeque;
use std::path::PathBuf;

pub enum PdfTabAction {
    /// Send a prompt referencing the active PDF page to JAC Chat.
    AskPlato(String),
}

enum PdfWorkerMsg {
    PageRendered {
        key: RenderKey,
        result: Result<RenderedPdfPage, String>,
    },
    SearchDone {
        seq: u64,
        query: String,
        result: Result<Vec<PdfSearchHit>, String>,
    },
    PageTextForPlato {
        page: usize,
        text: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RenderKey {
    page: usize,
    width_px: u32,
    dark_page: bool,
}

struct CachedPageTex {
    key: RenderKey,
    tex: TextureHandle,
    aspect: f32,
}

pub struct PdfTab {
    pub path: PathBuf,
    pub page: usize,
    pub page_count: usize,
    page_input: String,
    zoom: f32,
    fit_width: bool,
    dark_page: bool,
    search_open: bool,
    search_focus_req: bool,
    search_query: String,
    search_hits: Vec<PdfSearchHit>,
    searching: bool,
    search_seq: u64,
    pending_search: bool,
    status_msg: Option<String>,
    error_msg: Option<String>,
    in_flight: Option<RenderKey>,
    pending_render: Option<RenderKey>,
    cache: VecDeque<CachedPageTex>,
    tx: Sender<PdfWorkerMsg>,
    rx: Receiver<PdfWorkerMsg>,
    pending_action: Option<PdfTabAction>,
}

impl PdfTab {
    pub fn open(path: PathBuf, initial_page: Option<usize>) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        // Do not block the UI thread reading PDF metadata/page count synchronously;
        // the background render worker populates `page_count` and clamps `page` on arrival.
        let page = initial_page.unwrap_or(1).max(1);
        Self {
            path,
            page,
            page_count: 0,
            page_input: page.to_string(),
            zoom: 1.0,
            fit_width: true,
            dark_page: false,
            search_open: false,
            search_focus_req: false,
            search_query: String::new(),
            search_hits: Vec::new(),
            searching: false,
            search_seq: 0,
            pending_search: false,
            status_msg: None,
            error_msg: None,
            in_flight: None,
            pending_render: None,
            cache: VecDeque::new(),
            tx,
            rx,
            pending_action: None,
        }
    }

    pub fn title(&self) -> String {
        let fname = self
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Datasheet.pdf");
        format!("PDF · {fname}")
    }

    pub fn jump_to_page(&mut self, page: usize) {
        let clamped = if self.page_count > 0 {
            page.clamp(1, self.page_count)
        } else {
            page.max(1)
        };
        self.page = clamped;
        self.page_input = clamped.to_string();
        self.error_msg = None;
    }

    pub fn open_search_with(&mut self, query: &str) {
        self.search_open = true;
        self.search_query = query.to_string();
        self.pending_search = true;
    }

    fn trigger_search(&mut self, ctx: &egui::Context) {
        self.search_seq = self.search_seq.wrapping_add(1);
        let seq = self.search_seq;
        let q = self.search_query.trim().to_string();
        if q.is_empty() {
            self.search_hits.clear();
            self.searching = false;
            self.status_msg = None;
            return;
        }
        self.searching = true;
        self.status_msg = Some(format!("Indexing & searching \"{q}\"..."));
        let path = self.path.clone();
        let tx = self.tx.clone();
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let res = search_pdf_text(&path, &q, 40).map_err(|e| e.to_string());
            let _ = tx.send(PdfWorkerMsg::SearchDone {
                seq,
                query: q,
                result: res,
            });
            wake.request_repaint();
        });
    }

    fn request_render(&mut self, key: RenderKey, ctx: &egui::Context) {
        if self.cache.iter().any(|c| c.key == key) {
            if self.pending_render == Some(key) {
                self.pending_render = None;
            }
            return;
        }
        if self.in_flight == Some(key) {
            self.pending_render = None;
            return;
        }
        // Coalesce rapid page-flip / resize requests: keep at most one active render worker
        // and queue only the latest desired key to run next.
        if self.in_flight.is_some() {
            self.pending_render = Some(key);
            return;
        }
        self.in_flight = Some(key);
        self.pending_render = None;
        let path = self.path.clone();
        let tx = self.tx.clone();
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let res = render_pdf_page_rgba(&path, key.page, key.width_px, key.dark_page)
                .map_err(|e| e.to_string());
            let _ = tx.send(PdfWorkerMsg::PageRendered { key, result: res });
            wake.request_repaint();
        });
    }

    fn drain_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                PdfWorkerMsg::PageRendered { key, result } => {
                    if self.in_flight == Some(key) {
                        self.in_flight = None;
                    }
                    match result {
                        Ok(rendered) => {
                            if rendered.page_count > 0 {
                                self.page_count = rendered.page_count;
                                if self.page > self.page_count {
                                    self.page = self.page_count;
                                    self.page_input = self.page.to_string();
                                }
                            }
                            self.error_msg = None;
                            let actual_key = RenderKey {
                                page: rendered.page,
                                width_px: key.width_px,
                                dark_page: key.dark_page,
                            };
                            let img = ColorImage::from_rgba_unmultiplied(
                                [rendered.width as usize, rendered.height as usize],
                                &rendered.rgba,
                            );
                            let tex_name = format!(
                                "pdf:{}:p{}:w{}:d{}",
                                self.path.display(),
                                actual_key.page,
                                actual_key.width_px,
                                actual_key.dark_page as u8
                            );
                            let tex = ctx.load_texture(tex_name, img, TextureOptions::LINEAR);
                            let aspect = (rendered.height as f32) / (rendered.width.max(1) as f32);
                            self.cache.retain(|c| c.key != actual_key);
                            self.cache.push_back(CachedPageTex {
                                key: actual_key,
                                tex,
                                aspect,
                            });
                            while self.cache.len() > 10 {
                                self.cache.pop_front();
                            }
                        }
                        Err(err) => {
                            self.error_msg = Some(err);
                        }
                    }
                    if self.in_flight.is_none() {
                        if let Some(next_key) = self.pending_render.take() {
                            self.request_render(next_key, ctx);
                        }
                    }
                }
                PdfWorkerMsg::SearchDone { seq, query, result } => {
                    if seq == self.search_seq {
                        self.searching = false;
                        match result {
                            Ok(hits) => {
                                let n = hits.len();
                                self.status_msg = Some(if n == 0 {
                                    format!("No matches for \"{query}\"")
                                } else {
                                    format!("{n} page matches for \"{query}\"")
                                });
                                self.search_hits = hits;
                            }
                            Err(e) => {
                                self.status_msg = Some(format!("Search error: {e}"));
                            }
                        }
                    }
                }
                PdfWorkerMsg::PageTextForPlato { page, text } => {
                    let fname = self
                        .path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("datasheet.pdf");
                    let trimmed: String = text.chars().take(1800).collect();
                    let prompt = if trimmed.trim().is_empty() {
                        format!(
                            "Look at page {page} of `{fname}` (`{}`) and explain the key specs and registers on this page.",
                            self.path.display()
                        )
                    } else {
                        format!(
                            "Analyze page {page} of `{fname}`:\n\n```text\n{trimmed}\n```\n\nSummarize the key electrical/register details and how they apply to our design."
                        )
                    };
                    self.pending_action = Some(PdfTabAction::AskPlato(prompt));
                    self.status_msg = Some(format!("Sent page {page} to Chat"));
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, pal: &JacPalette) -> Option<PdfTabAction> {
        if self.pending_search {
            self.pending_search = false;
            self.trigger_search(ui.ctx());
        }
        self.drain_messages(ui.ctx());
        let mut action = self.pending_action.take();

        // Keyboard shortcuts when pointer is inside this PDF pane
        let pane_hovered = ui.rect_contains_pointer(ui.max_rect());
        if pane_hovered && !ui.ctx().wants_keyboard_input() {
            let (prev, next, find, esc, zoom_delta) = ui.input(|i| {
                let prev = i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::PageUp);
                let next = i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::PageDown);
                let find = i.modifiers.command && i.key_pressed(Key::F);
                let esc = i.key_pressed(Key::Escape);
                let zd = if i.modifiers.command && i.smooth_scroll_delta.y.abs() > 0.5 {
                    i.smooth_scroll_delta.y
                } else {
                    0.0
                };
                (prev, next, find, esc, zd)
            });
            if prev && self.page > 1 {
                self.jump_to_page(self.page - 1);
            }
            if next && (self.page_count == 0 || self.page < self.page_count) {
                self.jump_to_page(self.page + 1);
            }
            if find {
                self.search_open = true;
                self.search_focus_req = true;
            }
            if esc && self.search_open {
                self.search_open = false;
            }
            if zoom_delta.abs() > 0.5 {
                self.fit_width = false;
                let factor = if zoom_delta > 0.0 { 1.1 } else { 1.0 / 1.1 };
                self.zoom = (self.zoom * factor).clamp(0.45, 3.0);
            }
        }

        // Top Toolbar
        egui::Frame::new()
            .fill(pal.surface)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .stroke(Stroke::new(1.0_f32, pal.border))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    // PDF badge + filename
                    egui::Frame::new()
                        .fill(pal.accent.gamma_multiply(0.18))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(egui::Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("PDF")
                                    .size(10.5)
                                    .strong()
                                    .color(pal.accent),
                            );
                        });
                    let fname = self
                        .path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Datasheet.pdf");
                    ui.label(
                        RichText::new(fname)
                            .size(12.0)
                            .strong()
                            .color(pal.fg),
                    )
                    .on_hover_text(self.path.display().to_string());

                    ui.separator();

                    // Page navigation
                    if ui
                        .add_enabled(self.page > 1, egui::Button::new("◀").small())
                        .on_hover_text("Previous page (← / PgUp)")
                        .clicked()
                    {
                        self.jump_to_page(self.page - 1);
                    }

                    let page_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.page_input)
                            .desired_width(42.0)
                            .font(FontId::monospace(12.0)),
                    );
                    if page_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        if let Ok(p) = self.page_input.trim().parse::<usize>() {
                            self.jump_to_page(p);
                        } else {
                            self.page_input = self.page.to_string();
                        }
                    }
                    let total_lbl = if self.page_count > 0 {
                        format!("/ {}", self.page_count)
                    } else {
                        "/ …".to_string()
                    };
                    ui.label(RichText::new(total_lbl).size(11.5).color(pal.dim));

                    if ui
                        .add_enabled(
                            self.page_count == 0 || self.page < self.page_count,
                            egui::Button::new("▶").small(),
                        )
                        .on_hover_text("Next page (→ / PgDn)")
                        .clicked()
                    {
                        self.jump_to_page(self.page + 1);
                    }

                    ui.separator();

                    // Zoom controls
                    if ui
                        .selectable_label(self.fit_width, RichText::new("Fit").size(11.5))
                        .on_hover_text("Fit page width to pane")
                        .clicked()
                    {
                        self.fit_width = !self.fit_width;
                        if self.fit_width {
                            self.zoom = 1.0;
                        }
                    }
                    if ui.add(egui::Button::new("−").small()).clicked() {
                        self.fit_width = false;
                        self.zoom = (self.zoom / 1.15).clamp(0.45, 3.0);
                    }
                    ui.label(
                        RichText::new(format!("{}%", (self.zoom * 100.0).round() as i32))
                            .size(11.5)
                            .monospace()
                            .color(pal.dim),
                    );
                    if ui.add(egui::Button::new("+").small()).clicked() {
                        self.fit_width = false;
                        self.zoom = (self.zoom * 1.15).clamp(0.45, 3.0);
                    }

                    ui.separator();

                    // Dark Page inversion toggle
                    if ui
                        .selectable_label(
                            self.dark_page,
                            RichText::new(if self.dark_page { "🌙 Dark Page" } else { "☀ Paper" })
                                .size(11.5),
                        )
                        .on_hover_text("Invert white datasheet background for dark-mode reading")
                        .clicked()
                    {
                        self.dark_page = !self.dark_page;
                    }

                    // Search drawer toggle
                    if ui
                        .selectable_label(self.search_open, RichText::new("⌕ Search").size(11.5))
                        .on_hover_text("Search text inside PDF (Ctrl+F)")
                        .clicked()
                    {
                        self.search_open = !self.search_open;
                        if self.search_open {
                            self.search_focus_req = true;
                        }
                    }

                    // Ask Plato about current page
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("✨ Ask Plato")
                                    .size(11.5)
                                    .color(pal.accent),
                            )
                            .fill(pal.accent.gamma_multiply(0.14))
                            .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.45))),
                        )
                        .on_hover_text("Extract this page's text and send to JAC Chat")
                        .clicked()
                    {
                        let path = self.path.clone();
                        let page = self.page;
                        let tx = self.tx.clone();
                        let wake = ui.ctx().clone();
                        self.status_msg = Some(format!("Reading page {page} for Plato..."));
                        std::thread::spawn(move || {
                            let text = extract_pdf_page_text(&path, page).unwrap_or_default();
                            let _ = tx.send(PdfWorkerMsg::PageTextForPlato { page, text });
                            wake.request_repaint();
                        });
                    }

                    // Open in external viewer
                    if ui
                        .add(egui::Button::new(RichText::new("↗").size(11.5)).small())
                        .on_hover_text("Open PDF in system viewer")
                        .clicked()
                    {
                        let _ = open::that(&self.path);
                    }

                    // Always show status_msg (e.g. Ask Plato feedback) even when Search drawer is closed
                    if !self.search_open {
                        if let Some(status) = &self.status_msg {
                            ui.separator();
                            ui.label(
                                RichText::new(status)
                                    .size(11.0)
                                    .color(if self.searching { pal.accent } else { pal.dim }),
                            );
                        }
                    }
                });
            });

        // Body: optional Search Drawer on left + Page Canvas on right
        let body_avail = ui.available_size();
        ui.horizontal_top(|ui| {
            ui.set_min_height(body_avail.y.max(120.0));
            ui.spacing_mut().item_spacing.x = 0.0;

            if self.search_open {
                let drawer_w = 248.0_f32.min((body_avail.x * 0.36).max(180.0));
                egui::Frame::new()
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(drawer_w);
                        ui.set_min_height((body_avail.y - 16.0).max(100.0));
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("SEARCH DATASHEET")
                                        .size(10.5)
                                        .strong()
                                        .color(pal.dim),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("✕").clicked() {
                                        self.search_open = false;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.search_query)
                                        .hint_text("e.g. Standby, ADC, SERCOM...")
                                        .desired_width((drawer_w - 64.0).max(90.0)),
                                );
                                if self.search_focus_req {
                                    resp.request_focus();
                                    self.search_focus_req = false;
                                }
                                let enter = resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(Key::Enter));
                                if enter || ui.small_button("Go").clicked() {
                                    self.trigger_search(ui.ctx());
                                }
                            });

                            if let Some(status) = &self.status_msg {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(status)
                                        .size(11.0)
                                        .color(if self.searching { pal.accent } else { pal.dim }),
                                );
                            }
                            ui.add_space(6.0);

                            ScrollArea::vertical()
                                .id_salt(("pdf_search_hits", &self.path))
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    let hits = self.search_hits.clone();
                                    for hit in hits {
                                        let active_hit = hit.page == self.page;
                                        let bg = if active_hit {
                                            pal.accent.gamma_multiply(0.16)
                                        } else {
                                            pal.surface_hover
                                        };
                                        let r = egui::Frame::new()
                                            .fill(bg)
                                            .corner_radius(CornerRadius::same(6))
                                            .stroke(Stroke::new(
                                                1.0_f32,
                                                if active_hit { pal.accent } else { pal.border },
                                            ))
                                            .inner_margin(egui::Margin::same(6))
                                            .show(ui, |ui| {
                                                ui.set_width((drawer_w - 28.0).max(120.0));
                                                ui.vertical(|ui| {
                                                    ui.label(
                                                        RichText::new(format!("Page {}", hit.page))
                                                            .size(11.0)
                                                            .strong()
                                                            .color(pal.accent),
                                                    );
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&hit.snippet)
                                                                .size(11.0)
                                                                .color(pal.fg.gamma_multiply(0.85)),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                            });
                                        if r.response
                                            .interact(egui::Sense::click())
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            self.jump_to_page(hit.page);
                                        }
                                        ui.add_space(5.0);
                                    }
                                });
                        });
                    });
            }

            // Main PDF Page Viewport
            let canvas_bg = if self.dark_page {
                Color32::from_rgb(14, 15, 19)
            } else {
                pal.bg
            };
            egui::Frame::new()
                .fill(canvas_bg)
                .show(ui, |ui| {
                    let vp_w = ui.available_width().max(260.0);
                    let vp_h = ui.available_height().max(200.0);
                    let ppp = ui.ctx().pixels_per_point().clamp(1.0, 2.5);
                    let display_w = if self.fit_width {
                        (vp_w - 36.0).max(240.0)
                    } else {
                        (760.0 * self.zoom).clamp(260.0, 2400.0)
                    };
                    // Quantize render pixel width to 160px steps so resizing doesn't thrash WinRT
                    let raw_px = (display_w * ppp).clamp(640.0, 2560.0);
                    let bucket_px = (((raw_px / 160.0).ceil() as u32) * 160).clamp(640, 2560);
                    let desired_key = RenderKey {
                        page: self.page,
                        width_px: bucket_px,
                        dark_page: self.dark_page,
                    };

                    // Look up exact match or best fallback cached texture for this page
                    let exact = self.cache.iter().find(|c| c.key == desired_key);
                    let fallback = self
                        .cache
                        .iter()
                        .rev()
                        .find(|c| c.key.page == self.page && c.key.dark_page == self.dark_page)
                        .or_else(|| self.cache.iter().rev().find(|c| c.key.page == self.page));

                    let need_render = exact.is_none() && self.error_msg.is_none();
                    let prefetch_next = exact.is_some()
                        && self.page < self.page_count
                        && self.in_flight.is_none()
                        && !self.cache.iter().any(|c| {
                            c.key.page == self.page + 1
                                && c.key.width_px == bucket_px
                                && c.key.dark_page == self.dark_page
                        });

                    ScrollArea::both()
                        .id_salt(("pdf_canvas_scroll", &self.path))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_size(Vec2::new(vp_w, vp_h));
                            ui.vertical_centered(|ui| {
                                ui.add_space(14.0);
                                if let Some(err) = &self.error_msg {
                                    egui::Frame::new()
                                        .fill(pal.surface)
                                        .stroke(Stroke::new(1.0_f32, pal.error))
                                        .corner_radius(CornerRadius::same(8))
                                        .inner_margin(egui::Margin::same(16))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(err)
                                                    .size(12.5)
                                                    .color(pal.error),
                                            );
                                        });
                                } else if let Some(cached) = exact.or(fallback) {
                                    let img_size = Vec2::new(display_w, display_w * cached.aspect);
                                    let shadow_col = if self.dark_page {
                                        Color32::from_rgba_unmultiplied(0, 0, 0, 140)
                                    } else {
                                        Color32::from_rgba_unmultiplied(0, 0, 0, 95)
                                    };
                                    egui::Frame::new()
                                        .fill(if self.dark_page {
                                            Color32::from_rgb(20, 22, 27)
                                        } else {
                                            Color32::WHITE
                                        })
                                        .corner_radius(CornerRadius::same(3))
                                        .stroke(Stroke::new(1.0_f32, pal.border))
                                        .shadow(egui::Shadow {
                                            offset: [0, 4],
                                            blur: 14,
                                            spread: 0,
                                            color: shadow_col,
                                        })
                                        .show(ui, |ui| {
                                            ui.image((cached.tex.id(), img_size));
                                        });
                                } else {
                                    ui.add_space(80.0);
                                    ui.spinner();
                                    ui.add_space(8.0);
                                    let loading_lbl = if self.page_count > 0 {
                                        format!("Rendering page {} of {}...", self.page, self.page_count)
                                    } else {
                                        format!("Loading page {}...", self.page)
                                    };
                                    ui.label(
                                        RichText::new(loading_lbl)
                                            .size(12.5)
                                            .color(pal.dim),
                                    );
                                }
                                ui.add_space(18.0);
                            });
                        });

                    if need_render {
                        self.request_render(desired_key, ui.ctx());
                    } else if prefetch_next {
                        self.request_render(
                            RenderKey {
                                page: self.page + 1,
                                width_px: bucket_px,
                                dark_page: self.dark_page,
                            },
                            ui.ctx(),
                        );
                    }
                });
        });

        if action.is_none() {
            action = self.pending_action.take();
        }
        action
    }
}
