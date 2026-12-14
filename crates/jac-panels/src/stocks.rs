use crate::context::PanelContext;
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Margin, Painter, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use jac_core::types::UiCommand;
use std::collections::HashMap;

fn is_valid_ticker(sym: &str) -> bool {
    !sym.is_empty()
        && sym.len() <= 16
        && !sym.contains("..")
        && sym
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '^' | '='))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timeframe {
    D1,
    W1,
    M1,
    M3,
    Y1,
}

impl Timeframe {
    fn label(self) -> &'static str {
        match self {
            Self::D1 => "1D",
            Self::W1 => "1W",
            Self::M1 => "1M",
            Self::M3 => "3M",
            Self::Y1 => "1Y",
        }
    }

    fn query(self) -> (&'static str, &'static str) {
        match self {
            Self::D1 => ("1d", "5m"),
            Self::W1 => ("5d", "15m"),
            Self::M1 => ("1mo", "1d"),
            Self::M3 => ("3mo", "1d"),
            Self::Y1 => ("1y", "1d"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StocksTab {
    Chart,
    Options,
}

#[derive(Debug, Clone)]
struct Candle {
    ts: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: u64,
}

#[derive(Debug, Clone)]
struct QuoteSummary {
    price: f64,
    prev_close: f64,
    currency: String,
    exchange: String,
}

impl QuoteSummary {
    fn change(&self) -> f64 {
        self.price - self.prev_close
    }
    fn change_pct(&self) -> f64 {
        if self.prev_close.abs() > 1e-6 {
            (self.price - self.prev_close) / self.prev_close * 100.0
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone)]
struct OptionRow {
    strike: f64,
    call_bid: f64,
    call_ask: f64,
    call_last: f64,
    call_vol: u64,
    call_oi: u64,
    call_iv: f64,
    put_bid: f64,
    put_ask: f64,
    put_last: f64,
    put_vol: u64,
    put_oi: u64,
    put_iv: f64,
}

#[derive(Debug, Clone)]
struct OptionsChain {
    expiry_label: String,
    spot: f64,
    is_live: bool,
    note: String,
    rows: Vec<OptionRow>,
}

enum FetchResult {
    Chart {
        symbol: String,
        tf: Timeframe,
        quote: QuoteSummary,
        candles: Vec<Candle>,
    },
    QuoteOnly {
        symbol: String,
        quote: QuoteSummary,
    },
    Options {
        symbol: String,
        chain: OptionsChain,
    },
    Error {
        symbol: String,
        message: String,
    },
}

pub struct StocksPanel {
    watchlist: Vec<String>,
    initialized_from_cfg: bool,
    new_ticker: String,
    selected: String,
    timeframe: Timeframe,
    tab: StocksTab,
    quotes: HashMap<String, QuoteSummary>,
    candles: Vec<Candle>,
    options: Option<OptionsChain>,
    loading_chart: bool,
    loading_options: bool,
    status_msg: String,
    http: reqwest::Client,
    tx: Sender<FetchResult>,
    rx: Receiver<FetchResult>,
}

impl Default for StocksPanel {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        let http = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self {
            watchlist: vec!["NVDA".into(), "AMD".into(), "MSFT".into(), "AAPL".into(), "SPY".into()],
            initialized_from_cfg: false,
            new_ticker: String::new(),
            selected: "NVDA".into(),
            timeframe: Timeframe::M1,
            tab: StocksTab::Chart,
            quotes: HashMap::new(),
            candles: Vec::new(),
            options: None,
            loading_chart: false,
            loading_options: false,
            status_msg: "Initializing watchlist...".into(),
            http,
            tx,
            rx,
        }
    }
}

impl StocksPanel {
    fn spawn_fetch_chart(&mut self, sym: &str, tf: Timeframe, egui_ctx: egui::Context) {
        if !is_valid_ticker(sym) {
            self.loading_chart = false;
            self.loading_options = false;
            self.status_msg = format!("Invalid ticker symbol: {sym}");
            return;
        }
        self.loading_chart = true;
        self.status_msg = format!("Fetching {sym} ({})...", tf.label());
        let tx = self.tx.clone();
        let client = self.http.clone();
        let symbol = sym.to_string();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
            let res = match rt {
                Ok(rt) => rt.block_on(fetch_yahoo_chart(&client, &symbol, tf)),
                Err(e) => Err(format!("Runtime error: {e}")),
            };
            match res {
                Ok((quote, candles)) => {
                    let _ = tx.send(FetchResult::Chart {
                        symbol,
                        tf,
                        quote,
                        candles,
                    });
                }
                Err(message) => {
                    let _ = tx.send(FetchResult::Error { symbol, message });
                }
            }
            egui_ctx.request_repaint();
        });
    }

    fn spawn_fetch_watchlist_quotes(&self, egui_ctx: egui::Context) {
        let syms: Vec<String> = self
            .watchlist
            .iter()
            .filter(|s| is_valid_ticker(s))
            .cloned()
            .collect();
        let tx = self.tx.clone();
        let client = self.http.clone();
        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                return;
            };
            rt.block_on(async move {
                for sym in syms {
                    if let Ok((quote, _)) = fetch_yahoo_chart(&client, &sym, Timeframe::D1).await {
                        let _ = tx.send(FetchResult::QuoteOnly { symbol: sym, quote });
                        egui_ctx.request_repaint();
                    }
                }
            });
        });
    }

    fn spawn_fetch_options(&mut self, sym: &str, spot_hint: f64, egui_ctx: egui::Context) {
        if !is_valid_ticker(sym) {
            self.loading_options = false;
            self.status_msg = format!("Invalid ticker symbol: {sym}");
            return;
        }
        self.loading_options = true;
        let tx = self.tx.clone();
        let client = self.http.clone();
        let symbol = sym.to_string();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
            let chain = match rt {
                Ok(rt) => rt.block_on(fetch_yahoo_options(&client, &symbol, spot_hint)),
                Err(_) => build_estimated_options(spot_hint, "Runtime init failed — Black-Scholes estimate"),
            };
            let _ = tx.send(FetchResult::Options { symbol, chain });
            egui_ctx.request_repaint();
        });
    }

    fn save_watchlist(&self, ctx: &PanelContext<'_>) {
        let updated = {
            let mut cfg = ctx.cfg.write();
            cfg.stock_watchlist = self.watchlist.clone();
            cfg.clone()
        };
        let _ = ctx.cmd_tx.send(UiCommand::SaveConfig(Box::new(updated)));
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;

        // First-time load from JacConfig
        if !self.initialized_from_cfg {
            self.initialized_from_cfg = true;
            let stored = ctx.cfg.read().stock_watchlist.clone();
            if !stored.is_empty() {
                self.watchlist = stored;
            }
            if !self.watchlist.contains(&self.selected) {
                if let Some(first) = self.watchlist.first() {
                    self.selected = first.clone();
                }
            }
            let sym = self.selected.clone();
            self.spawn_fetch_chart(&sym, self.timeframe, ui.ctx().clone());
            self.spawn_fetch_watchlist_quotes(ui.ctx().clone());
        }

        // Drain async results
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                FetchResult::Chart {
                    symbol,
                    tf,
                    quote,
                    candles,
                } => {
                    let spot = quote.price;
                    self.quotes.insert(symbol.clone(), quote);
                    if symbol == self.selected && tf == self.timeframe {
                        self.candles = candles;
                        self.loading_chart = false;
                        self.status_msg = format!("Loaded {} candles for {}", self.candles.len(), symbol);
                        if self.tab == StocksTab::Options {
                            self.spawn_fetch_options(&symbol, spot, ui.ctx().clone());
                        }
                    }
                }
                FetchResult::QuoteOnly { symbol, quote } => {
                    self.quotes.insert(symbol, quote);
                }
                FetchResult::Options { symbol, chain } => {
                    if symbol == self.selected {
                        self.options = Some(chain);
                        self.loading_options = false;
                    }
                }
                FetchResult::Error { symbol, message } => {
                    if symbol == self.selected {
                        self.loading_chart = false;
                        self.loading_options = false;
                        self.status_msg = format!("{symbol}: {message}");
                    }
                }
            }
        }

        let avail = ui.available_rect_before_wrap();
        let max_sw = (avail.width() * 0.40).clamp(160.0, 440.0);
        let mut side_w = jac_ui::splitter::load_split(ui, "stocks_watch_w", 210.0, 160.0, max_sw);
        let side_rect = Rect::from_min_max(avail.min, Pos2::new(avail.min.x + side_w, avail.max.y));
        let main_rect = Rect::from_min_max(Pos2::new(side_rect.max.x, avail.min.y), avail.max);

        // Left Watchlist Sidebar
        ui.painter().rect_filled(side_rect, CornerRadius::ZERO, pal.chrome);
        let mut side_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(side_rect.shrink2(Vec2::new(8.0, 8.0)))
                .layout(egui::Layout::top_down(egui::Align::LEFT)),
        );
        self.paint_watchlist(&mut side_ui, ctx);

        // Right Main Area (Header + Chart / Options)
        let mut main_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(main_rect.shrink2(Vec2::new(10.0, 8.0)))
                .layout(egui::Layout::top_down(egui::Align::LEFT)),
        );
        self.paint_main_area(&mut main_ui, pal);

        if jac_ui::splitter::v_splitter(
            ui,
            "stocks_watch_split",
            side_rect.max.x,
            side_rect.y_range(),
            &mut side_w,
            210.0,
            160.0,
            max_sw,
            false,
            pal,
        ) {
            jac_ui::splitter::store_split(ui, "stocks_watch_w", side_w);
        }
    }

    fn paint_watchlist(&mut self, ui: &mut Ui, ctx: &PanelContext<'_>) {
        let pal = ctx.pal;
        ui.horizontal(|ui| {
            ui.label(RichText::new("WATCHLIST").size(10.5).strong().color(pal.dim));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("↻").on_hover_text("Refresh quotes").clicked() {
                    let sym = self.selected.clone();
                    self.spawn_fetch_chart(&sym, self.timeframe, ui.ctx().clone());
                    self.spawn_fetch_watchlist_quotes(ui.ctx().clone());
                }
            });
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let te = ui.add(
                egui::TextEdit::singleline(&mut self.new_ticker)
                    .hint_text("Add ticker...")
                    .desired_width(ui.available_width() - 34.0),
            );
            let submitted = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.small_button("+").clicked() || submitted {
                let sym = self.new_ticker.trim().to_uppercase();
                if sym.is_empty() {
                    // ignore empty submit
                } else if !is_valid_ticker(&sym) {
                    self.status_msg = format!("Invalid ticker '{sym}' (use A-Z, 0-9, ., -, ^, =)");
                } else if !self.watchlist.contains(&sym) {
                    self.watchlist.push(sym.clone());
                    self.save_watchlist(ctx);
                    self.selected = sym.clone();
                    self.options = None;
                    self.spawn_fetch_chart(&sym, self.timeframe, ui.ctx().clone());
                } else {
                    self.selected = sym.clone();
                    self.options = None;
                    self.spawn_fetch_chart(&sym, self.timeframe, ui.ctx().clone());
                }
                self.new_ticker.clear();
            }
        });

        ui.add_space(6.0);
        ui.separator();

        let mut select_sym: Option<String> = None;
        let mut remove_sym: Option<String> = None;

        ScrollArea::vertical().id_salt("stocks_wl_scroll").show(ui, |ui| {
            for sym in &self.watchlist {
                let is_sel = *sym == self.selected;
                let quote = self.quotes.get(sym);
                let mut removed_this = false;
                let card_resp = egui::Frame::NONE
                    .fill(if is_sel { pal.accent.gamma_multiply(0.18) } else { pal.surface })
                    .stroke(Stroke::new(1.0, if is_sel { pal.accent } else { pal.border }))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(RichText::new(sym).strong().size(12.5))
                                    .selectable(false),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if self.watchlist.len() > 1
                                    && ui.small_button("×").on_hover_text("Remove").clicked()
                                {
                                    remove_sym = Some(sym.clone());
                                    removed_this = true;
                                }
                                if let Some(q) = quote {
                                    let pct = q.change_pct();
                                    let col = if pct >= 0.0 { pal.success } else { pal.error };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("{:+.2}%", pct))
                                                .monospace()
                                                .size(10.5)
                                                .color(col),
                                        )
                                        .selectable(false),
                                    );
                                }
                            });
                        });
                        if let Some(q) = quote {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("${:.2}", q.price))
                                        .monospace()
                                        .size(11.5)
                                        .color(pal.fg),
                                )
                                .selectable(false),
                            );
                        } else {
                            ui.add(
                                egui::Label::new(RichText::new("--").size(10.5).color(pal.dim))
                                    .selectable(false),
                            );
                        }
                    })
                    .response
                    .interact(Sense::click());
                if card_resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if card_resp.clicked() && !removed_this {
                    select_sym = Some(sym.clone());
                }
                ui.add_space(4.0);
            }
        });

        if let Some(sym) = remove_sym {
            self.watchlist.retain(|s| s != &sym);
            self.save_watchlist(ctx);
            if self.selected == sym {
                if let Some(first) = self.watchlist.first().cloned() {
                    select_sym = Some(first);
                }
            }
        }
        if let Some(sym) = select_sym {
            self.selected = sym.clone();
            self.options = None;
            self.spawn_fetch_chart(&sym, self.timeframe, ui.ctx().clone());
        }
    }

    fn paint_main_area(&mut self, ui: &mut Ui, pal: &jac_ui::theme::JacPalette) {
        // Header: Symbol, Live Price, Change, Timeframe, Chart | Options tabs
        let quote = self.quotes.get(&self.selected).cloned();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&self.selected).strong().size(20.0).color(pal.fg));
            if let Some(q) = &quote {
                ui.label(RichText::new(format!("${:.2}", q.price)).strong().monospace().size(18.0));
                let chg = q.change();
                let pct = q.change_pct();
                let col = if chg >= 0.0 { pal.success } else { pal.error };
                ui.label(
                    RichText::new(format!("{:+.2} ({:+.2}%)", chg, pct))
                        .monospace()
                        .size(12.5)
                        .color(col),
                );
                if !q.exchange.is_empty() {
                    ui.label(RichText::new(format!("{} · {}", q.exchange, q.currency)).size(10.5).color(pal.dim));
                }
            }
            if self.loading_chart || self.loading_options {
                ui.spinner();
            }
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            // Tabs: Chart | Options
            for (tab, lbl) in [(StocksTab::Chart, "Chart"), (StocksTab::Options, "Options")] {
                let active = self.tab == tab;
                if ui
                    .add(
                        egui::Button::new(RichText::new(lbl).size(11.5).strong().color(if active { Color32::WHITE } else { pal.fg }))
                            .fill(if active { pal.accent } else { pal.surface })
                            .corner_radius(CornerRadius::same(5)),
                    )
                    .clicked()
                {
                    self.tab = tab;
                    if tab == StocksTab::Options && self.options.is_none() {
                        let spot = self.quotes.get(&self.selected).map(|q| q.price).unwrap_or(100.0);
                        let sym = self.selected.clone();
                        self.spawn_fetch_options(&sym, spot, ui.ctx().clone());
                    }
                }
            }

            ui.separator();

            // Timeframes
            for tf in [Timeframe::D1, Timeframe::W1, Timeframe::M1, Timeframe::M3, Timeframe::Y1] {
                let active = self.timeframe == tf;
                if ui
                    .add(
                        egui::Button::new(RichText::new(tf.label()).size(11.0).color(if active { Color32::WHITE } else { pal.fg }))
                            .fill(if active { pal.violet } else { pal.surface })
                            .corner_radius(CornerRadius::same(5)),
                    )
                    .clicked()
                {
                    self.timeframe = tf;
                    let sym = self.selected.clone();
                    self.spawn_fetch_chart(&sym, tf, ui.ctx().clone());
                }
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(&self.status_msg).size(10.5).color(pal.dim));
            });
        });

        ui.add_space(6.0);
        ui.separator();

        match self.tab {
            StocksTab::Chart => self.paint_candlestick_chart(ui, pal),
            StocksTab::Options => self.paint_options_chain(ui, pal),
        }
    }

    fn paint_candlestick_chart(&self, ui: &mut Ui, pal: &jac_ui::theme::JacPalette) {
        let avail = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(avail, Sense::hover());
        let p = ui.painter_at(avail);
        p.rect_filled(avail, CornerRadius::same(6), pal.tool_bg);
        p.rect_stroke(avail, CornerRadius::same(6), Stroke::new(1.0, pal.border), StrokeKind::Inside);

        if self.candles.is_empty() {
            p.text(
                avail.center(),
                Align2::CENTER_CENTER,
                if self.loading_chart {
                    "Fetching OHLC candles from Yahoo Finance..."
                } else {
                    "No candle data available (check connection or symbol)"
                },
                FontId::proportional(13.0),
                pal.dim,
            );
            return;
        }

        let right_axis_w = 64.0;
        let bottom_axis_h = 24.0;
        let top_pad = 28.0;
        let left_pad = 10.0;
        let plot = Rect::from_min_max(
            Pos2::new(avail.min.x + left_pad, avail.min.y + top_pad),
            Pos2::new(avail.max.x - right_axis_w, avail.max.y - bottom_axis_h),
        );
        if plot.width() < 40.0 || plot.height() < 60.0 {
            return;
        }

        let price_h = plot.height() * 0.76;
        let price_rect = Rect::from_min_max(plot.min, Pos2::new(plot.max.x, plot.min.y + price_h));
        let vol_rect = Rect::from_min_max(Pos2::new(plot.min.x, price_rect.max.y + 6.0), plot.max);

        let mut pmin = f64::MAX;
        let mut pmax = f64::MIN;
        let mut vmax = 1u64;
        for c in &self.candles {
            pmin = pmin.min(c.low);
            pmax = pmax.max(c.high);
            vmax = vmax.max(c.volume);
        }
        let span = (pmax - pmin).max(pmin * 0.01).max(0.01);
        pmin -= span * 0.05;
        pmax += span * 0.05;

        let y_for_price = |price: f64| -> f32 {
            let t = ((price - pmin) / (pmax - pmin)).clamp(0.0, 1.0) as f32;
            price_rect.max.y - t * price_rect.height()
        };

        // Horizontal price grid + right-axis labels
        let grid_lines = 5;
        for i in 0..=grid_lines {
            let frac = i as f64 / grid_lines as f64;
            let pr = pmin + (pmax - pmin) * frac;
            let y = y_for_price(pr);
            p.hline(
                price_rect.x_range(),
                y,
                Stroke::new(1.0, pal.border.gamma_multiply(0.65)),
            );
            p.text(
                Pos2::new(price_rect.max.x + 6.0, y),
                Align2::LEFT_CENTER,
                format!("{:.2}", pr),
                FontId::monospace(10.0),
                pal.dim,
            );
        }

        // Candles + volume bars
        let n = self.candles.len();
        let step_x = plot.width() / n.max(1) as f32;
        let body_w = (step_x * 0.66).clamp(1.5, 14.0);

        for (i, c) in self.candles.iter().enumerate() {
            let cx = plot.min.x + (i as f32 + 0.5) * step_x;
            let up = c.close >= c.open;
            let col = if up { pal.success } else { pal.error };

            let yh = y_for_price(c.high);
            let yl = y_for_price(c.low);
            let yo = y_for_price(c.open);
            let yc = y_for_price(c.close);

            p.line_segment([Pos2::new(cx, yh), Pos2::new(cx, yl)], Stroke::new(1.1, col));
            let top = yo.min(yc);
            let bot = yo.max(yc).max(top + 1.2);
            let body = Rect::from_min_max(Pos2::new(cx - body_w * 0.5, top), Pos2::new(cx + body_w * 0.5, bot));
            p.rect_filled(body, CornerRadius::same(1), col);

            // Volume bar
            let vf = (c.volume as f32 / vmax as f32).clamp(0.0, 1.0);
            let vh = vf * vol_rect.height();
            let vrect = Rect::from_min_max(
                Pos2::new(cx - body_w * 0.45, vol_rect.max.y - vh),
                Pos2::new(cx + body_w * 0.45, vol_rect.max.y),
            );
            p.rect_filled(vrect, CornerRadius::ZERO, col.gamma_multiply(0.36));
        }

        // Bottom time ticks
        let tick_count = 6.min(n);
        if tick_count >= 2 {
            for k in 0..tick_count {
                let idx = k * (n - 1) / (tick_count - 1);
                let cx = plot.min.x + (idx as f32 + 0.5) * step_x;
                let ts = self.candles[idx].ts;
                let lbl = format_ts(ts, self.timeframe == Timeframe::D1);
                p.text(Pos2::new(cx, avail.max.y - 10.0), Align2::CENTER_CENTER, lbl, FontId::monospace(9.5), pal.dim);
            }
        }

        // Hover crosshair + OHLC readout
        let hovered_candle = if let Some(hp) = resp.hover_pos() {
            if plot.contains(hp) {
                let idx = (((hp.x - plot.min.x) / step_x).floor() as isize).clamp(0, (n - 1) as isize) as usize;
                let cx = plot.min.x + (idx as f32 + 0.5) * step_x;
                let cross_col = pal.dim.gamma_multiply(0.8);
                draw_dashed_line(&p, Pos2::new(cx, plot.min.y), Pos2::new(cx, plot.max.y), Stroke::new(1.0, cross_col), 4.0, 3.0);
                if hp.y >= price_rect.min.y && hp.y <= price_rect.max.y {
                    draw_dashed_line(&p, Pos2::new(price_rect.min.x, hp.y), Pos2::new(price_rect.max.x, hp.y), Stroke::new(1.0, cross_col), 4.0, 3.0);
                    let hp_price = pmin + ((price_rect.max.y - hp.y) / price_rect.height()) as f64 * (pmax - pmin);
                    let tag = Rect::from_min_size(Pos2::new(price_rect.max.x + 2.0, hp.y - 9.0), Vec2::new(right_axis_w - 4.0, 18.0));
                    p.rect_filled(tag, CornerRadius::same(3), pal.accent);
                    p.text(tag.center(), Align2::CENTER_CENTER, format!("{:.2}", hp_price), FontId::monospace(9.5), Color32::WHITE);
                }
                Some(&self.candles[idx])
            } else {
                None
            }
        } else {
            None
        };

        let readout_c = hovered_candle.or_else(|| self.candles.last());
        if let Some(c) = readout_c {
            let txt = format!(
                "{}   O:{:.2}  H:{:.2}  L:{:.2}  C:{:.2}   Vol:{}",
                format_ts(c.ts, self.timeframe == Timeframe::D1),
                c.open,
                c.high,
                c.low,
                c.close,
                format_vol(c.volume)
            );
            p.text(
                Pos2::new(avail.min.x + 12.0, avail.min.y + 13.0),
                Align2::LEFT_CENTER,
                txt,
                FontId::monospace(10.8),
                pal.fg,
            );
        }
    }

    fn paint_options_chain(&mut self, ui: &mut Ui, pal: &jac_ui::theme::JacPalette) {
        let Some(chain) = self.options.clone() else {
            ui.centered_and_justified(|ui| {
                if self.loading_options || self.loading_chart {
                    ui.label(RichText::new("Loading options chain...").color(pal.dim));
                } else {
                    ui.vertical_centered(|ui| {
                        let msg = if self.status_msg.is_empty() {
                            "Options chain unavailable."
                        } else {
                            self.status_msg.as_str()
                        };
                        ui.label(RichText::new(msg).color(pal.dim));
                        ui.add_space(6.0);
                        if ui.button("↻ Retry Options").clicked() {
                            let spot = self
                                .quotes
                                .get(&self.selected)
                                .map(|q| q.price)
                                .unwrap_or(100.0);
                            let sym = self.selected.clone();
                            self.spawn_fetch_options(&sym, spot, ui.ctx().clone());
                        }
                    });
                }
            });
            return;
        };

        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Expiry: {}", chain.expiry_label)).strong().size(11.5));
            ui.label(RichText::new(format!("Spot: ${:.2}", chain.spot)).monospace().size(11.5).color(pal.accent));
            ui.label(
                RichText::new(if chain.is_live { "● Live Yahoo Chain" } else { &chain.note })
                    .size(10.5)
                    .color(if chain.is_live { pal.success } else { pal.amber }),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("↻ Reload Chain").clicked() {
                    let sym = self.selected.clone();
                    self.spawn_fetch_options(&sym, chain.spot, ui.ctx().clone());
                }
            });
        });
        ui.add_space(4.0);

        // Find ATM strike index
        let atm_idx = chain
            .rows
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (a.strike - chain.spot).abs().total_cmp(&(b.strike - chain.spot).abs()))
            .map(|(i, _)| i);

        ScrollArea::both().id_salt("stocks_options_scroll").show(ui, |ui| {
            egui::Grid::new("options_chain_grid")
                .striped(false)
                .spacing([8.0, 3.0])
                .min_col_width(52.0)
                .show(ui, |ui| {
                    // Header
                    for hdr in [
                        "C.IV%", "C.OI", "C.Vol", "C.Bid", "C.Ask", "C.Last",
                        "STRIKE",
                        "P.Last", "P.Bid", "P.Ask", "P.Vol", "P.OI", "P.IV%",
                    ] {
                        let c = if hdr == "STRIKE" {
                            pal.amber
                        } else if hdr.starts_with("C.") {
                            pal.success
                        } else {
                            pal.error
                        };
                        ui.label(RichText::new(hdr).strong().monospace().size(10.5).color(c));
                    }
                    ui.end_row();

                    for (idx, r) in chain.rows.iter().enumerate() {
                        let is_atm = atm_idx == Some(idx);
                        let call_itm = r.strike < chain.spot;
                        let put_itm = r.strike > chain.spot;

                        let cell = |ui: &mut Ui, txt: String, bg: Color32, fg: Color32| {
                            egui::Frame::NONE
                                .fill(bg)
                                .inner_margin(Margin::symmetric(4, 2))
                                .corner_radius(CornerRadius::same(3))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(txt).monospace().size(10.5).color(fg));
                                });
                        };

                        let c_bg = if is_atm {
                            pal.amber.gamma_multiply(0.18)
                        } else if call_itm {
                            pal.success.gamma_multiply(0.12)
                        } else {
                            Color32::TRANSPARENT
                        };
                        let p_bg = if is_atm {
                            pal.amber.gamma_multiply(0.18)
                        } else if put_itm {
                            pal.error.gamma_multiply(0.12)
                        } else {
                            Color32::TRANSPARENT
                        };
                        let s_bg = if is_atm { pal.amber.gamma_multiply(0.32) } else { pal.surface };

                        cell(ui, format!("{:.1}%", r.call_iv * 100.0), c_bg, pal.dim);
                        cell(ui, format!("{}", r.call_oi), c_bg, pal.dim);
                        cell(ui, format!("{}", r.call_vol), c_bg, pal.fg);
                        cell(ui, format!("{:.2}", r.call_bid), c_bg, pal.fg);
                        cell(ui, format!("{:.2}", r.call_ask), c_bg, pal.fg);
                        cell(ui, format!("{:.2}", r.call_last), c_bg, pal.success);

                        cell(ui, format!("{:.2}", r.strike), s_bg, if is_atm { pal.amber } else { pal.fg });

                        cell(ui, format!("{:.2}", r.put_last), p_bg, pal.error);
                        cell(ui, format!("{:.2}", r.put_bid), p_bg, pal.fg);
                        cell(ui, format!("{:.2}", r.put_ask), p_bg, pal.fg);
                        cell(ui, format!("{}", r.put_vol), p_bg, pal.fg);
                        cell(ui, format!("{}", r.put_oi), p_bg, pal.dim);
                        cell(ui, format!("{:.1}%", r.put_iv * 100.0), p_bg, pal.dim);
                        ui.end_row();
                    }
                });
        });
    }
}

