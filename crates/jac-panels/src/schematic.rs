use crate::context::PanelContext;
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{
    Align2, Color32, CornerRadius, FontId, Key, Margin, Painter, PointerButton, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

fn shared_rt() -> Option<&'static tokio::runtime::Runtime> {
    static RT: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("jac-sch-io")
            .enable_all()
            .build()
            .ok()
    })
    .as_ref()
}

fn shared_http() -> Option<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    CLIENT.get_or_init(|| reqwest::Client::builder().build().ok()).as_ref()
}

const GRID_MIL: f32 = 50.0; // 50-mil canonical schematic grid unit

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SymbolKind {
    Resistor,
    Capacitor,
    Inductor,
    Led,
    Mcu,
    Connector,
    Vcc,
    Gnd,
}

impl SymbolKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Resistor => "Resistor",
            Self::Capacitor => "Capacitor",
            Self::Inductor => "Inductor",
            Self::Led => "LED",
            Self::Mcu => "MCU",
            Self::Connector => "Connector",
            Self::Vcc => "VCC",
            Self::Gnd => "GND",
        }
    }

    pub fn prefix(self) -> &'static str {
        match self {
            Self::Resistor => "R",
            Self::Capacitor => "C",
            Self::Inductor => "L",
            Self::Led => "D",
            Self::Mcu => "U",
            Self::Connector => "J",
            Self::Vcc => "#PWR",
            Self::Gnd => "#GND",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchPin {
    pub num: String,
    pub name: String,
    /// Offset in 50-mil grid steps (unrotated)
    pub gx: i32,
    pub gy: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchComponent {
    pub id: u32,
    pub kind: SymbolKind,
    pub refdes: String,
    pub value: String,
    /// Position in 50-mil grid steps
    pub gx: i32,
    pub gy: i32,
    /// 0, 90, 180, 270
    pub rot_deg: i32,
    pub pins: Vec<SchPin>,
}

impl SchComponent {
    pub fn pin_world_grid(&self, pin: &SchPin) -> (i32, i32) {
        let (rx, ry) = match self.rot_deg.rem_euclid(360) {
            90 => (-pin.gy, pin.gx),
            180 => (-pin.gx, -pin.gy),
            270 => (pin.gy, -pin.gx),
            _ => (pin.gx, pin.gy),
        };
        (self.gx + rx, self.gy + ry)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchWire {
    pub id: u32,
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchematicSheet {
    pub title: String,
    pub rev: String,
    pub components: Vec<SchComponent>,
    pub wires: Vec<SchWire>,
}

#[derive(Debug, Clone)]
pub struct ErcIssue {
    pub gx: i32,
    pub gy: i32,
    pub severity: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchMode {
    Select,
    Wire,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchSel {
    Comp(u32),
    Wire(u32),
}

enum SchSyncMsg {
    Loaded(SchematicSheet, String),
    ServerRev(u64, usize),
    PollDone,
    Status(String),
}

pub struct SchematicPanel {
    sheet: SchematicSheet,
    next_id: u32,
    mode: SchMode,
    light_sheet: bool,
    zoom: f32, // pixels per 50-mil grid step
    pan: Vec2, // in grid steps
    first_fit: bool,
    selected: Option<SchSel>,
    dragging_comp: Option<(u32, i32, i32)>,
    wire_start: Option<(i32, i32)>,
    elbow_horiz_first: bool,
    show_erc: bool,
    show_inspector: bool,
    erc_issues: Vec<ErcIssue>,
    cached_junctions: Vec<(i32, i32)>,
    status_msg: String,
    sync_tx: Sender<SchSyncMsg>,
    sync_rx: Receiver<SchSyncMsg>,
    syncing: bool,
    poll_inflight: bool,
    last_seen_revision: u64,
    last_probed_ref: Option<String>,
    live_watch: bool,
    server_rev: u64,
    last_poll: std::time::Instant,
}

impl Default for SchematicPanel {
    fn default() -> Self {
        let (sync_tx, sync_rx) = unbounded();
        let sheet = sample_schematic();
        let next_id = next_sheet_id(&sheet);
        let mut s = Self {
            sheet,
            next_id,
            mode: SchMode::Select,
            light_sheet: false,
            zoom: 16.0,
            pan: Vec2::new(-22.0, -14.0),
            first_fit: true,
            selected: Some(SchSel::Comp(1)),
            dragging_comp: None,
            wire_start: None,
            elbow_horiz_first: true,
            show_erc: true,
            show_inspector: true,
            erc_issues: Vec::new(),
            cached_junctions: Vec::new(),
            status_msg: "Starter schematic ready (50-mil grid)".into(),
            sync_tx,
            sync_rx,
            syncing: false,
            poll_inflight: false,
            last_seen_revision: 0,
            last_probed_ref: None,
            live_watch: true,
            server_rev: 0,
            last_poll: std::time::Instant::now() - std::time::Duration::from_secs(5),
        };
        s.run_erc();
        s
    }
}

fn next_sheet_id(s: &SchematicSheet) -> u32 {
    let a = s.components.iter().map(|c| c.id).max().unwrap_or(0);
    let b = s.wires.iter().map(|w| w.id).max().unwrap_or(0);
    a.max(b) + 1
}

fn make_symbol(id: u32, kind: SymbolKind, refdes: &str, value: &str, gx: i32, gy: i32, rot_deg: i32) -> SchComponent {
    let pins = match kind {
        SymbolKind::Resistor | SymbolKind::Capacitor | SymbolKind::Inductor => vec![
            SchPin { num: "1".into(), name: "1".into(), gx: -2, gy: 0 },
            SchPin { num: "2".into(), name: "2".into(), gx: 2, gy: 0 },
        ],
        SymbolKind::Led => vec![
            SchPin { num: "1".into(), name: "A".into(), gx: -2, gy: 0 },
            SchPin { num: "2".into(), name: "K".into(), gx: 2, gy: 0 },
        ],
        SymbolKind::Mcu => vec![
            SchPin { num: "1".into(), name: "VDD".into(), gx: -5, gy: -3 },
            SchPin { num: "2".into(), name: "NRST".into(), gx: -5, gy: -1 },
            SchPin { num: "3".into(), name: "PA0".into(), gx: -5, gy: 1 },
            SchPin { num: "4".into(), name: "GND".into(), gx: -5, gy: 3 },
            SchPin { num: "5".into(), name: "LED".into(), gx: 5, gy: -3 },
            SchPin { num: "6".into(), name: "TX".into(), gx: 5, gy: -1 },
            SchPin { num: "7".into(), name: "RX".into(), gx: 5, gy: 1 },
            SchPin { num: "8".into(), name: "SCL".into(), gx: 5, gy: 3 },
        ],
        SymbolKind::Connector => vec![
            SchPin { num: "1".into(), name: "3V3".into(), gx: -2, gy: -3 },
            SchPin { num: "2".into(), name: "TX".into(), gx: -2, gy: -1 },
            SchPin { num: "3".into(), name: "RX".into(), gx: -2, gy: 1 },
            SchPin { num: "4".into(), name: "GND".into(), gx: -2, gy: 3 },
        ],
        SymbolKind::Vcc => vec![SchPin { num: "1".into(), name: "+3V3".into(), gx: 0, gy: 2 }],
        SymbolKind::Gnd => vec![SchPin { num: "1".into(), name: "GND".into(), gx: 0, gy: -2 }],
    };
    SchComponent {
        id,
        kind,
        refdes: refdes.into(),
        value: value.into(),
        gx,
        gy,
        rot_deg,
        pins,
    }
}

fn sample_schematic() -> SchematicSheet {
    let components = vec![
        make_symbol(1, SymbolKind::Mcu, "U1", "STM32G431", 20, 14, 0),
        make_symbol(2, SymbolKind::Vcc, "#PWR1", "+3V3", 11, 7, 0),
        make_symbol(3, SymbolKind::Gnd, "#GND1", "GND", 11, 22, 0),
        make_symbol(4, SymbolKind::Capacitor, "C1", "100nF", 11, 14, 90),
        make_symbol(5, SymbolKind::Resistor, "R1", "10k", 11, 10, 0),
        make_symbol(6, SymbolKind::Resistor, "R2", "330R", 30, 11, 0),
        make_symbol(7, SymbolKind::Led, "D1", "GRN", 36, 11, 0),
        make_symbol(8, SymbolKind::Gnd, "#GND2", "GND", 40, 15, 0),
        make_symbol(9, SymbolKind::Connector, "J1", "UART_HDR", 36, 18, 0),
    ];

    let wires = vec![
        // +3V3 rail down to U1.VDD (15,11) and C1 top (11,12) and R1
        SchWire { id: 101, x1: 11, y1: 9, x2: 11, y2: 12 },
        SchWire { id: 102, x1: 11, y1: 11, x2: 15, y2: 11 },
        // R1 pullup to NRST (15,13)
        SchWire { id: 103, x1: 13, y1: 10, x2: 14, y2: 10 },
        SchWire { id: 104, x1: 14, y1: 10, x2: 14, y2: 13 },
        SchWire { id: 105, x1: 14, y1: 13, x2: 15, y2: 13 },
        // C1 bottom (11,16) to GND (11,20) and U1.GND (15,17)
        SchWire { id: 106, x1: 11, y1: 16, x2: 11, y2: 20 },
        SchWire { id: 107, x1: 11, y1: 17, x2: 15, y2: 17 },
        // LED drive U1.LED (25,11) -> R2 (28,11..32,11) -> D1 (34,11..38,11) -> GND (40,13)
        SchWire { id: 108, x1: 25, y1: 11, x2: 28, y2: 11 },
        SchWire { id: 109, x1: 32, y1: 11, x2: 34, y2: 11 },
        SchWire { id: 110, x1: 38, y1: 11, x2: 40, y2: 11 },
        SchWire { id: 111, x1: 40, y1: 11, x2: 40, y2: 13 },
        // UART TX/RX to J1 (34,17 and 34,19)
        SchWire { id: 112, x1: 25, y1: 13, x2: 30, y2: 13 },
        SchWire { id: 113, x1: 30, y1: 13, x2: 30, y2: 17 },
        SchWire { id: 114, x1: 30, y1: 17, x2: 34, y2: 17 },
        SchWire { id: 115, x1: 25, y1: 15, x2: 28, y2: 15 },
        SchWire { id: 116, x1: 28, y1: 15, x2: 28, y2: 19 },
        SchWire { id: 117, x1: 28, y1: 19, x2: 34, y2: 19 },
    ];

    SchematicSheet {
        title: "JAC-MCU-Controller".into(),
        rev: "Rev 1.2".into(),
        components,
        wires,
    }
}

impl SchematicPanel {
    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn grid_to_screen(&self, rect: Rect, gx: f32, gy: f32) -> Pos2 {
        Pos2::new(
            rect.center().x + (gx + self.pan.x) * self.zoom,
            rect.center().y + (gy + self.pan.y) * self.zoom,
        )
    }

    fn screen_to_grid_f(&self, rect: Rect, pos: Pos2) -> (f32, f32) {
        (
            (pos.x - rect.center().x) / self.zoom - self.pan.x,
            (pos.y - rect.center().y) / self.zoom - self.pan.y,
        )
    }

    fn screen_to_grid(&self, rect: Rect, pos: Pos2) -> (i32, i32) {
        let (fx, fy) = self.screen_to_grid_f(rect, pos);
        (fx.round() as i32, fy.round() as i32)
    }

    fn fit_view(&mut self, rect: Rect) {
        if self.sheet.components.is_empty() {
            self.pan = Vec2::new(-20.0, -14.0);
            self.zoom = 16.0;
            self.first_fit = false;
            return;
        }
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        let mut min_y = i32::MAX;
        let mut max_y = i32::MIN;
        for c in &self.sheet.components {
            min_x = min_x.min(c.gx - 6);
            max_x = max_x.max(c.gx + 6);
            min_y = min_y.min(c.gy - 5);
            max_y = max_y.max(c.gy + 5);
        }
        let span_x = (max_x - min_x).max(16) as f32;
        let span_y = (max_y - min_y).max(12) as f32;
        self.zoom = ((rect.width() * 0.82) / span_x)
            .min((rect.height() * 0.82) / span_y)
            .clamp(8.0, 34.0);
        self.pan = Vec2::new(-((min_x + max_x) as f32 * 0.5), -((min_y + max_y) as f32 * 0.5));
        self.first_fit = false;
    }

    /// Detect 3-way+ junctions (wire endpoints meeting or T-intersections along wire segments).
    fn compute_junctions(&self) -> Vec<(i32, i32)> {
        let mut degree: HashMap<(i32, i32), usize> = HashMap::new();
        for w in &self.sheet.wires {
            *degree.entry((w.x1, w.y1)).or_insert(0) += 1;
            *degree.entry((w.x2, w.y2)).or_insert(0) += 1;
        }
        // Check T-junctions where one wire endpoint lies strictly inside another wire
        let endpoints: Vec<(i32, i32)> = degree.keys().copied().collect();
        for pt in endpoints {
            for w in &self.sheet.wires {
                if point_strictly_on_ortho_seg(pt, (w.x1, w.y1), (w.x2, w.y2)) {
                    *degree.entry(pt).or_insert(0) += 2;
                }
            }
        }
        degree
            .into_iter()
            .filter_map(|(pt, deg)| if deg >= 3 { Some(pt) } else { None })
            .collect()
    }

    fn run_erc(&mut self) {
        let mut issues = Vec::new();
        let mut ref_counts: HashMap<&str, usize> = HashMap::new();
        for c in &self.sheet.components {
            *ref_counts.entry(c.refdes.as_str()).or_insert(0) += 1;
        }
        for c in &self.sheet.components {
            if ref_counts.get(c.refdes.as_str()).copied().unwrap_or(0) > 1 {
                issues.push(ErcIssue {
                    gx: c.gx,
                    gy: c.gy,
                    severity: "ERR",
                    message: format!("Duplicate RefDes '{}'", c.refdes),
                });
            }
            for pin in &c.pins {
                let pt = c.pin_world_grid(pin);
                let connected = self.sheet.wires.iter().any(|w| {
                    pt == (w.x1, w.y1)
                        || pt == (w.x2, w.y2)
                        || point_strictly_on_ortho_seg(pt, (w.x1, w.y1), (w.x2, w.y2))
                }) || self.sheet.components.iter().any(|other| {
                    other.id != c.id && other.pins.iter().any(|op| other.pin_world_grid(op) == pt)
                });
                if !connected {
                    issues.push(ErcIssue {
                        gx: pt.0,
                        gy: pt.1,
                        severity: "WARN",
                        message: format!("Unconnected pin {}.{} ({})", c.refdes, pin.num, pin.name),
                    });
                }
            }
        }
        if !self.sheet.components.iter().any(|c| c.kind == SymbolKind::Gnd) {
            issues.push(ErcIssue {
                gx: 0,
                gy: 0,
                severity: "WARN",
                message: "No GND reference symbol found on sheet".into(),
            });
        }
        self.erc_issues = issues;
        self.cached_junctions = self.compute_junctions();
    }

    fn drop_component(&mut self, kind: SymbolKind) {
        let id = self.alloc_id();
        let idx = self.sheet.components.iter().filter(|c| c.kind == kind).count() + 1;
        let refdes = format!("{}{idx}", kind.prefix());
        let val = match kind {
            SymbolKind::Resistor => "10k",
            SymbolKind::Capacitor => "100nF",
            SymbolKind::Inductor => "10uH",
            SymbolKind::Led => "RED",
            SymbolKind::Mcu => "MCU-8",
            SymbolKind::Connector => "HDR-4",
            SymbolKind::Vcc => "+3V3",
            SymbolKind::Gnd => "GND",
        };
        let gx = (-self.pan.x).round() as i32 + ((id as i32 % 5) - 2) * 2;
        let gy = (-self.pan.y).round() as i32 + (((id as i32 / 5) % 3) - 1) * 2;
        self.sheet.components.push(make_symbol(id, kind, &refdes, val, gx, gy, 0));
        self.selected = Some(SchSel::Comp(id));
        self.mode = SchMode::Select;
        self.run_erc();
    }

    fn sync_server(&mut self, egui_ctx: egui::Context, push: bool) {
        if self.syncing {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.syncing = true;
        self.status_msg = if push { "Pushing schematic to :5051..." } else { "Syncing schematic from :5051..." }.into();
        let tx = self.sync_tx.clone();
        let body = if push { serde_json::to_string(&self.sheet).ok() } else { None };
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    if let Some(json) = body {
                        match client
                            .post("http://127.0.0.1:5051/api/schematic")
                            .timeout(Duration::from_secs(4))
                            .header("Content-Type", "application/json")
                            .body(json)
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => SchSyncMsg::Status("Pushed schematic to :5051".into()),
                            Ok(r) => SchSyncMsg::Status(format!(":5051 POST {}", r.status())),
                            Err(_) => SchSyncMsg::Status("Offline (:5051 unreachable) — local mode".into()),
                        }
                    } else {
                        match client
                            .get("http://127.0.0.1:5051/api/schematic")
                            .timeout(Duration::from_secs(4))
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => match r.json::<SchematicSheet>().await {
                                Ok(s) => SchSyncMsg::Loaded(s, "Synced schematic from :5051".into()),
                                Err(e) => SchSyncMsg::Status(format!("Parse error: {e}")),
                            },
                            Ok(r) => SchSyncMsg::Status(format!(":5051 returned {}", r.status())),
                            Err(_) => SchSyncMsg::Status("Offline (:5051 unreachable) — local sheet active".into()),
                        }
                    }
                }
                None => SchSyncMsg::Status("HTTP client error".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn poll_server_revision(&mut self, egui_ctx: egui::Context) {
        if self.poll_inflight {
            return;
        }
        let Some(rt) = shared_rt() else {
            return;
        };
        self.last_poll = std::time::Instant::now();
        self.poll_inflight = true;
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let mut sent = false;
            if let Some(client) = shared_http() {
                if let Ok(r) = client
                    .get("http://127.0.0.1:5051/health")
                    .timeout(Duration::from_millis(700))
                    .send()
                    .await
                {
                    if let Ok(v) = r.json::<serde_json::Value>().await {
                        let rev = v.get("revision").and_then(|x| x.as_u64()).unwrap_or(0);
                        let n = v.get("n_components").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                        if rev > 0 {
                            let _ = tx.send(SchSyncMsg::ServerRev(rev, n));
                            sent = true;
                        }
                    }
                }
            }
            if !sent {
                let _ = tx.send(SchSyncMsg::PollDone);
            }
            egui_ctx.request_repaint();
        });
    }

    pub fn trigger_sync(&mut self, egui_ctx: egui::Context) {
        self.sync_server(egui_ctx, false);
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;

        if self.live_watch && !self.syncing && !self.poll_inflight && self.last_poll.elapsed().as_millis() >= 1200 {
            self.poll_server_revision(ui.ctx().clone());
        }
        if self.live_watch {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(1200));
        }

        // Auto-refresh live whenever the AI agent mutates the schematic via jac__pcb_* tools
        if ctx.pcb_revision > self.last_seen_revision && !self.syncing {
            self.last_seen_revision = ctx.pcb_revision;
            self.sync_server(ui.ctx().clone(), false);
        }

        // Cross-probing: mirror component selection from PCB panel
        if ctx.cross_probe_ref.is_some() && *ctx.cross_probe_ref != self.last_probed_ref {
            if let Some(ref target_ref) = *ctx.cross_probe_ref {
                if let Some(c) = self.sheet.components.iter().find(|c| c.refdes == *target_ref) {
                    self.selected = Some(SchSel::Comp(c.id));
                    self.pan = Vec2::new(-(c.gx as f32), -(c.gy as f32));
                    self.status_msg = format!("Cross-probed {}", c.refdes);
                }
            }
            self.last_probed_ref = ctx.cross_probe_ref.clone();
        }

        let mut need_pull = false;
        while let Ok(msg) = self.sync_rx.try_recv() {
            match msg {
                SchSyncMsg::Loaded(s, st) => {
                    self.syncing = false;
                    self.next_id = next_sheet_id(&s);
                    self.sheet = s;
                    self.selected = None;
                    self.first_fit = true;
                    self.status_msg = st;
                    self.run_erc();
                }
                SchSyncMsg::ServerRev(rev, n_comps) => {
                    self.poll_inflight = false;
                    if rev != self.server_rev && n_comps > 0 {
                        self.server_rev = rev;
                        need_pull = true;
                    }
                }
                SchSyncMsg::PollDone => {
                    self.poll_inflight = false;
                }
                SchSyncMsg::Status(st) => {
                    self.syncing = false;
                    self.status_msg = st;
                }
            }
        }
        if need_pull && !self.syncing {
            self.sync_server(ui.ctx().clone(), false);
        }

        // Top toolbar — calm primary actions + grouped right menus
        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    let m_btn = |ui: &mut Ui, active: bool, lbl: &str| {
                        ui.add(
                            egui::Button::new(RichText::new(lbl).size(11.5).color(if active { Color32::WHITE } else { pal.fg }))
                                .fill(if active { pal.accent } else { pal.surface })
                                .corner_radius(CornerRadius::same(5)),
                        )
                        .clicked()
                    };

                    if m_btn(ui, self.mode == SchMode::Select, "Select") {
                        self.mode = SchMode::Select;
                        self.wire_start = None;
                    }
                    if m_btn(ui, self.mode == SchMode::Wire, "Wire (W)") {
                        self.mode = SchMode::Wire;
                    }

                    ui.separator();

                    ui.menu_button(RichText::new("+ Place ▾").size(11.5).color(pal.fg), |ui| {
                        for (lbl, kind) in [
                            ("Resistor (R)", SymbolKind::Resistor),
                            ("Capacitor (C)", SymbolKind::Capacitor),
                            ("Inductor (L)", SymbolKind::Inductor),
                            ("LED (D)", SymbolKind::Led),
                            ("MCU / IC (U)", SymbolKind::Mcu),
                            ("Connector (J)", SymbolKind::Connector),
                            ("Power (+3V3 / VCC)", SymbolKind::Vcc),
                            ("Ground (GND)", SymbolKind::Gnd),
                        ] {
                            if ui.button(lbl).clicked() {
                                self.drop_component(kind);
                                ui.close_menu();
                            }
                        }
                    });

                    let erc_col = if self.erc_issues.iter().any(|e| e.severity == "ERR") {
                        pal.error
                    } else if !self.erc_issues.is_empty() {
                        pal.amber
                    } else {
                        pal.success
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(format!("ERC ({})", self.erc_issues.len())).size(11.5).color(erc_col))
                                .fill(pal.surface)
                                .corner_radius(CornerRadius::same(5)),
                        )
                        .on_hover_text("Toggle ERC markers and re-run check")
                        .clicked()
                    {
                        self.show_erc = !self.show_erc;
                        self.run_erc();
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        if ui.selectable_label(self.show_inspector, RichText::new("Inspector").size(11.5)).clicked() {
                            self.show_inspector = !self.show_inspector;
                        }

                        let sync_lbl = if self.syncing {
                            RichText::new("◌ Syncing").size(11.0).color(pal.amber)
                        } else if self.live_watch {
                            RichText::new("● Live").size(11.0).color(pal.success)
                        } else {
                            RichText::new("○ Offline").size(11.0).color(pal.dim)
                        };
                        ui.menu_button(sync_lbl, |ui| {
                            ui.checkbox(&mut self.live_watch, "Auto-sync :5051");
                            ui.separator();
                            if ui.button("↻ Pull from :5051").clicked() {
                                self.sync_server(ui.ctx().clone(), false);
                                ui.close_menu();
                            }
                            if ui.button("↑ Push to :5051").clicked() {
                                self.sync_server(ui.ctx().clone(), true);
                                ui.close_menu();
                            }
                        });

                        ui.menu_button(RichText::new("File ▾").size(11.5).color(pal.dim), |ui| {
                            if ui.button("Open Schematic JSON...").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("Schematic JSON", &["json"]).pick_file() {
                                    if let Some(s) = std::fs::read_to_string(&p)
                                        .ok()
                                        .and_then(|t| serde_json::from_str::<SchematicSheet>(&t).ok())
                                    {
                                        self.next_id = next_sheet_id(&s);
                                        self.sheet = s;
                                        self.selected = None;
                                        self.first_fit = true;
                                        self.run_erc();
                                        self.status_msg = format!("Loaded {}", p.file_name().unwrap_or_default().to_string_lossy());
                                    }
                                }
                                ui.close_menu();
                            }
                            if ui.button("Save Schematic JSON...").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .set_file_name(format!("{}.sch.json", self.sheet.title))
                                    .add_filter("Schematic JSON", &["json"])
                                    .save_file()
                                {
                                    if let Ok(t) = serde_json::to_string_pretty(&self.sheet) {
                                        if std::fs::write(&p, t).is_ok() {
                                            self.status_msg = format!("Saved {}", p.file_name().unwrap_or_default().to_string_lossy());
                                        }
                                    }
                                }
                                ui.close_menu();
                            }
                        });

                        ui.menu_button(RichText::new("View ▾").size(11.5).color(pal.dim), |ui| {
                            if ui.button("Fit Sheet to View").clicked() {
                                self.first_fit = true;
                                ui.close_menu();
                            }
                            ui.separator();
                            ui.checkbox(&mut self.light_sheet, "Light Paper Theme");
                            ui.checkbox(&mut self.show_erc, "ERC Markers");
                        });

                        ui.label(RichText::new(&self.status_msg).size(10.5).color(pal.dim));
                    });
                });
            });

        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0_f32, pal.border),
        );

        let avail = ui.available_rect_before_wrap();
        let max_sw = (avail.width() * 0.45).clamp(170.0, 520.0);
        let mut side_w = if self.show_inspector {
            jac_ui::splitter::load_split(ui, "sch_insp_w", 248.0, 170.0, max_sw)
        } else {
            0.0
        };
        let canvas_rect = Rect::from_min_max(avail.min, Pos2::new(avail.max.x - side_w, avail.max.y));

        if self.first_fit && canvas_rect.width() > 40.0 && canvas_rect.height() > 40.0 {
            self.fit_view(canvas_rect);
        }

        let prev_sel = self.selected;
        let resp = ui.allocate_rect(canvas_rect, Sense::click_and_drag());
        self.handle_input(ui, canvas_rect, &resp);
        if self.selected != prev_sel {
            if let Some(SchSel::Comp(cid)) = self.selected {
                if let Some(c) = self.sheet.components.iter().find(|c| c.id == cid) {
                    *ctx.cross_probe_ref = Some(c.refdes.clone());
                    self.last_probed_ref = Some(c.refdes.clone());
                }
            }
        }
        self.paint_sheet(ui.painter_at(canvas_rect), canvas_rect, pal, resp.hover_pos());

        // Right Resizable Inspector
        if self.show_inspector && side_w > 120.0 {
            let side_rect = Rect::from_min_max(Pos2::new(canvas_rect.max.x, avail.min.y), avail.max);
            ui.painter().rect_filled(side_rect, CornerRadius::ZERO, pal.chrome);
            let mut side_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(side_rect.shrink2(Vec2::new(8.0, 6.0)))
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            let mut insp_action: Option<(Option<String>, Option<jac_core::types::PanelId>)> = None;
            self.paint_inspector(&mut side_ui, pal, &mut insp_action);
            if jac_ui::splitter::v_splitter(
                ui,
                "sch_insp_split",
                side_rect.min.x,
                side_rect.y_range(),
                &mut side_w,
                248.0,
                170.0,
                max_sw,
                true,
                pal,
            ) {
                jac_ui::splitter::store_split(ui, "sch_insp_w", side_w);
            }
            if let Some((seed, open_p)) = insp_action {
                if seed.is_some() {
                    ctx.seed_chat = seed;
                }
                if open_p.is_some() {
                    ctx.open_panel = open_p;
                }
            }
        }
    }

    fn handle_input(&mut self, ui: &Ui, rect: Rect, resp: &egui::Response) {
        let wants_kb = ui.ctx().wants_keyboard_input();

        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.1 {
                let hp = resp.hover_pos().unwrap_or(rect.center());
                let (gx0, gy0) = self.screen_to_grid_f(rect, hp);
                let factor = (1.0 + scroll * 0.0025).clamp(0.78, 1.32);
                self.zoom = (self.zoom * factor).clamp(6.0, 48.0);
                let (gx1, gy1) = self.screen_to_grid_f(rect, hp);
                self.pan.x += gx1 - gx0;
                self.pan.y += gy1 - gy0;
            }
        }

        if resp.dragged_by(PointerButton::Middle) || resp.dragged_by(PointerButton::Secondary) {
            let d = resp.drag_delta();
            self.pan.x += d.x / self.zoom;
            self.pan.y += d.y / self.zoom;
        }

        if resp.secondary_clicked() && self.wire_start.is_some() {
            self.wire_start = None;
        }

        if !wants_kb {
            if ui.input(|i| i.key_pressed(Key::W)) {
                self.mode = SchMode::Wire;
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.wire_start = None;
                self.mode = SchMode::Select;
            }
            if ui.input(|i| i.key_pressed(Key::Space)) && self.mode == SchMode::Wire {
                self.elbow_horiz_first = !self.elbow_horiz_first;
            }
            if ui.input(|i| i.key_pressed(Key::R)) {
                if let Some(SchSel::Comp(cid)) = self.selected {
                    if let Some(c) = self.sheet.components.iter_mut().find(|c| c.id == cid) {
                        c.rot_deg = (c.rot_deg + 90) % 360;
                        self.run_erc();
                    }
                }
            }
            if ui.input(|i| i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace)) {
                if let Some(sel) = self.selected.take() {
                    match sel {
                        SchSel::Comp(id) => self.sheet.components.retain(|c| c.id != id),
                        SchSel::Wire(id) => self.sheet.wires.retain(|w| w.id != id),
                    }
                    self.run_erc();
                }
            }
        }

        if let Some(pos) = resp.interact_pointer_pos() {
            let (fx, fy) = self.screen_to_grid_f(rect, pos);
            let (gx, gy) = (fx.round() as i32, fy.round() as i32);
            match self.mode {
                SchMode::Select => {
                    if resp.drag_started_by(PointerButton::Primary) {
                        if let Some(cid) = self.hit_component(fx, fy) {
                            self.selected = Some(SchSel::Comp(cid));
                            if let Some(c) = self.sheet.components.iter().find(|c| c.id == cid) {
                                self.dragging_comp = Some((cid, gx - c.gx, gy - c.gy));
                            }
                        }
                    } else if resp.dragged_by(PointerButton::Primary) {
                        if let Some((cid, ox, oy)) = self.dragging_comp {
                            if let Some(c) = self.sheet.components.iter_mut().find(|c| c.id == cid) {
                                c.gx = gx - ox;
                                c.gy = gy - oy;
                            }
                        }
                    } else if resp.drag_stopped_by(PointerButton::Primary) {
                        if self.dragging_comp.take().is_some() {
                            self.run_erc();
                        }
                    } else if resp.clicked_by(PointerButton::Primary) {
                        if let Some(cid) = self.hit_component(fx, fy) {
                            self.selected = Some(SchSel::Comp(cid));
                        } else if let Some(wid) = self.hit_wire(fx, fy) {
                            self.selected = Some(SchSel::Wire(wid));
                        } else {
                            self.selected = None;
                        }
                    }
                }
                SchMode::Wire => {
                    if resp.clicked_by(PointerButton::Primary) {
                        let target = self.snap_pin_or_grid(fx, fy);
                        if let Some(start) = self.wire_start {
                            if start != target {
                                let elbow = if self.elbow_horiz_first {
                                    (target.0, start.1)
                                } else {
                                    (start.0, target.1)
                                };
                                if start != elbow {
                                    let id = self.alloc_id();
                                    self.sheet.wires.push(SchWire {
                                        id,
                                        x1: start.0,
                                        y1: start.1,
                                        x2: elbow.0,
                                        y2: elbow.1,
                                    });
                                }
                                if elbow != target {
                                    let id = self.alloc_id();
                                    self.sheet.wires.push(SchWire {
                                        id,
                                        x1: elbow.0,
                                        y1: elbow.1,
                                        x2: target.0,
                                        y2: target.1,
                                    });
                                }
                                self.run_erc();
                            }
                            // Stop wire chain if clicked directly on a pin, else continue
                            if self.is_pin_at(target) {
                                self.wire_start = None;
                            } else {
                                self.wire_start = Some(target);
                            }
                        } else {
                            self.wire_start = Some(target);
                        }
                    }
                }
            }
        }
    }

    fn snap_pin_or_grid(&self, fx: f32, fy: f32) -> (i32, i32) {
        let mut best: Option<(f32, (i32, i32))> = None;
        for c in &self.sheet.components {
            for pin in &c.pins {
                let pt = c.pin_world_grid(pin);
                let d = ((pt.0 as f32 - fx).powi(2) + (pt.1 as f32 - fy).powi(2)).sqrt();
                if d < 0.85 && best.map_or(true, |b| d < b.0) {
                    best = Some((d, pt));
                }
            }
        }
        best.map(|b| b.1).unwrap_or((fx.round() as i32, fy.round() as i32))
    }

    fn is_pin_at(&self, pt: (i32, i32)) -> bool {
        self.sheet.components.iter().any(|c| c.pins.iter().any(|p| c.pin_world_grid(p) == pt))
    }

    fn hit_component(&self, fx: f32, fy: f32) -> Option<u32> {
        for c in self.sheet.components.iter().rev() {
            let (hw, hh) = match c.kind {
                SymbolKind::Mcu => (4.5, 4.2),
                SymbolKind::Connector => (2.4, 4.0),
                SymbolKind::Vcc | SymbolKind::Gnd => (1.8, 2.2),
                _ => (2.2, 1.6),
            };
            let (rw, rh) = if c.rot_deg.rem_euclid(180) == 90 { (hh, hw) } else { (hw, hh) };
            if (fx - c.gx as f32).abs() <= rw && (fy - c.gy as f32).abs() <= rh {
                return Some(c.id);
            }
        }
        None
    }

    fn hit_wire(&self, fx: f32, fy: f32) -> Option<u32> {
        for w in self.sheet.wires.iter().rev() {
            let d = seg_dist(fx, fy, w.x1 as f32, w.y1 as f32, w.x2 as f32, w.y2 as f32);
            if d < 0.45 {
                return Some(w.id);
            }
        }
        None
    }

    fn paint_sheet(&self, p: Painter, rect: Rect, pal: &jac_ui::theme::JacPalette, hover_pos: Option<Pos2>) {
        let (bg, dot_col, wire_col, sym_col, ic_fill, text_col, pin_col) = if self.light_sheet {
            (
                Color32::from_rgb(249, 248, 243),
                Color32::from_rgb(198, 200, 194),
                Color32::from_rgb(18, 128, 56),
                Color32::from_rgb(142, 34, 34),
                Color32::from_rgb(252, 246, 224),
                Color32::from_rgb(26, 36, 56),
                Color32::from_rgb(165, 42, 42),
            )
        } else {
            (
                pal.bg,
                Color32::from_rgba_unmultiplied(130, 145, 175, 58),
                Color32::from_rgb(76, 212, 118),
                Color32::from_rgb(235, 110, 110),
                Color32::from_rgb(28, 33, 44),
                pal.fg,
                Color32::from_rgb(245, 185, 66),
            )
        };

        p.rect_filled(rect, CornerRadius::ZERO, bg);

        // Adaptive 50-mil dot grid
        let step = if self.zoom < 9.0 { 2 } else { 1 };
        let (x0, y0) = self.screen_to_grid_f(rect, rect.min);
        let (x1, y1) = self.screen_to_grid_f(rect, rect.max);
        let gx0 = ((x0.floor() as i32) / step) * step;
        let gx1 = (x1.ceil() as i32) + step;
        let gy0 = ((y0.floor() as i32) / step) * step;
        let gy1 = (y1.ceil() as i32) + step;
        let mut gx = gx0;
        while gx <= gx1 {
            let mut gy = gy0;
            while gy <= gy1 {
                let s = self.grid_to_screen(rect, gx as f32, gy as f32);
                let r = if gx % 5 == 0 && gy % 5 == 0 { 1.4 } else { 0.9 };
                p.circle_filled(s, r, dot_col);
                gy += step;
            }
            gx += step;
        }

        // Engineering sheet border & title block
        let border_col = if self.light_sheet { Color32::from_rgb(185, 182, 170) } else { pal.border_strong };
        p.rect_stroke(rect.shrink(6.0), CornerRadius::ZERO, Stroke::new(1.0, border_col), StrokeKind::Inside);
        let tb = Rect::from_min_max(Pos2::new(rect.max.x - 210.0, rect.max.y - 44.0), Pos2::new(rect.max.x - 6.0, rect.max.y - 6.0));
        p.rect_filled(tb, CornerRadius::ZERO, if self.light_sheet { Color32::from_rgb(242, 240, 232) } else { pal.surface });
        p.rect_stroke(tb, CornerRadius::ZERO, Stroke::new(1.0, border_col), StrokeKind::Inside);
        p.text(tb.left_top() + Vec2::new(7.0, 5.0), Align2::LEFT_TOP, &self.sheet.title, FontId::monospace(10.5), text_col);
        p.text(
            tb.left_bottom() + Vec2::new(7.0, -5.0),
            Align2::LEFT_BOTTOM,
            format!("{}  ·  Grid: {:.0} mil", self.sheet.rev, GRID_MIL),
            FontId::monospace(9.0),
            if self.light_sheet { Color32::from_rgb(100, 106, 114) } else { pal.dim },
        );

        // Wires
        for w in &self.sheet.wires {
            let a = self.grid_to_screen(rect, w.x1 as f32, w.y1 as f32);
            let b = self.grid_to_screen(rect, w.x2 as f32, w.y2 as f32);
            let sel = self.selected == Some(SchSel::Wire(w.id));
            p.line_segment([a, b], Stroke::new(if sel { 3.2 } else { 2.0 }, if sel { pal.accent } else { wire_col }));
        }

        // Automatic 3-way junction dots (cached on sheet edits)
        for &(jx, jy) in &self.cached_junctions {
            let s = self.grid_to_screen(rect, jx as f32, jy as f32);
            p.circle_filled(s, (self.zoom * 0.24).clamp(3.2, 6.0), wire_col);
        }

        // Components & symbols
        for c in &self.sheet.components {
            let is_sel = self.selected == Some(SchSel::Comp(c.id));
            self.paint_symbol(&p, rect, c, is_sel, sym_col, ic_fill, text_col, pin_col, pal.accent);
        }

        // Live Manhattan wire preview
        if self.mode == SchMode::Wire {
            if let (Some(start), Some(hp)) = (self.wire_start, hover_pos) {
                let (fx, fy) = self.screen_to_grid_f(rect, hp);
                let target = self.snap_pin_or_grid(fx, fy);
                let elbow = if self.elbow_horiz_first { (target.0, start.1) } else { (start.0, target.1) };
                let a = self.grid_to_screen(rect, start.0 as f32, start.1 as f32);
                let m = self.grid_to_screen(rect, elbow.0 as f32, elbow.1 as f32);
                let b = self.grid_to_screen(rect, target.0 as f32, target.1 as f32);
                let preview_col = pal.accent;
                p.line_segment([a, m], Stroke::new(2.0, preview_col));
                p.line_segment([m, b], Stroke::new(2.0, preview_col));
                p.circle_stroke(b, 4.5, Stroke::new(1.5, preview_col));
            }
        }

        // ERC markers
        if self.show_erc {
            for issue in &self.erc_issues {
                let s = self.grid_to_screen(rect, issue.gx as f32, issue.gy as f32);
                let col = if issue.severity == "ERR" { pal.error } else { pal.amber };
                p.circle_stroke(s, 5.5, Stroke::new(1.6, col));
            }
        }

        // Bottom-left status hint
        let hint = if self.mode == SchMode::Wire {
            "WIRE MODE · Click pin/grid · Space: flip elbow · Right-click/Esc: finish"
        } else {
            "SELECT MODE · Drag to move · R: rotate 90° · W: wire · Del: delete"
        };
        p.text(
            Pos2::new(rect.min.x + 12.0, rect.max.y - 12.0),
            Align2::LEFT_BOTTOM,
            hint,
            FontId::monospace(10.0),
            if self.light_sheet { Color32::from_rgb(95, 100, 110) } else { pal.dim },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_symbol(
        &self,
        p: &Painter,
        rect: Rect,
        c: &SchComponent,
        selected: bool,
        sym_col: Color32,
        ic_fill: Color32,
        text_col: Color32,
        pin_col: Color32,
        sel_col: Color32,
    ) {
        let stroke_col = if selected { sel_col } else { sym_col };
        let xf = |lx: f32, ly: f32| -> Pos2 {
            let (rx, ry) = match c.rot_deg.rem_euclid(360) {
                90 => (-ly, lx),
                180 => (-lx, -ly),
                270 => (ly, -lx),
                _ => (lx, ly),
            };
            self.grid_to_screen(rect, c.gx as f32 + rx, c.gy as f32 + ry)
        };
        let sw = Stroke::new(if selected { 2.4 } else { 1.8 }, stroke_col);
        // Actual pin span so leads always meet real pin coordinates (e.g. ±2 or ±3 grid steps)
        let pin_span = c
            .pins
            .iter()
            .map(|pin| pin.gx.abs().max(pin.gy.abs()))
            .max()
            .unwrap_or(2)
            .max(2) as f32;

        let mut dynamic_top_y: Option<f32> = None;

        match c.kind {
            SymbolKind::Resistor => {
                p.line_segment([xf(-pin_span, 0.0), xf(-1.1, 0.0)], sw);
                p.line_segment([xf(1.1, 0.0), xf(pin_span, 0.0)], sw);
                let pts = [
                    xf(-1.1, 0.0),
                    xf(-0.85, -0.45),
                    xf(-0.45, 0.45),
                    xf(0.0, -0.45),
                    xf(0.45, 0.45),
                    xf(0.85, -0.45),
                    xf(1.1, 0.0),
                ];
                for pair in pts.windows(2) {
                    p.line_segment([pair[0], pair[1]], sw);
                }
            }
            SymbolKind::Capacitor => {
                p.line_segment([xf(-pin_span, 0.0), xf(-0.28, 0.0)], sw);
                p.line_segment([xf(0.28, 0.0), xf(pin_span, 0.0)], sw);
                p.line_segment([xf(-0.28, -0.75), xf(-0.28, 0.75)], Stroke::new(2.4, stroke_col));
                p.line_segment([xf(0.28, -0.75), xf(0.28, 0.75)], Stroke::new(2.4, stroke_col));
            }
            SymbolKind::Inductor => {
                p.line_segment([xf(-pin_span, 0.0), xf(-1.2, 0.0)], sw);
                p.line_segment([xf(1.2, 0.0), xf(pin_span, 0.0)], sw);
                for k in 0..4 {
                    let cx = -0.9 + k as f32 * 0.6;
                    let mut pts = Vec::with_capacity(9);
                    for s in 0..=8 {
                        let a = std::f32::consts::PI * (1.0 - s as f32 / 8.0);
                        pts.push(xf(cx + a.cos() * 0.3, -a.sin() * 0.45));
                    }
                    for pair in pts.windows(2) {
                        p.line_segment([pair[0], pair[1]], sw);
                    }
                }
            }
            SymbolKind::Led => {
                p.line_segment([xf(-pin_span, 0.0), xf(-0.6, 0.0)], sw);
                p.line_segment([xf(0.6, 0.0), xf(pin_span, 0.0)], sw);
                let tri = vec![xf(-0.6, -0.55), xf(-0.6, 0.55), xf(0.55, 0.0)];
                p.add(egui::Shape::convex_polygon(tri, stroke_col.gamma_multiply(0.22), sw));
                p.line_segment([xf(0.58, -0.55), xf(0.58, 0.55)], Stroke::new(2.2, stroke_col));
                p.line_segment([xf(0.1, -0.7), xf(0.65, -1.25)], Stroke::new(1.3, stroke_col));
                p.line_segment([xf(0.55, -0.6), xf(1.1, -1.15)], Stroke::new(1.3, stroke_col));
            }
            SymbolKind::Mcu | SymbolKind::Connector => {
                let min_px = c.pins.iter().map(|pin| pin.gx).min().unwrap_or(-4) as f32;
                let max_px = c.pins.iter().map(|pin| pin.gx).max().unwrap_or(4) as f32;
                let min_py = c.pins.iter().map(|pin| pin.gy).min().unwrap_or(-3) as f32;
                let max_py = c.pins.iter().map(|pin| pin.gy).max().unwrap_or(3) as f32;
                let dual_sided = min_px < 0.0 && max_px > 0.0;
                let (bx0, bx1) = if dual_sided {
                    ((min_px + 1.2).min(-2.2), (max_px - 1.2).max(2.2))
                } else if min_px < 0.0 {
                    ((min_px + 1.2).min(-0.6), 2.0)
                } else {
                    (-2.0, (max_px - 1.2).max(0.6))
                };
                let by0 = min_py - 1.0;
                let by1 = max_py + 1.0;
                dynamic_top_y = Some(by0 - 0.8);
                let box_r = Rect::from_two_pos(xf(bx0, by0), xf(bx1, by1));
                p.rect_filled(box_r, CornerRadius::same(3), ic_fill);
                p.rect_stroke(box_r, CornerRadius::same(3), sw, StrokeKind::Inside);
                for pin in &c.pins {
                    let tip = xf(pin.gx as f32, pin.gy as f32);
                    let on_left = pin.gx < 0 || !dual_sided;
                    let edge_x = if on_left { bx0 } else { bx1 };
                    let edge = xf(edge_x, pin.gy as f32);
                    p.line_segment([tip, edge], sw);
                    let lbl_pos = xf(if on_left { bx0 + 0.35 } else { bx1 - 0.35 }, pin.gy as f32);
                    let align = if on_left { Align2::LEFT_CENTER } else { Align2::RIGHT_CENTER };
                    p.text(lbl_pos, align, &pin.name, FontId::monospace((self.zoom * 0.54).clamp(8.0, 11.5)), text_col);
                }
            }
            SymbolKind::Vcc => {
                let py = c.pins.first().map(|p| p.gy as f32).unwrap_or(2.0);
                p.line_segment([xf(0.0, py), xf(0.0, 0.3)], sw);
                p.line_segment([xf(-0.8, 0.3), xf(0.8, 0.3)], Stroke::new(2.5, stroke_col));
            }
            SymbolKind::Gnd => {
                let py = c.pins.first().map(|p| p.gy as f32).unwrap_or(-2.0);
                p.line_segment([xf(0.0, py), xf(0.0, -0.2)], sw);
                p.line_segment([xf(-0.9, -0.2), xf(0.9, -0.2)], sw);
                p.line_segment([xf(-0.58, 0.25), xf(0.58, 0.25)], sw);
                p.line_segment([xf(-0.26, 0.7), xf(0.26, 0.7)], sw);
            }
        }

        // Pin contact circles
        for pin in &c.pins {
            let (px, py) = c.pin_world_grid(pin);
            let s = self.grid_to_screen(rect, px as f32, py as f32);
            p.circle_stroke(s, 2.6, Stroke::new(1.3, pin_col));
        }

        // RefDes + Value labels
        let center = self.grid_to_screen(rect, c.gx as f32, c.gy as f32);
        let label_offset_y = if let Some(top_g) = dynamic_top_y {
            top_g * self.zoom
        } else {
            match c.kind {
                SymbolKind::Vcc => -(0.7 * self.zoom),
                SymbolKind::Gnd => 1.45 * self.zoom,
                _ => -(1.35 * self.zoom),
            }
        };
        if !matches!(c.kind, SymbolKind::Vcc | SymbolKind::Gnd) {
            p.text(
                center + Vec2::new(0.0, label_offset_y),
                Align2::CENTER_CENTER,
                format!("{}  {}", c.refdes, c.value),
                FontId::monospace((self.zoom * 0.65).clamp(9.0, 13.0)),
                text_col,
            );
        } else {
            p.text(
                center + Vec2::new(0.0, label_offset_y),
                Align2::CENTER_CENTER,
                &c.value,
                FontId::monospace((self.zoom * 0.62).clamp(9.0, 12.5)),
                text_col,
            );
        }
    }

    fn paint_inspector(
        &mut self,
        ui: &mut Ui,
        pal: &jac_ui::theme::JacPalette,
        action: &mut Option<(Option<String>, Option<jac_core::types::PanelId>)>,
    ) {
        ui.label(RichText::new("INSPECTOR").size(10.5).strong().color(pal.dim));
        ui.label(RichText::new(&self.status_msg).size(10.5).color(pal.dim));
        ui.separator();

        ScrollArea::vertical().id_salt("sch_insp_scroll").show(ui, |ui| {
            if let Some(SchSel::Comp(cid)) = self.selected {
                let mut changed = false;
                if let Some(c) = self.sheet.components.iter_mut().find(|c| c.id == cid) {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} ({})", c.refdes, c.kind.label())).strong().color(pal.accent));
                        if ui.small_button("Ask JAC").on_hover_text("Seed chat with this symbol").clicked() {
                            *action = Some((
                                Some(format!(
                                    "Review schematic symbol {} ({}, value {}) on sheet \"{}\". Check pin wiring, decoupling, and values.",
                                    c.refdes, c.kind.label(), c.value, self.sheet.title
                                )),
                                Some(jac_core::types::PanelId::Chat),
                            ));
                        }
                        if ui.small_button("→ PCB").on_hover_text("Jump to PCB layout").clicked() {
                            *action = Some((None, Some(jac_core::types::PanelId::Pcb)));
                        }
                    });
                    egui::Grid::new("sch_comp_grid").num_columns(2).spacing([6.0, 4.0]).show(ui, |ui| {
                        ui.label("RefDes");
                        changed |= ui.text_edit_singleline(&mut c.refdes).changed();
                        ui.end_row();
                        ui.label("Value");
                        ui.text_edit_singleline(&mut c.value);
                        ui.end_row();
                        ui.label("Grid X");
                        changed |= ui.add(egui::DragValue::new(&mut c.gx)).changed();
                        ui.end_row();
                        ui.label("Grid Y");
                        changed |= ui.add(egui::DragValue::new(&mut c.gy)).changed();
                        ui.end_row();
                        ui.label("Rot");
                        if ui.button(format!("{}° (+90°)", c.rot_deg)).clicked() {
                            c.rot_deg = (c.rot_deg + 90) % 360;
                            changed = true;
                        }
                        ui.end_row();
                    });
                }
                if changed {
                    self.run_erc();
                }
                ui.add_space(6.0);
                ui.separator();
            } else {
                egui::Grid::new("sch_sheet_grid").num_columns(2).spacing([6.0, 4.0]).show(ui, |ui| {
                    ui.label("Sheet");
                    ui.text_edit_singleline(&mut self.sheet.title);
                    ui.end_row();
                    ui.label("Rev");
                    ui.text_edit_singleline(&mut self.sheet.rev);
                    ui.end_row();
                });
                ui.add_space(6.0);
                ui.separator();
            }

            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("ERC ({})", self.erc_issues.len())).strong().size(11.0));
                if ui.small_button("Check").clicked() {
                    self.run_erc();
                }
            });
            ui.add_space(4.0);
            if self.erc_issues.is_empty() {
                ui.label(RichText::new("✓ 0 ERC issues").color(pal.success));
            } else {
                for issue in &self.erc_issues {
                    let col = if issue.severity == "ERR" { pal.error } else { pal.amber };
                    egui::Frame::NONE
                        .fill(pal.surface)
                        .corner_radius(CornerRadius::same(5))
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(format!("[{}]", issue.severity)).strong().size(10.0).color(col));
                                ui.label(RichText::new(&issue.message).size(10.5));
                            });
                        });
                    ui.add_space(3.0);
                }
            }
        });
    }
}

fn point_strictly_on_ortho_seg(p: (i32, i32), a: (i32, i32), b: (i32, i32)) -> bool {
    if p == a || p == b {
        return false;
    }
    if a.0 == b.0 && p.0 == a.0 {
        let lo = a.1.min(b.1);
        let hi = a.1.max(b.1);
        return p.1 > lo && p.1 < hi;
    }
    if a.1 == b.1 && p.1 == a.1 {
        let lo = a.0.min(b.0);
        let hi = a.0.max(b.0);
        return p.0 > lo && p.0 < hi;
    }
    false
}

fn seg_dist(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let l2 = dx * dx + dy * dy;
    if l2 < 1e-6 {
        return ((px - x1).powi(2) + (py - y1).powi(2)).sqrt();
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / l2).clamp(0.0, 1.0);
    ((px - (x1 + t * dx)).powi(2) + (py - (y1 + t * dy)).powi(2)).sqrt()
}
