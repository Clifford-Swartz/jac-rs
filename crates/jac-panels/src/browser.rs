use crate::context::PanelContext;
use base64::Engine as _;
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use egui::{Color32, ColorImage, CornerRadius, Key, Modifiers, PointerButton, Pos2, RichText, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

const CDP_PORT: u16 = 9229;

#[derive(Debug, Clone, Deserialize)]
struct CdpTarget {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    ws_url: String,
}

#[derive(Debug, Clone)]
struct TabInfo {
    id: String,
    title: String,
    url: String,
    ws_url: String,
}

enum BrowserCmd {
    Navigate(String),
    Back,
    Forward,
    Reload,
    NewTab(String),
    SelectTab(String),
    CloseTab(String),
    Resize(u32, u32),
    Mouse {
        kind: &'static str,
        x: f64,
        y: f64,
        button: &'static str,
        click_count: i32,
        delta_x: f64,
        delta_y: f64,
        modifiers: i32,
    },
    InsertText(String),
    Key {
        key: String,
        code: String,
        vk: i32,
        modifiers: i32,
    },
    EnsureStarted,
    Shutdown,
}

enum BrowserEvt {
    Status { connected: bool, msg: String },
    Tabs { tabs: Vec<TabInfo>, active_id: String },
    UrlChanged(String),
    Frame { width: usize, height: usize, rgba: Vec<u8> },
}

pub struct BrowserPanel {
    cmd_tx: Option<Sender<BrowserCmd>>,
    evt_rx: Option<Receiver<BrowserEvt>>,
    stop_flag: Arc<AtomicBool>,
    tex: Option<TextureHandle>,
    tex_size: [usize; 2],
    url_input: String,
    url_editing: bool,
    connected: bool,
    status_msg: String,
    tabs: Vec<TabInfo>,
    active_tab_id: String,
    last_viewport: (u32, u32),
    last_resize_sent: Instant,
    viewport_focused: bool,
    last_mouse_sent: Instant,
    mouse_down: bool,
}

impl Default for BrowserPanel {
    fn default() -> Self {
        Self {
            cmd_tx: None,
            evt_rx: None,
            stop_flag: Arc::new(AtomicBool::new(false)),
            tex: None,
            tex_size: [0, 0],
            url_input: "https://x.com/i/grok".to_string(),
            url_editing: false,
            connected: false,
            status_msg: "Starting embedded Chrome…".to_string(),
            tabs: Vec::new(),
            active_tab_id: String::new(),
            last_viewport: (1024, 720),
            last_resize_sent: Instant::now() - Duration::from_secs(10),
            viewport_focused: false,
            last_mouse_sent: Instant::now(),
            mouse_down: false,
        }
    }
}

impl Drop for BrowserPanel {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(BrowserCmd::Shutdown);
        }
    }
}