async fn fetch_yahoo_chart(
    client: &reqwest::Client,
    sym: &str,
    tf: Timeframe,
) -> Result<(QuoteSummary, Vec<Candle>), String> {
    if !is_valid_ticker(sym) {
        return Err(format!("Invalid ticker symbol: {sym}"));
    }
    let (range, interval) = tf.query();
    let url = format!(
        "https://query1.finance.yahoo.com/v8/finance/chart/{}?range={}&interval={}",
        sym, range, interval
    );

    let resp = client.get(&url).send().await.map_err(|e| format!("Network error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let val: serde_json::Value = resp.json().await.map_err(|e| format!("JSON parse error: {e}"))?;
    let res0 = val
        .pointer("/chart/result/0")
        .ok_or_else(|| "Ticker not found in Yahoo response".to_string())?;
    let meta = res0.get("meta").ok_or_else(|| "Missing meta".to_string())?;

    let price = meta.get("regularMarketPrice").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let prev_close = meta
        .get("chartPreviousClose")
        .or_else(|| meta.get("previousClose"))
        .and_then(|v| v.as_f64())
        .unwrap_or(price);
    let currency = meta.get("currency").and_then(|v| v.as_str()).unwrap_or("USD").to_string();
    let exchange = meta.get("exchangeName").and_then(|v| v.as_str()).unwrap_or("").to_string();

    let timestamps = res0
        .get("timestamp")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let q0 = res0.pointer("/indicators/quote/0");
    let opens = q0.and_then(|q| q.get("open")).and_then(|v| v.as_array());
    let highs = q0.and_then(|q| q.get("high")).and_then(|v| v.as_array());
    let lows = q0.and_then(|q| q.get("low")).and_then(|v| v.as_array());
    let closes = q0.and_then(|q| q.get("close")).and_then(|v| v.as_array());
    let vols = q0.and_then(|q| q.get("volume")).and_then(|v| v.as_array());

    let mut candles = Vec::with_capacity(timestamps.len());
    for (i, ts_v) in timestamps.iter().enumerate() {
        let Some(ts) = ts_v.as_i64() else { continue; };
        let o = opens.and_then(|a| a.get(i)).and_then(|v| v.as_f64());
        let h = highs.and_then(|a| a.get(i)).and_then(|v| v.as_f64());
        let l = lows.and_then(|a| a.get(i)).and_then(|v| v.as_f64());
        let c = closes.and_then(|a| a.get(i)).and_then(|v| v.as_f64());
        let vol = vols.and_then(|a| a.get(i)).and_then(|v| v.as_u64()).unwrap_or(0);
        if let (Some(open), Some(high), Some(low), Some(close)) = (o, h, l, c) {
            candles.push(Candle { ts, open, high, low, close, volume: vol });
        }
    }

    Ok((
        QuoteSummary {
            price,
            prev_close,
            currency,
            exchange,
        },
        candles,
    ))
}

async fn fetch_yahoo_options(
    client: &reqwest::Client,
    sym: &str,
    spot_hint: f64,
) -> OptionsChain {
    if !is_valid_ticker(sym) {
        return build_estimated_options(spot_hint, "Invalid ticker symbol");
    }
    let url = format!("https://query1.finance.yahoo.com/v7/finance/options/{sym}");

    if let Ok(resp) = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                if let Some(res0) = val.pointer("/optionChain/result/0") {
                    let spot = res0
                        .pointer("/quote/regularMarketPrice")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(spot_hint);
                    let exp_ts = res0
                        .pointer("/options/0/expirationDate")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    let expiry_label = if exp_ts > 0 {
                        format_ts(exp_ts, false)
                    } else {
                        "Front Month".into()
                    };

                    let calls = res0
                        .pointer("/options/0/calls")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let puts = res0
                        .pointer("/options/0/puts")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();

                    let mut by_strike: HashMap<i64, OptionRow> = HashMap::new();
                    for c in calls {
                        let strike = c.get("strike").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let key = (strike * 100.0).round() as i64;
                        let e = by_strike.entry(key).or_insert_with(|| OptionRow {
                            strike,
                            call_bid: 0.0, call_ask: 0.0, call_last: 0.0, call_vol: 0, call_oi: 0, call_iv: 0.0,
                            put_bid: 0.0, put_ask: 0.0, put_last: 0.0, put_vol: 0, put_oi: 0, put_iv: 0.0,
                        });
                        e.call_bid = c.get("bid").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        e.call_ask = c.get("ask").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        e.call_last = c.get("lastPrice").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        e.call_vol = c.get("volume").and_then(|v| v.as_u64()).unwrap_or(0);
                        e.call_oi = c.get("openInterest").and_then(|v| v.as_u64()).unwrap_or(0);
                        e.call_iv = c.get("impliedVolatility").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    }
                    for p in puts {
                        let strike = p.get("strike").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let key = (strike * 100.0).round() as i64;
                        let e = by_strike.entry(key).or_insert_with(|| OptionRow {
                            strike,
                            call_bid: 0.0, call_ask: 0.0, call_last: 0.0, call_vol: 0, call_oi: 0, call_iv: 0.0,
                            put_bid: 0.0, put_ask: 0.0, put_last: 0.0, put_vol: 0, put_oi: 0, put_iv: 0.0,
                        });
                        e.put_bid = p.get("bid").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        e.put_ask = p.get("ask").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        e.put_last = p.get("lastPrice").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        e.put_vol = p.get("volume").and_then(|v| v.as_u64()).unwrap_or(0);
                        e.put_oi = p.get("openInterest").and_then(|v| v.as_u64()).unwrap_or(0);
                        e.put_iv = p.get("impliedVolatility").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    }
                    let mut rows: Vec<OptionRow> = by_strike.into_values().collect();
                    rows.sort_by(|a, b| a.strike.total_cmp(&b.strike));
                    if !rows.is_empty() {
                        // Trim around ATM (up to 16 rows centered on spot)
                        if rows.len() > 18 {
                            let atm = rows
                                .iter()
                                .enumerate()
                                .min_by(|(_, a), (_, b)| (a.strike - spot).abs().total_cmp(&(b.strike - spot).abs()))
                                .map(|(i, _)| i)
                                .unwrap_or(rows.len() / 2);
                            let lo = atm.saturating_sub(8);
                            let hi = (lo + 17).min(rows.len());
                            rows = rows[lo..hi].to_vec();
                        }
                        return OptionsChain {
                            expiry_label,
                            spot,
                            is_live: true,
                            note: String::new(),
                            rows,
                        };
                    }
                }
            }
        }
    }

    build_estimated_options(spot_hint, "Yahoo v7 auth-gated · Showing Black-Scholes model chain from live spot")
}

fn build_estimated_options(spot: f64, note: &str) -> OptionsChain {
    let spot = if spot > 1.0 { spot } else { 125.0 };
    let step = if spot > 300.0 { 10.0 } else if spot > 80.0 { 5.0 } else { 2.5 };
    let center = (spot / step).round() * step;
    let t = 30.0 / 365.0_f64;
    let r = 0.045;
    let mut rows = Vec::new();
    for k in -6..=6 {
        let strike = (center + k as f64 * step).max(step);
        let moneyness = ((strike - spot) / spot).abs();
        let iv = (0.34 + moneyness * 0.45).clamp(0.18, 1.15);
        let d1 = ((spot / strike).ln() + (r + 0.5 * iv * iv) * t) / (iv * t.sqrt());
        let d2 = d1 - iv * t.sqrt();
        let call = (spot * norm_cdf(d1) - strike * (-r * t).exp() * norm_cdf(d2)).max(0.05);
        let put = (strike * (-r * t).exp() * norm_cdf(-d2) - spot * norm_cdf(-d1)).max(0.05);
        let spread = (call * 0.025).clamp(0.02, 0.35);
        let pspread = (put * 0.025).clamp(0.02, 0.35);
        let weight = (1.0 / (1.0 + (k as f64).abs() * 0.55)) * 1800.0;
        rows.push(OptionRow {
            strike,
            call_bid: (call - spread).max(0.01),
            call_ask: call + spread,
            call_last: call,
            call_vol: (weight * 0.7) as u64,
            call_oi: (weight * 3.2) as u64,
            call_iv: iv,
            put_bid: (put - pspread).max(0.01),
            put_ask: put + pspread,
            put_last: put,
            put_vol: (weight * 0.62) as u64,
            put_oi: (weight * 2.8) as u64,
            put_iv: iv + 0.015,
        });
    }
    OptionsChain {
        expiry_label: "+30 DTE (Est.)".into(),
        spot,
        is_live: false,
        note: note.into(),
        rows,
    }
}