impl BrowserPanel {
    fn ensure_worker(&mut self, egui_ctx: &egui::Context) {
        if self.cmd_tx.is_some() {
            return;
        }
        let (cmd_tx, cmd_rx) = unbounded::<BrowserCmd>();
        let (evt_tx, evt_rx) = bounded::<BrowserEvt>(16);
        let stop = self.stop_flag.clone();
        let ctx_clone = egui_ctx.clone();
        std::thread::Builder::new()
            .name("jac-browser-cdp".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("browser tokio rt");
                rt.block_on(browser_worker_loop(cmd_rx, evt_tx, stop, ctx_clone));
            })
            .ok();
        let _ = cmd_tx.send(BrowserCmd::EnsureStarted);
        self.cmd_tx = Some(cmd_tx);
        self.evt_rx = Some(evt_rx);
    }

    pub fn navigate(&mut self, url: impl Into<String>) {
        let u = normalize_url(&url.into());
        self.url_input = u.clone();
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(BrowserCmd::Navigate(u));
        }
    }

    fn send(&self, cmd: BrowserCmd) {
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(cmd);
        }
    }

    fn drain_events(&mut self, egui_ctx: &egui::Context) {
        let Some(rx) = &self.evt_rx else { return };
        let mut latest_frame: Option<(usize, usize, Vec<u8>)> = None;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                BrowserEvt::Status { connected, msg } => {
                    self.connected = connected;
                    self.status_msg = msg;
                }
                BrowserEvt::Tabs { tabs, active_id } => {
                    if let Some(active) = tabs.iter().find(|t| t.id == active_id) {
                        if !self.url_editing && !active.url.is_empty() {
                            self.url_input = active.url.clone();
                        }
                    }
                    self.tabs = tabs;
                    self.active_tab_id = active_id;
                }
                BrowserEvt::UrlChanged(u) => {
                    if !self.url_editing && !u.is_empty() {
                        self.url_input = u;
                    }
                }
                BrowserEvt::Frame { width, height, rgba } => {
                    latest_frame = Some((width, height, rgba));
                }
            }
        }
        if let Some((w, h, rgba)) = latest_frame {
            if w > 0 && h > 0 && rgba.len() == w * h * 4 {
                let img = ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                self.tex_size = [w, h];
                match &mut self.tex {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => {
                        self.tex = Some(egui_ctx.load_texture(
                            "jac_embedded_browser_frame",
                            img,
                            TextureOptions::LINEAR,
                        ));
                    }
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut PanelContext<'_>) {
        self.ensure_worker(ui.ctx());
        self.drain_events(ui.ctx());
        let pal = ctx.pal;

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;

            // --- Top Navigation Toolbar ---
            egui::Frame::NONE
                .fill(pal.surface)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;

                        // Connection status dot
                        let dot_col = if self.connected { Color32::from_rgb(74, 222, 128) } else { pal.amber };
                        let (dr, dresp) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().circle_filled(dr.center(), 4.0, dot_col);
                        dresp.on_hover_text(&self.status_msg);

                        if ui.small_button("◀").on_hover_text("Back").clicked() {
                            self.send(BrowserCmd::Back);
                        }
                        if ui.small_button("▶").on_hover_text("Forward").clicked() {
                            self.send(BrowserCmd::Forward);
                        }
                        if ui.small_button("⟳").on_hover_text("Reload").clicked() {
                            self.send(BrowserCmd::Reload);
                        }

                        // Quick bookmark pills
                        if ui
                            .add(
                                egui::Button::new(RichText::new("X / Grok").size(11.5).color(pal.fg))
                                    .fill(pal.bg)
                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                    .corner_radius(CornerRadius::same(6)),
                            )
                            .clicked()
                        {
                            self.url_editing = false;
                            self.navigate("https://x.com/i/grok");
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new("YouTube").size(11.5).color(pal.fg))
                                    .fill(pal.bg)
                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                    .corner_radius(CornerRadius::same(6)),
                            )
                            .clicked()
                        {
                            self.url_editing = false;
                            self.navigate("https://www.youtube.com");
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new("jaccode.org").size(11.5).color(pal.fg))
                                    .fill(pal.bg)
                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                    .corner_radius(CornerRadius::same(6)),
                            )
                            .on_hover_text("Open JAC Cloud Web PWA (https://jaccode.org)")
                            .clicked()
                        {
                            self.url_editing = false;
                            self.navigate("https://jaccode.org");
                        }

                        // Editable URL bar
                        let bar_w = (ui.available_width() - 34.0).max(120.0);
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.url_input)
                                .desired_width(bar_w)
                                .hint_text("Enter URL (e.g. x.com/i/grok, youtube.com)…"),
                        );
                        self.url_editing = resp.has_focus();
                        if resp.has_focus() {
                            self.viewport_focused = false;
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            let target = normalize_url(&self.url_input);
                            self.url_input = target.clone();
                            self.send(BrowserCmd::Navigate(target));
                            self.viewport_focused = true;
                        }

                        if ui.small_button("+").on_hover_text("New tab").clicked() {
                            self.send(BrowserCmd::NewTab("https://x.com/home".to_string()));
                        }
                    });
                });

            // --- Live Chrome Tab Strip ---
            if !self.tabs.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
                    let tabs_snap = self.tabs.clone();
                    let active_id = self.active_tab_id.clone();
                    for t in tabs_snap {
                        let is_act = t.id == active_id;
                        let short = truncate_label(
                            if t.title.is_empty() { &t.url } else { &t.title },
                            24,
                        );
                        let bg = if is_act { pal.accent.gamma_multiply(0.22) } else { pal.surface };
                        let brd = if is_act { pal.accent } else { pal.border };
                        egui::Frame::NONE
                            .fill(bg)
                            .stroke(Stroke::new(1.0_f32, brd))
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(egui::Margin::symmetric(6, 2))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    if ui
                                        .add(
                                            egui::Label::new(
                                                RichText::new(short)
                                                    .size(11.0)
                                                    .color(if is_act { pal.fg } else { pal.dim }),
                                            )
                                            .sense(Sense::click()),
                                        )
                                        .on_hover_text(&t.url)
                                        .clicked()
                                    {
                                        self.url_editing = false;
                                        self.send(BrowserCmd::SelectTab(t.id.clone()));
                                    }
                                    if self.tabs.len() > 1
                                        && ui
                                            .add(
                                                egui::Label::new(
                                                    RichText::new("×").size(11.0).color(pal.dim),
                                                )
                                                .sense(Sense::click()),
                                            )
                                            .clicked()
                                    {
                                        self.send(BrowserCmd::CloseTab(t.id.clone()));
                                    }
                                });
                            });
                    }
                });
            }

            // --- Interactive Live Browser Viewport ---
            let avail = ui.available_size();
            let vw = (avail.x.floor() as u32).clamp(320, 2560);
            let vh = (avail.y.floor() as u32).clamp(240, 1600);
            if self.connected
                && (vw.abs_diff(self.last_viewport.0) >= 16 || vh.abs_diff(self.last_viewport.1) >= 16)
                && self.last_resize_sent.elapsed() > Duration::from_millis(250)
            {
                self.last_viewport = (vw, vh);
                self.last_resize_sent = Instant::now();
                self.send(BrowserCmd::Resize(vw, vh));
            }

            let (rect, resp) = ui.allocate_exact_size(avail.max(Vec2::new(200.0, 200.0)), Sense::click_and_drag());
            let vp_border = if self.viewport_focused { pal.accent.gamma_multiply(0.6) } else { pal.border };
            ui.painter().rect_filled(rect, CornerRadius::same(6), Color32::from_rgb(16, 17, 20));
            ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0_f32, vp_border), egui::StrokeKind::Inside);

            if let Some(tex) = &self.tex {
                let tw = self.tex_size[0].max(1) as f32;
                let th = self.tex_size[1].max(1) as f32;
                let scale = (rect.width() / tw).min(rect.height() / th);
                let draw_sz = Vec2::new(tw * scale, th * scale);
                let draw_rect = egui::Rect::from_min_size(rect.min, draw_sz);

                ui.painter().image(
                    tex.id(),
                    draw_rect,
                    egui::Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );

                // Pointer interaction -> CDP mouse events
                let to_cdp = |pos: Pos2| -> (f64, f64) {
                    let nx = ((pos.x - draw_rect.min.x) / draw_rect.width().max(1.0)).clamp(0.0, 1.0);
                    let ny = ((pos.y - draw_rect.min.y) / draw_rect.height().max(1.0)).clamp(0.0, 1.0);
                    (nx as f64 * tw as f64, ny as f64 * th as f64)
                };

                if resp.clicked() || resp.secondary_clicked() || resp.drag_started() {
                    self.viewport_focused = true;
                    ui.memory_mut(|m| m.request_focus(resp.id));
                }

                let mods = egui_mods_to_cdp(ui.input(|i| i.modifiers));

                if resp.hovered() {
                    if let Some(pos) = ui.input(|i| i.pointer.hover_pos()) {
                        let (cx, cy) = to_cdp(pos);

                        // Primary / Secondary / Middle press & release
                        let events = ui.input(|i| i.events.clone());
                        for ev in &events {
                            match ev {
                                egui::Event::PointerButton { pos, button, pressed, .. } => {
                                    if draw_rect.contains(*pos) {
                                        let (bx, by) = to_cdp(*pos);
                                        let bname = match button {
                                            PointerButton::Primary => "left",
                                            PointerButton::Secondary => "right",
                                            PointerButton::Middle => "middle",
                                            _ => "left",
                                        };
                                        self.mouse_down = *pressed;
                                        if *pressed {
                                            self.viewport_focused = true;
                                            ui.memory_mut(|m| m.request_focus(resp.id));
                                        }
                                        self.send(BrowserCmd::Mouse {
                                            kind: if *pressed { "mousePressed" } else { "mouseReleased" },
                                            x: bx,
                                            y: by,
                                            button: bname,
                                            click_count: 1,
                                            delta_x: 0.0,
                                            delta_y: 0.0,
                                            modifiers: mods,
                                        });
                                    }
                                }
                                egui::Event::MouseWheel { delta, .. } => {
                                    self.send(BrowserCmd::Mouse {
                                        kind: "mouseWheel",
                                        x: cx,
                                        y: cy,
                                        button: "none",
                                        click_count: 0,
                                        delta_x: (-delta.x * 40.0) as f64,
                                        delta_y: (-delta.y * 40.0) as f64,
                                        modifiers: mods,
                                    });
                                }
                                _ => {}
                            }
                        }

                        // Throttled mouse move for hover / drag selection
                        if self.last_mouse_sent.elapsed() > Duration::from_millis(28) {
                            self.last_mouse_sent = Instant::now();
                            self.send(BrowserCmd::Mouse {
                                kind: "mouseMoved",
                                x: cx,
                                y: cy,
                                button: if self.mouse_down { "left" } else { "none" },
                                click_count: 0,
                                delta_x: 0.0,
                                delta_y: 0.0,
                                modifiers: mods,
                            });
                        }
                    }
                }

                // Keyboard forwarding when viewport has focus (and URL bar doesn't)
                if self.viewport_focused && !self.url_editing {
                    let events = ui.input(|i| i.events.clone());
                    for ev in events {
                        match ev {
                            egui::Event::Text(txt) => {
                                if !txt.is_empty() {
                                    self.send(BrowserCmd::InsertText(txt));
                                }
                            }
                            egui::Event::Paste(txt) => {
                                if !txt.is_empty() {
                                    self.send(BrowserCmd::InsertText(txt));
                                }
                            }
                            egui::Event::Key { key, pressed: true, modifiers, .. } => {
                                if let Some((kname, code, vk)) = map_special_key(key) {
                                    self.send(BrowserCmd::Key {
                                        key: kname.to_string(),
                                        code: code.to_string(),
                                        vk,
                                        modifiers: egui_mods_to_cdp(modifiers),
                                    });
                                } else if modifiers.ctrl || modifiers.command {
                                    if let Some((kname, code, vk)) = map_ctrl_letter(key) {
                                        self.send(BrowserCmd::Key {
                                            key: kname.to_string(),
                                            code: code.to_string(),
                                            vk,
                                            modifiers: egui_mods_to_cdp(modifiers),
                                        });
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            } else {
                // Centered status while headless Chrome connects
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    &self.status_msg,
                    egui::FontId::proportional(14.0),
                    pal.dim,
                );
            }
        });
    }
}

fn normalize_url(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return "https://x.com/i/grok".to_string();
    }
    if s.starts_with("http://") || s.starts_with("https://") || s.starts_with("about:") {
        s.to_string()
    } else if s.contains('.') && !s.contains(' ') {
        format!("https://{s}")
    } else {
        format!("https://www.google.com/search?q={}", s.replace(' ', "+"))
    }
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let clean = s.trim();
    if clean.chars().count() <= max_chars {
        clean.to_string()
    } else {
        let mut out: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn egui_mods_to_cdp(m: Modifiers) -> i32 {
    let mut bits = 0;
    if m.alt { bits |= 1; }
    if m.ctrl { bits |= 2; }
    if m.mac_cmd || m.command { bits |= if cfg!(target_os = "macos") { 4 } else { 2 }; }
    if m.shift { bits |= 8; }
    bits
}

fn map_special_key(k: Key) -> Option<(&'static str, &'static str, i32)> {
    Some(match k {
        Key::Enter => ("Enter", "Enter", 13),
        Key::Backspace => ("Backspace", "Backspace", 8),
        Key::Tab => ("Tab", "Tab", 9),
        Key::Escape => ("Escape", "Escape", 27),
        Key::Delete => ("Delete", "Delete", 46),
        Key::ArrowLeft => ("ArrowLeft", "ArrowLeft", 37),
        Key::ArrowUp => ("ArrowUp", "ArrowUp", 38),
        Key::ArrowRight => ("ArrowRight", "ArrowRight", 39),
        Key::ArrowDown => ("ArrowDown", "ArrowDown", 40),
        Key::Home => ("Home", "Home", 36),
        Key::End => ("End", "End", 35),
        Key::PageUp => ("PageUp", "PageUp", 33),
        Key::PageDown => ("PageDown", "PageDown", 34),
        _ => return None,
    })
}

fn map_ctrl_letter(k: Key) -> Option<(&'static str, &'static str, i32)> {
    Some(match k {
        Key::A => ("a", "KeyA", 65),
        Key::C => ("c", "KeyC", 67),
        Key::V => ("v", "KeyV", 86),
        Key::X => ("x", "KeyX", 88),
        Key::Z => ("z", "KeyZ", 90),
        Key::R => ("r", "KeyR", 82),
        _ => return None,
    })
}

fn find_chrome_bin() -> PathBuf {
    for cand in [
        "/usr/bin/google-chrome",
        "/usr/bin/google-chrome-stable",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ] {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("google-chrome")
}

fn chrome_profile_in_use(profile: &std::path::Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        let needle = format!("--user-data-dir={}", profile.display());
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for ent in entries.flatten() {
                let name = ent.file_name();
                if !name.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                if let Ok(raw) = std::fs::read(ent.path().join("cmdline")) {
                    if String::from_utf8_lossy(&raw).contains(&needle) {
                        return true;
                    }
                }
            }
        }
    }
    let _ = profile;
    false
}

fn spawn_via_systemd_user(unit: &str, cmd_args: &[String]) -> bool {
    #[cfg(target_os = "linux")]
    {
        let mut args = vec![
            "--user".to_string(),
            format!("--unit={unit}"),
            "--collect".to_string(),
            "--quiet".to_string(),
            "--".to_string(),
        ];
        args.extend(cmd_args.iter().cloned());
        return Command::new("systemd-run")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (unit, cmd_args);
        false
    }
}

fn spawn_embedded_chrome() -> (Option<Child>, Option<Child>) {
    let profile = jac_core::config::jac_home_dir().join("browser-profile");
    let _ = std::fs::create_dir_all(&profile);
    // Clean stale lock symlinks ONLY when no live Chrome process holds this profile
    if !chrome_profile_in_use(&profile) {
        for stale in ["SingletonLock", "SingletonSocket", "SingletonCookie"] {
            let _ = std::fs::remove_file(profile.join(stale));
        }
    }
    let chrome = find_chrome_bin();
    let log_stderr = std::fs::File::create("/tmp/jac-embedded-chrome.log")
        .map(Stdio::from)
        .unwrap_or_else(|_| Stdio::null());
    let common_flags = [
        format!("--user-data-dir={}", profile.display()),
        format!("--remote-debugging-port={CDP_PORT}"),
        // Force uniform v10 encryption key across X11, Fishbowl, and headless MCP runs
        // (avoids mixed v10/v11 COSMIC portal secret mismatches dropping X cookies).
        "--password-store=basic".to_string(),
        "--disable-blink-features=AutomationControlled".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--window-size=1280,840".to_string(),
    ];

    // On Linux, run REAL non-headless Chrome inside an invisible Xvfb :98 virtual screen
    // so sites like x.com / Google OAuth never reject HeadlessChrome with HTTP 403,
    // while keeping zero external desktop windows!
    // Launch detached via systemd-run --user so restarting/rebuilding jac-rs never kills
    // the signed-in Chrome process or corrupts its Cookies DB with exit_type=Crashed.
    #[cfg(target_os = "linux")]
    {
        let disp = ":98";
        let mut xvfb: Option<Child> = None;
        if !std::path::Path::new("/tmp/.X11-unix/X98").exists() {
            let xvfb_args = vec![
                "Xvfb".to_string(),
                disp.to_string(),
                "-screen".to_string(),
                "0".to_string(),
                "1440x960x24".to_string(),
                "-nolisten".to_string(),
                "tcp".to_string(),
            ];
            if !spawn_via_systemd_user("jac-xvfb-98", &xvfb_args) {
                xvfb = Command::new("Xvfb")
                    .args([disp, "-screen", "0", "1440x960x24", "-nolisten", "tcp"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok();
            }
            for _ in 0..30 {
                if std::path::Path::new("/tmp/.X11-unix/X98").exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        if std::path::Path::new("/tmp/.X11-unix/X98").exists() {
            let mut unit_cmd = vec![
                "/usr/bin/env".to_string(),
                "-u".to_string(),
                "WAYLAND_DISPLAY".to_string(),
                "-u".to_string(),
                "XDG_SESSION_TYPE".to_string(),
                format!("DISPLAY={disp}"),
                chrome.to_string_lossy().into_owned(),
                "--ozone-platform=x11".to_string(),
            ];
            unit_cmd.extend(common_flags.iter().cloned());
            unit_cmd.push("--window-position=0,0".to_string());
            unit_cmd.push("https://x.com/i/grok".to_string());

            if spawn_via_systemd_user("jac-chrome-cdp", &unit_cmd) {
                return (None, None);
            }
            // If jac-chrome-cdp is already running/starting, don't spawn a competing instance
            if chrome_profile_in_use(&profile) {
                return (None, None);
            }
            let mut cmd = Command::new(&chrome);
            cmd.env_remove("WAYLAND_DISPLAY")
                .env_remove("XDG_SESSION_TYPE")
                .env("DISPLAY", disp)
                .arg("--ozone-platform=x11")
                .args(&common_flags)
                .args(["--window-position=0,0", "https://x.com/i/grok"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(log_stderr);
            return (cmd.spawn().ok(), xvfb);
        }
    }

    let mut cmd = Command::new(chrome);
    cmd.arg("--headless=new")
        .args(&common_flags)
        .arg("https://x.com/i/grok")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log_stderr);
    (cmd.spawn().ok(), None)
}

async fn fetch_cdp_tabs(http: &reqwest::Client) -> Vec<TabInfo> {
    let url = format!("http://127.0.0.1:{CDP_PORT}/json/list");
    let Ok(resp) = http.get(&url).timeout(Duration::from_secs(2)).send().await else {
        return Vec::new();
    };
    let Ok(targets) = resp.json::<Vec<CdpTarget>>().await else {
        return Vec::new();
    };
    targets
        .into_iter()
        .filter(|t| t.kind == "page" && !t.ws_url.is_empty() && !t.url.starts_with("devtools://"))
        .map(|t| TabInfo {
            id: t.id,
            title: t.title,
            url: t.url,
            ws_url: t.ws_url,
        })
        .collect()
}

async fn browser_worker_loop(
    cmd_rx: Receiver<BrowserCmd>,
    evt_tx: Sender<BrowserEvt>,
    stop: Arc<AtomicBool>,
    egui_ctx: egui::Context,
) {
    let http = reqwest::Client::new();
    let mut owned_chrome: Option<Child> = None;
    let mut owned_xvfb: Option<Child> = None;
    let mut viewport: (u32, u32) = (1024, 720);
    let mut desired_tab_id: Option<String> = None;
    let mut pending_nav: Option<String> = None;

    // Ensure Chrome CDP :9229 is reachable
    if fetch_cdp_tabs(&http).await.is_empty() {
        let _ = evt_tx.try_send(BrowserEvt::Status {
            connected: false,
            msg: "Launching embedded Chrome (~/.jac/browser-profile)…".into(),
        });
        egui_ctx.request_repaint();
        let (c, x) = spawn_embedded_chrome();
        owned_chrome = c;
        owned_xvfb = x;
        for _ in 0..45 {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if !fetch_cdp_tabs(&http).await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    'outer: while !stop.load(Ordering::Relaxed) {
        let tabs = fetch_cdp_tabs(&http).await;
        if tabs.is_empty() {
            // Re-spawn embedded Chrome if nothing is listening and no Chrome already owns the profile
            let need_spawn = match owned_chrome.as_mut() {
                None => !chrome_profile_in_use(&jac_core::config::jac_home_dir().join("browser-profile")),
                Some(c) => matches!(c.try_wait(), Ok(Some(_))),
            };
            if need_spawn {
                let _ = evt_tx.try_send(BrowserEvt::Status {
                    connected: false,
                    msg: "Launching embedded Chrome (~/.jac/browser-profile)…".into(),
                });
                egui_ctx.request_repaint();
                let (c, x) = spawn_embedded_chrome();
                owned_chrome = c;
                if x.is_some() {
                    owned_xvfb = x;
                }
                for _ in 0..35 {
                    if stop.load(Ordering::Relaxed) {
                        break 'outer;
                    }
                    if !fetch_cdp_tabs(&http).await.is_empty() {
                        continue 'outer;
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }
            let _ = evt_tx.try_send(BrowserEvt::Status {
                connected: false,
                msg: "Waiting for Chrome CDP :9229…".into(),
            });
            egui_ctx.request_repaint();
            tokio::time::sleep(Duration::from_millis(600)).await;
            while let Ok(c) = cmd_rx.try_recv() {
                if matches!(c, BrowserCmd::Shutdown) {
                    break 'outer;
                }
            }
            continue;
        }

        let active = desired_tab_id
            .as_ref()
            .and_then(|id| tabs.iter().find(|t| &t.id == id))
            .unwrap_or(&tabs[0])
            .clone();
        desired_tab_id = Some(active.id.clone());

        let _ = evt_tx.try_send(BrowserEvt::Tabs {
            tabs: tabs.clone(),
            active_id: active.id.clone(),
        });
        let _ = evt_tx.try_send(BrowserEvt::Status {
            connected: true,
            msg: format!("Connected to Chrome CDP :{CDP_PORT} (~/.jac/browser-profile)"),
        });
        egui_ctx.request_repaint();

        let Ok((mut ws, _)) = tokio_tungstenite::connect_async(&active.ws_url).await else {
            tokio::time::sleep(Duration::from_millis(400)).await;
            continue;
        };

        let mut next_id: u64 = 1;
        let mut send_cdp = |ws_tx_buf: &mut Vec<String>, method: &str, params: Value| {
            let id = next_id;
            next_id += 1;
            ws_tx_buf.push(json!({ "id": id, "method": method, "params": params }).to_string());
        };

        let mut init_msgs = Vec::new();
        send_cdp(&mut init_msgs, "Page.enable", json!({}));
        send_cdp(
            &mut init_msgs,
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": viewport.0,
                "height": viewport.1,
                "deviceScaleFactor": 1,
                "mobile": false
            }),
        );
        send_cdp(
            &mut init_msgs,
            "Page.startScreencast",
            json!({
                "format": "jpeg",
                "quality": 82,
                "maxWidth": viewport.0,
                "maxHeight": viewport.1,
                "everyNthFrame": 1
            }),
        );
        if let Some(u) = pending_nav.take() {
            send_cdp(&mut init_msgs, "Page.navigate", json!({ "url": u }));
        }
        for m in init_msgs {
            if ws.send(Message::Text(m.into())).await.is_err() {
                continue 'outer;
            }
        }

        let mut tab_poll = tokio::time::interval(Duration::from_millis(1600));
        let mut cmd_tick = tokio::time::interval(Duration::from_millis(16));

        loop {
            if stop.load(Ordering::Relaxed) {
                break 'outer;
            }
            tokio::select! {
                _ = cmd_tick.tick() => {
                    let mut out_msgs = Vec::new();
                    let mut switch_target = false;
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            BrowserCmd::Shutdown => break 'outer,
                            BrowserCmd::EnsureStarted => {}
                            BrowserCmd::Navigate(u) => {
                                send_cdp(&mut out_msgs, "Page.navigate", json!({ "url": u }));
                            }
                            BrowserCmd::Back => {
                                send_cdp(&mut out_msgs, "Runtime.evaluate", json!({ "expression": "window.history.back()" }));
                            }
                            BrowserCmd::Forward => {
                                send_cdp(&mut out_msgs, "Runtime.evaluate", json!({ "expression": "window.history.forward()" }));
                            }
                            BrowserCmd::Reload => {
                                send_cdp(&mut out_msgs, "Page.reload", json!({}));
                            }
                            BrowserCmd::NewTab(u) => {
                                let encoded = u.replace(' ', "%20");
                                let new_url = format!("http://127.0.0.1:{CDP_PORT}/json/new?{encoded}");
                                if let Ok(r) = http.put(&new_url).send().await {
                                    if let Ok(t) = r.json::<CdpTarget>().await {
                                        desired_tab_id = Some(t.id);
                                        switch_target = true;
                                    }
                                }
                            }
                            BrowserCmd::SelectTab(id) => {
                                desired_tab_id = Some(id);
                                switch_target = true;
                            }
                            BrowserCmd::CloseTab(id) => {
                                let close_url = format!("http://127.0.0.1:{CDP_PORT}/json/close/{id}");
                                let _ = http.get(&close_url).send().await;
                                if desired_tab_id.as_deref() == Some(id.as_str()) {
                                    desired_tab_id = None;
                                    switch_target = true;
                                }
                            }
                            BrowserCmd::Resize(w, h) => {
                                viewport = (w, h);
                                send_cdp(&mut out_msgs, "Emulation.setDeviceMetricsOverride", json!({
                                    "width": w, "height": h, "deviceScaleFactor": 1, "mobile": false
                                }));
                                send_cdp(&mut out_msgs, "Page.stopScreencast", json!({}));
                                send_cdp(&mut out_msgs, "Page.startScreencast", json!({
                                    "format": "jpeg", "quality": 82, "maxWidth": w, "maxHeight": h, "everyNthFrame": 1
                                }));
                            }
                            BrowserCmd::Mouse { kind, x, y, button, click_count, delta_x, delta_y, modifiers } => {
                                send_cdp(&mut out_msgs, "Input.dispatchMouseEvent", json!({
                                    "type": kind,
                                    "x": x,
                                    "y": y,
                                    "button": button,
                                    "clickCount": click_count,
                                    "deltaX": delta_x,
                                    "deltaY": delta_y,
                                    "modifiers": modifiers
                                }));
                            }
                            BrowserCmd::InsertText(text) => {
                                send_cdp(&mut out_msgs, "Input.insertText", json!({ "text": text }));
                            }
                            BrowserCmd::Key { key, code, vk, modifiers } => {
                                send_cdp(&mut out_msgs, "Input.dispatchKeyEvent", json!({
                                    "type": "rawKeyDown",
                                    "key": key,
                                    "code": code,
                                    "windowsVirtualKeyCode": vk,
                                    "nativeVirtualKeyCode": vk,
                                    "modifiers": modifiers
                                }));
                                send_cdp(&mut out_msgs, "Input.dispatchKeyEvent", json!({
                                    "type": "keyUp",
                                    "key": key,
                                    "code": code,
                                    "windowsVirtualKeyCode": vk,
                                    "nativeVirtualKeyCode": vk,
                                    "modifiers": modifiers
                                }));
                            }
                        }
                    }
                    for m in out_msgs {
                        if ws.send(Message::Text(m.into())).await.is_err() {
                            break;
                        }
                    }
                    if switch_target {
                        break;
                    }
                }

                _ = tab_poll.tick() => {
                    let cur_tabs = fetch_cdp_tabs(&http).await;
                    if !cur_tabs.is_empty() {
                        let still_exists = cur_tabs.iter().any(|t| t.id == active.id);
                        let _ = evt_tx.try_send(BrowserEvt::Tabs {
                            tabs: cur_tabs,
                            active_id: active.id.clone(),
                        });
                        egui_ctx.request_repaint();
                        if !still_exists {
                            desired_tab_id = None;
                            break;
                        }
                    }
                }

                ws_msg = ws.next() => {
                    let Some(Ok(msg)) = ws_msg else {
                        break;
                    };
                    if let Message::Text(txt) = msg {
                        if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                            let method = v.get("method").and_then(|x| x.as_str()).unwrap_or("");
                            if method == "Page.screencastFrame" {
                                if let Some(params) = v.get("params") {
                                    let sid = params.get("sessionId").and_then(|x| x.as_i64()).unwrap_or(0);
                                    let mut ack_buf = Vec::with_capacity(1);
                                    send_cdp(&mut ack_buf, "Page.screencastFrameAck", json!({ "sessionId": sid }));
                                    if let Some(ack) = ack_buf.pop() {
                                        let _ = ws.send(Message::Text(ack.into())).await;
                                    }

                                    if let Some(b64) = params.get("data").and_then(|x| x.as_str()) {
                                        if let Ok(jpg) = base64::engine::general_purpose::STANDARD.decode(b64) {
                                            if let Ok(dyn_img) = image::load_from_memory(&jpg) {
                                                let rgba = dyn_img.to_rgba8();
                                                let (w, h) = rgba.dimensions();
                                                let _ = evt_tx.try_send(BrowserEvt::Frame {
                                                    width: w as usize,
                                                    height: h as usize,
                                                    rgba: rgba.into_raw(),
                                                });
                                                egui_ctx.request_repaint();
                                            }
                                        }
                                    }
                                }
                            } else if method == "Page.frameNavigated" {
                                if let Some(u) = v.pointer("/params/frame/url").and_then(|x| x.as_str()) {
                                    if v.pointer("/params/frame/parentId").is_none() {
                                        let _ = evt_tx.try_send(BrowserEvt::UrlChanged(u.to_string()));
                                        egui_ctx.request_repaint();
                                    }
                                }
                            } else if method == "Page.navigatedWithinDocument" {
                                if let Some(u) = v.pointer("/params/url").and_then(|x| x.as_str()) {
                                    let _ = evt_tx.try_send(BrowserEvt::UrlChanged(u.to_string()));
                                    egui_ctx.request_repaint();
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(mut child) = owned_chrome {
        // Send graceful SIGTERM first so Chrome flushes SQLite Cookies cleanly without "Restore pages?" prompt
        #[cfg(unix)]
        {
            let _ = Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status();
            for _ in 0..50 {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(mut xv) = owned_xvfb {
        let _ = xv.kill();
        let _ = xv.wait();
    }
}