fn norm_cdf(x: f64) -> f64 {
    // Abramowitz & Stegun approximation
    let t = 1.0 / (1.0 + 0.2316419 * x.abs());
    let d = 0.3989422804014327 * (-0.5 * x * x).exp();
    let poly = t * (0.31938153 + t * (-0.356563782 + t * (1.781477937 + t * (-1.821255978 + t * 1.330274429))));
    if x >= 0.0 { 1.0 - d * poly } else { d * poly }
}

fn format_ts(ts: i64, intraday: bool) -> String {
    if let Some(dt) = chrono::DateTime::from_timestamp(ts, 0) {
        if intraday {
            dt.format("%H:%M").to_string()
        } else {
            dt.format("%b %d").to_string()
        }
    } else {
        format!("{ts}")
    }
}

fn format_vol(v: u64) -> String {
    if v >= 1_000_000 {
        format!("{:.2}M", v as f64 / 1_000_000.0)
    } else if v >= 1_000 {
        format!("{:.1}K", v as f64 / 1_000.0)
    } else {
        format!("{v}")
    }
}

fn draw_dashed_line(p: &Painter, a: Pos2, b: Pos2, stroke: Stroke, dash: f32, gap: f32) {
    let v = b - a;
    let len = v.length();
    if len < 1.0 {
        return;
    }
    let dir = v / len;
    let mut t = 0.0;
    while t < len {
        let end = (t + dash).min(len);
        p.line_segment([a + dir * t, a + dir * end], stroke);
        t += dash + gap;
    }
}
