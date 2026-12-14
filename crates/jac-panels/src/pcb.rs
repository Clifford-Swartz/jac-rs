use crate::context::PanelContext;
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{
    Align2, Color32, ColorImage, CornerRadius, FontId, Key, Margin, Painter, PointerButton, Pos2,
    Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;

fn shared_rt() -> Option<&'static tokio::runtime::Runtime> {
    static RT: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("jac-pcb-io")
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopperLayer {
    Front,
    Back,
    In1,
    In2,
}

impl CopperLayer {
    pub fn label(self) -> &'static str {
        match self {
            Self::Front => "F.Cu",
            Self::Back => "B.Cu",
            Self::In1 => "In1.Cu",
            Self::In2 => "In2.Cu",
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Self::Front => Color32::from_rgb(236, 172, 74),
            Self::Back => Color32::from_rgb(78, 134, 244),
            Self::In1 => Color32::from_rgb(56, 202, 194),
            Self::In2 => Color32::from_rgb(158, 122, 240),
        }
    }

    pub fn themed_color(self, theme: u8) -> Color32 {
        match theme {
            3 => match self {
                // KiCad Crimson Pour (@robbederks dark-navy + crimson F.Cu)
                Self::Front => Color32::from_rgb(224, 68, 72),
                Self::Back => Color32::from_rgb(76, 152, 246),
                Self::In1 => Color32::from_rgb(232, 178, 62),
                Self::In2 => Color32::from_rgb(62, 206, 196),
            },
            4 => match self {
                // Classic Matte Obsidian
                Self::Front => Color32::from_rgb(235, 87, 87),
                Self::Back => Color32::from_rgb(86, 156, 246),
                Self::In1 => Color32::from_rgb(232, 178, 62),
                Self::In2 => Color32::from_rgb(68, 206, 198),
            },
            _ => self.color(),
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Front => Self::Back,
            Self::Back => Self::Front,
            Self::In1 => Self::In2,
            Self::In2 => Self::Front,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PadKind {
    Smd,
    Tht,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PcbPad {
    pub num: String,
    pub local_x: f32,
    pub local_y: f32,
    pub w: f32,
    pub h: f32,
    pub drill: f32,
    pub kind: PadKind,
    pub net: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PcbComponent {
    pub id: u32,
    pub refdes: String,
    pub value: String,
    pub footprint: String,
    pub x: f32,
    pub y: f32,
    pub rot_deg: f32,
    pub layer: CopperLayer,
    pub body_w: f32,
    pub body_h: f32,
    pub pads: Vec<PcbPad>,
}

impl PcbComponent {
    pub fn pad_world_pos(&self, pad: &PcbPad) -> (f32, f32) {
        let rad = self.rot_deg.to_radians();
        let (s, c) = rad.sin_cos();
        let rx = pad.local_x * c - pad.local_y * s;
        let ry = pad.local_x * s + pad.local_y * c;
        (self.x + rx, self.y + ry)
    }

    pub fn pad_world_size(&self, pad: &PcbPad) -> (f32, f32) {
        let q = ((self.rot_deg.round() as i32).rem_euclid(180)) / 90;
        if q == 1 {
            (pad.h, pad.w)
        } else {
            (pad.w, pad.h)
        }
    }

    pub fn world_body_size(&self) -> (f32, f32) {
        let q = ((self.rot_deg.round() as i32).rem_euclid(180)) / 90;
        if q == 1 {
            (self.body_h, self.body_w)
        } else {
            (self.body_w, self.body_h)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PcbTrack {
    pub id: u32,
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub width: f32,
    pub layer: CopperLayer,
    pub net: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PcbVia {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub outer_dia: f32,
    pub drill_dia: f32,
    pub net: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetClass {
    pub name: String,
    pub track_width: f32,
    pub clearance: f32,
    pub via_dia: f32,
    pub visible: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SimRefMeta {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub sim_part_id: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub package: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SimLink {
    #[serde(default)]
    pub sim_url: String,
    #[serde(default)]
    pub board_id: String,
    #[serde(default)]
    pub device: String,
    #[serde(default)]
    pub mcu_footprint: String,
    #[serde(default)]
    pub ref_to_sim_part: HashMap<String, String>,
    #[serde(default)]
    pub ref_meta: HashMap<String, SimRefMeta>,
    #[serde(default)]
    pub net_to_sim_ends: HashMap<String, Vec<String>>,
}

fn default_stackup_layers() -> u8 {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeepoutZone {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedKicadViolation {
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub x_mm: f32,
    #[serde(default)]
    pub y_mm: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedKicadDrc {
    #[serde(default)]
    pub kicad_version: String,
    #[serde(default)]
    pub errors: usize,
    #[serde(default)]
    pub warnings: usize,
    #[serde(default)]
    pub unconnected: usize,
    #[serde(default)]
    pub violations: Vec<CachedKicadViolation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PcbZone {
    pub net: String,
    pub layer: CopperLayer,
    #[serde(default)]
    pub poly: Vec<[f32; 2]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DiffPairHud {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub target_ohm: f32,
    #[serde(default)]
    pub pos_len_mm: f32,
    #[serde(default)]
    pub neg_len_mm: f32,
    #[serde(default)]
    pub skew_mm: f32,
    #[serde(default)]
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PcbBoard {
    pub name: String,
    pub width_mm: f32,
    pub height_mm: f32,
    #[serde(default = "default_stackup_layers")]
    pub stackup_layers: u8,
    pub components: Vec<PcbComponent>,
    pub tracks: Vec<PcbTrack>,
    pub vias: Vec<PcbVia>,
    #[serde(default)]
    pub zones: Vec<PcbZone>,
    #[serde(default)]
    pub keepouts: Vec<KeepoutZone>,
    #[serde(default)]
    pub kicad_drc: Option<CachedKicadDrc>,
    pub net_classes: Vec<NetClass>,
    #[serde(default)]
    pub sim_link: Option<SimLink>,
    #[serde(default)]
    pub diff_pair_reports: Vec<DiffPairHud>,
    #[serde(default)]
    pub router_engine: String,
}

#[derive(Debug, Clone, Default)]
struct LiveSimPart {
    brightness: f32,
    amps: f64,
    volts: f64,
}

#[derive(Debug, Clone, Default)]
struct LiveSimOverlay {
    connected: bool,
    running: bool,
    solver: String,
    device: String,
    end_volts: HashMap<String, f64>,
    parts: HashMap<String, LiveSimPart>,
    warnings: Vec<String>,
}

#[derive(Debug, Clone)]
struct CopperVerifyBanner {
    pass: bool,
    opens: Vec<String>,
    shorts: Vec<String>,
    sim_applied: bool,
    restored: bool,
    summary: String,
}

#[derive(Debug, Clone)]
pub struct DrcViolation {
    pub x: f32,
    pub y: f32,
    pub severity: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PcbTool {
    Select,
    Route,
    Via,
    Annotate,
}

#[derive(Debug, Clone)]
struct ReviewPin {
    id: usize,
    x_mm: f32,
    y_mm: f32,
    note: String,
    resolved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Selection {
    Component(u32),
    Track(u32),
    Via(u32),
}

#[derive(Debug, Clone)]
struct PinnedEntity {
    key: String,
    chip: String,
    detail: String,
}

#[derive(Debug, Clone, Deserialize)]
struct CheckpointEntry {
    id: u64,
    label: String,
    ts: String,
    n_components: usize,
    n_tracks: usize,
    n_vias: usize,
}

#[derive(Debug, Clone, Deserialize)]
struct DiffSeg {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    width: f32,
    #[serde(default)]
    net: String,
}

#[derive(Debug, Clone)]
struct CopperDiffOverlay {
    checkpoint_id: u64,
    summary: String,
    added_tracks: Vec<DiffSeg>,
    removed_tracks: Vec<DiffSeg>,
}

enum SyncMsg {
    Loaded(PcbBoard, String),
    KicadDrc(Vec<DrcViolation>, String),
    ServerRev(u64, usize),
    RevPollDone,
    LiveSim(LiveSimOverlay),
    CopperVerify(CopperVerifyBanner),
    Render3d(String, Vec<u8>, usize, usize),
    Mesh3d(crate::pcb_3d::KicadMesh3d),
    Enclosure3d(Option<crate::pcb_3d::EnclosureMesh3d>, String),
    Checkpoints(Vec<CheckpointEntry>),
    CopperDiff(CopperDiffOverlay),
    Status(String),
}

pub struct PcbPanel {
    board: PcbBoard,
    next_id: u32,
    tool: PcbTool,
    active_layer: CopperLayer,
    grid_mm: f32,
    zoom: f32,
    pan_mm: Vec2,
    first_fit: bool,
    show_ratsnest: bool,
    show_gnd_pour: bool,
    show_drc: bool,
    show_drawer: bool,
    high_contrast_layer: bool,
    mask_theme: u8, // 0 = Matte Black, 1 = Deep Emerald, 2 = Midnight Blue
    drawer_tab: usize, // 0 = Properties, 1 = Net Classes, 2 = DRC, 3 = History
    selected: Option<Selection>,
    dragging_comp: Option<(u32, Vec2)>,
    route_start: Option<(f32, f32, String)>,
    active_net: String,
    drc_violations: Vec<DrcViolation>,
    cached_ratsnest: Vec<(String, (f32, f32), (f32, f32))>,
    cached_ratsnest_gnd_pour: bool,
    status_msg: String,
    sync_tx: Sender<SyncMsg>,
    sync_rx: Receiver<SyncMsg>,
    syncing: bool,
    rev_poll_inflight: bool,
    last_seen_revision: u64,
    last_probed_ref: Option<String>,
    live_watch: bool,
    server_rev: u64,
    last_poll: std::time::Instant,
    // Phase 2: Live Renode Sim-on-PCB overlay
    live_sim_enabled: bool,
    live_sim: LiveSimOverlay,
    last_sim_poll: std::time::Instant,
    sim_poll_inflight: bool,
    // Phase 3: Copper-back-to-Sim verification
    copper_banner: Option<CopperVerifyBanner>,
    local_dirty: bool,
    // Backplane-grade 3D Viewport, Real KiCad GLB STEP Meshes, ECAD/MCAD Enclosure,
    // Pin-to-Prompt Workbar, Spatial Review Annotations & Design Checkpoints/Diff
    view_3d: bool,
    cam_3d: crate::pcb_3d::PcbCamera3d,
    raytrace_overlay: bool,
    view_3d_side: String,
    view_3d_tex: Option<TextureHandle>,
    view_3d_loading: bool,
    mesh3d: Option<crate::pcb_3d::KicadMesh3d>,
    mesh3d_loading: bool,
    enclosure3d: Option<crate::pcb_3d::EnclosureMesh3d>,
    pinned_entities: Vec<PinnedEntity>,
    annotations: Vec<ReviewPin>,
    next_pin_id: usize,
    checkpoints: Vec<CheckpointEntry>,
    active_diff: Option<CopperDiffOverlay>,
    shove_enabled: bool,
}

impl Default for PcbPanel {
    fn default() -> Self {
        let (sync_tx, sync_rx) = unbounded();
        let board = sample_board();
        let next_id = compute_next_id(&board);
        let mut panel = Self {
            board,
            next_id,
            tool: PcbTool::Select,
            active_layer: CopperLayer::Front,
            grid_mm: 1.27,
            zoom: 8.5,
            pan_mm: Vec2::ZERO,
            first_fit: true,
            show_ratsnest: true,
            show_gnd_pour: true,
            show_drc: true,
            show_drawer: true,
            high_contrast_layer: true,
            mask_theme: 0,
            drawer_tab: 0,
            selected: Some(Selection::Component(1)),
            dragging_comp: None,
            route_start: None,
            active_net: "3V3".into(),
            drc_violations: Vec::new(),
            cached_ratsnest: Vec::new(),
            cached_ratsnest_gnd_pour: true,
            status_msg: "Starter board loaded (offline ready)".into(),
            sync_tx,
            sync_rx,
            syncing: false,
            rev_poll_inflight: false,
            last_seen_revision: 0,
            last_probed_ref: None,
            live_watch: true,
            server_rev: 0,
            last_poll: std::time::Instant::now() - std::time::Duration::from_secs(5),
            live_sim_enabled: true,
            live_sim: LiveSimOverlay::default(),
            last_sim_poll: std::time::Instant::now() - std::time::Duration::from_secs(5),
            sim_poll_inflight: false,
            copper_banner: None,
            local_dirty: false,
            view_3d: false,
            cam_3d: crate::pcb_3d::PcbCamera3d::default(),
            raytrace_overlay: false,
            view_3d_side: "iso".into(),
            view_3d_tex: None,
            view_3d_loading: false,
            mesh3d: None,
            mesh3d_loading: false,
            enclosure3d: None,
            pinned_entities: Vec::new(),
            annotations: Vec::new(),
            next_pin_id: 1,
            checkpoints: Vec::new(),
            active_diff: None,
            shove_enabled: true,
        };
        panel.run_drc();
        panel
    }
}

fn compute_next_id(b: &PcbBoard) -> u32 {
    let m1 = b.components.iter().map(|c| c.id).max().unwrap_or(0);
    let m2 = b.tracks.iter().map(|t| t.id).max().unwrap_or(0);
    let m3 = b.vias.iter().map(|v| v.id).max().unwrap_or(0);
    m1.max(m2).max(m3) + 1
}

fn make_res_pads(net1: &str, net2: &str) -> Vec<PcbPad> {
    vec![
        PcbPad { num: "1".into(), local_x: -1.0, local_y: 0.0, w: 0.9, h: 1.3, drill: 0.0, kind: PadKind::Smd, net: net1.into() },
        PcbPad { num: "2".into(), local_x: 1.0, local_y: 0.0, w: 0.9, h: 1.3, drill: 0.0, kind: PadKind::Smd, net: net2.into() },
    ]
}

fn sample_board() -> PcbBoard {
    let mcu_pads = vec![
        // Left side pins 1..6
        PcbPad { num: "1".into(), local_x: -6.5, local_y: -3.175, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "3V3".into() },
        PcbPad { num: "2".into(), local_x: -6.5, local_y: -1.905, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "GND".into() },
        PcbPad { num: "3".into(), local_x: -6.5, local_y: -0.635, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "XTAL_IN".into() },
        PcbPad { num: "4".into(), local_x: -6.5, local_y: 0.635, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "XTAL_OUT".into() },
        PcbPad { num: "5".into(), local_x: -6.5, local_y: 1.905, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "NRST".into() },
        PcbPad { num: "6".into(), local_x: -6.5, local_y: 3.175, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "ADC0".into() },
        // Right side pins 7..12
        PcbPad { num: "7".into(), local_x: 6.5, local_y: 3.175, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "LED_DRV".into() },
        PcbPad { num: "8".into(), local_x: 6.5, local_y: 1.905, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "UART_TX".into() },
        PcbPad { num: "9".into(), local_x: 6.5, local_y: 0.635, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "UART_RX".into() },
        PcbPad { num: "10".into(), local_x: 6.5, local_y: -0.635, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "I2C_SDA".into() },
        PcbPad { num: "11".into(), local_x: 6.5, local_y: -1.905, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "I2C_SCL".into() },
        PcbPad { num: "12".into(), local_x: 6.5, local_y: -3.175, w: 1.8, h: 0.72, drill: 0.0, kind: PadKind::Smd, net: "3V3".into() },
    ];

    let ldo_pads = vec![
        PcbPad { num: "1".into(), local_x: -2.3, local_y: 2.6, w: 1.2, h: 1.6, drill: 0.0, kind: PadKind::Smd, net: "GND".into() },
        PcbPad { num: "2".into(), local_x: 0.0, local_y: 2.6, w: 1.2, h: 1.6, drill: 0.0, kind: PadKind::Smd, net: "3V3".into() },
        PcbPad { num: "3".into(), local_x: 2.3, local_y: 2.6, w: 1.2, h: 1.6, drill: 0.0, kind: PadKind::Smd, net: "5V_USB".into() },
        PcbPad { num: "4".into(), local_x: 0.0, local_y: -2.6, w: 3.4, h: 1.8, drill: 0.0, kind: PadKind::Smd, net: "3V3".into() },
    ];

    let hdr_pads = vec![
        PcbPad { num: "1".into(), local_x: 0.0, local_y: -3.81, w: 1.8, h: 1.8, drill: 0.9, kind: PadKind::Tht, net: "5V_USB".into() },
        PcbPad { num: "2".into(), local_x: 0.0, local_y: -1.27, w: 1.8, h: 1.8, drill: 0.9, kind: PadKind::Tht, net: "GND".into() },
        PcbPad { num: "3".into(), local_x: 0.0, local_y: 1.27, w: 1.8, h: 1.8, drill: 0.9, kind: PadKind::Tht, net: "UART_TX".into() },
        PcbPad { num: "4".into(), local_x: 0.0, local_y: 3.81, w: 1.8, h: 1.8, drill: 0.9, kind: PadKind::Tht, net: "UART_RX".into() },
    ];

    let i2c_pads = vec![
        PcbPad { num: "1".into(), local_x: -3.81, local_y: 0.0, w: 1.75, h: 1.75, drill: 0.9, kind: PadKind::Tht, net: "3V3".into() },
        PcbPad { num: "2".into(), local_x: -1.27, local_y: 0.0, w: 1.75, h: 1.75, drill: 0.9, kind: PadKind::Tht, net: "GND".into() },
        PcbPad { num: "3".into(), local_x: 1.27, local_y: 0.0, w: 1.75, h: 1.75, drill: 0.9, kind: PadKind::Tht, net: "I2C_SDA".into() },
        PcbPad { num: "4".into(), local_x: 3.81, local_y: 0.0, w: 1.75, h: 1.75, drill: 0.9, kind: PadKind::Tht, net: "I2C_SCL".into() },
    ];

    let xtal_pads = vec![
        PcbPad { num: "1".into(), local_x: -1.6, local_y: -1.0, w: 1.1, h: 0.9, drill: 0.0, kind: PadKind::Smd, net: "XTAL_IN".into() },
        PcbPad { num: "2".into(), local_x: 1.6, local_y: -1.0, w: 1.1, h: 0.9, drill: 0.0, kind: PadKind::Smd, net: "GND".into() },
        PcbPad { num: "3".into(), local_x: 1.6, local_y: 1.0, w: 1.1, h: 0.9, drill: 0.0, kind: PadKind::Smd, net: "XTAL_OUT".into() },
        PcbPad { num: "4".into(), local_x: -1.6, local_y: 1.0, w: 1.1, h: 0.9, drill: 0.0, kind: PadKind::Smd, net: "GND".into() },
    ];

    let components = vec![
        PcbComponent {
            id: 1,
            refdes: "U1".into(),
            value: "STM32G431".into(),
            footprint: "SOIC-12W".into(),
            x: 40.0,
            y: 27.5,
            rot_deg: 0.0,
            layer: CopperLayer::Front,
            body_w: 11.2,
            body_h: 9.2,
            pads: mcu_pads,
        },
        PcbComponent {
            id: 2,
            refdes: "U2".into(),
            value: "AMS1117-3.3".into(),
            footprint: "SOT-223".into(),
            x: 16.0,
            y: 14.0,
            rot_deg: 0.0,
            layer: CopperLayer::Front,
            body_w: 6.8,
            body_h: 4.0,
            pads: ldo_pads,
        },
        PcbComponent {
            id: 3,
            refdes: "J1".into(),
            value: "PWR/UART".into(),
            footprint: "PinHeader_1x04".into(),
            x: 7.0,
            y: 27.5,
            rot_deg: 0.0,
            layer: CopperLayer::Front,
            body_w: 2.8,
            body_h: 10.6,
            pads: hdr_pads,
        },
        PcbComponent {
            id: 4,
            refdes: "J2".into(),
            value: "QWIIC_I2C".into(),
            footprint: "PinHeader_1x04".into(),
            x: 64.0,
            y: 11.0,
            rot_deg: 0.0,
            layer: CopperLayer::Front,
            body_w: 10.6,
            body_h: 2.8,
            pads: i2c_pads,
        },
        PcbComponent {
            id: 5,
            refdes: "Y1".into(),
            value: "16MHz".into(),
            footprint: "XTAL-3225".into(),
            x: 24.0,
            y: 28.0,
            rot_deg: 0.0,
            layer: CopperLayer::Front,
            body_w: 4.2,
            body_h: 3.2,
            pads: xtal_pads,
        },
        PcbComponent {
            id: 6,
            refdes: "C1".into(),
            value: "10uF".into(),
            footprint: "0805".into(),
            x: 25.0,
            y: 15.0,
            rot_deg: 90.0,
            layer: CopperLayer::Front,
            body_w: 2.4,
            body_h: 1.5,
            pads: make_res_pads("3V3", "GND"),
        },
        PcbComponent {
            id: 7,
            refdes: "C2".into(),
            value: "100nF".into(),
            footprint: "0805".into(),
            x: 33.5,
            y: 18.0,
            rot_deg: 0.0,
            layer: CopperLayer::Front,
            body_w: 2.4,
            body_h: 1.5,
            pads: make_res_pads("3V3", "GND"),
        },
        PcbComponent {
            id: 8,
            refdes: "R1".into(),
            value: "330R".into(),
            footprint: "0805".into(),
            x: 56.0,
            y: 35.0,
            rot_deg: 0.0,
            layer: CopperLayer::Front,
            body_w: 2.4,
            body_h: 1.5,
            pads: make_res_pads("LED_DRV", "LED_A"),
        },
        PcbComponent {
            id: 9,
            refdes: "D1".into(),
            value: "LED_GRN".into(),
            footprint: "0805".into(),
            x: 66.0,
            y: 35.0,
            rot_deg: 0.0,
            layer: CopperLayer::Front,
            body_w: 2.4,
            body_h: 1.5,
            pads: make_res_pads("LED_A", "GND"),
        },
        PcbComponent {
            id: 10,
            refdes: "R2".into(),
            value: "4.7k".into(),
            footprint: "0805".into(),
            x: 56.0,
            y: 22.0,
            rot_deg: 90.0,
            layer: CopperLayer::Front,
            body_w: 2.4,
            body_h: 1.5,
            pads: make_res_pads("3V3", "I2C_SDA"),
        },
        PcbComponent {
            id: 11,
            refdes: "R3".into(),
            value: "4.7k".into(),
            footprint: "0805".into(),
            x: 61.0,
            y: 22.0,
            rot_deg: 90.0,
            layer: CopperLayer::Front,
            body_w: 2.4,
            body_h: 1.5,
            pads: make_res_pads("3V3", "I2C_SCL"),
        },
    ];

    let tracks = vec![
        // 5V_USB from J1.1 to U2.3
        PcbTrack { id: 101, x1: 7.0, y1: 23.69, x2: 18.3, y2: 23.69, width: 0.55, layer: CopperLayer::Front, net: "5V_USB".into() },
        PcbTrack { id: 102, x1: 18.3, y1: 23.69, x2: 18.3, y2: 16.6, width: 0.55, layer: CopperLayer::Front, net: "5V_USB".into() },
        // 3V3 bus on F.Cu
        PcbTrack { id: 103, x1: 16.0, y1: 11.4, x2: 25.0, y2: 11.4, width: 0.50, layer: CopperLayer::Front, net: "3V3".into() },
        PcbTrack { id: 104, x1: 25.0, y1: 11.4, x2: 25.0, y2: 14.0, width: 0.50, layer: CopperLayer::Front, net: "3V3".into() },
        PcbTrack { id: 105, x1: 25.0, y1: 11.4, x2: 32.5, y2: 18.0, width: 0.45, layer: CopperLayer::Front, net: "3V3".into() },
        PcbTrack { id: 106, x1: 32.5, y1: 18.0, x2: 33.5, y2: 24.325, width: 0.45, layer: CopperLayer::Front, net: "3V3".into() },
        // XTAL lines
        PcbTrack { id: 107, x1: 25.6, y1: 27.0, x2: 33.5, y2: 26.865, width: 0.30, layer: CopperLayer::Front, net: "XTAL_IN".into() },
        PcbTrack { id: 108, x1: 25.6, y1: 29.0, x2: 33.5, y2: 28.135, width: 0.30, layer: CopperLayer::Front, net: "XTAL_OUT".into() },
        // LED_DRV + LED_A
        PcbTrack { id: 109, x1: 46.5, y1: 30.675, x2: 52.0, y2: 35.0, width: 0.35, layer: CopperLayer::Front, net: "LED_DRV".into() },
        PcbTrack { id: 110, x1: 52.0, y1: 35.0, x2: 55.0, y2: 35.0, width: 0.35, layer: CopperLayer::Front, net: "LED_DRV".into() },
        PcbTrack { id: 111, x1: 57.0, y1: 35.0, x2: 65.0, y2: 35.0, width: 0.35, layer: CopperLayer::Front, net: "LED_A".into() },
        // UART_TX & UART_RX routed on B.Cu under MCU via vias
        PcbTrack { id: 112, x1: 46.5, y1: 29.405, x2: 50.0, y2: 29.405, width: 0.30, layer: CopperLayer::Front, net: "UART_TX".into() },
        PcbTrack { id: 113, x1: 50.0, y1: 29.405, x2: 50.0, y2: 41.0, width: 0.30, layer: CopperLayer::Back, net: "UART_TX".into() },
        PcbTrack { id: 114, x1: 50.0, y1: 41.0, x2: 14.0, y2: 41.0, width: 0.30, layer: CopperLayer::Back, net: "UART_TX".into() },
        PcbTrack { id: 115, x1: 14.0, y1: 41.0, x2: 7.0, y2: 28.77, width: 0.30, layer: CopperLayer::Back, net: "UART_TX".into() },
        PcbTrack { id: 116, x1: 46.5, y1: 28.135, x2: 51.5, y2: 28.135, width: 0.30, layer: CopperLayer::Front, net: "UART_RX".into() },
        PcbTrack { id: 117, x1: 51.5, y1: 28.135, x2: 51.5, y2: 43.0, width: 0.30, layer: CopperLayer::Back, net: "UART_RX".into() },
        PcbTrack { id: 118, x1: 51.5, y1: 43.0, x2: 12.0, y2: 43.0, width: 0.30, layer: CopperLayer::Back, net: "UART_RX".into() },
        PcbTrack { id: 119, x1: 12.0, y1: 43.0, x2: 7.0, y2: 31.31, width: 0.30, layer: CopperLayer::Back, net: "UART_RX".into() },
        // I2C partial (leaving J2 ratsnest visible!)
        PcbTrack { id: 120, x1: 46.5, y1: 26.865, x2: 56.0, y2: 23.0, width: 0.28, layer: CopperLayer::Front, net: "I2C_SDA".into() },
        PcbTrack { id: 121, x1: 46.5, y1: 25.595, x2: 61.0, y2: 23.0, width: 0.28, layer: CopperLayer::Front, net: "I2C_SCL".into() },
    ];

    let vias = vec![
        PcbVia { id: 201, x: 50.0, y: 29.405, outer_dia: 0.9, drill_dia: 0.45, net: "UART_TX".into() },
        PcbVia { id: 202, x: 51.5, y: 28.135, outer_dia: 0.9, drill_dia: 0.45, net: "UART_RX".into() },
        PcbVia { id: 203, x: 34.5, y: 18.0, outer_dia: 0.9, drill_dia: 0.45, net: "GND".into() },
        PcbVia { id: 204, x: 13.7, y: 16.6, outer_dia: 0.9, drill_dia: 0.45, net: "GND".into() },
    ];

    let net_classes = vec![
        NetClass { name: "Power (5V / 3V3)".into(), track_width: 0.50, clearance: 0.25, via_dia: 1.0, visible: true },
        NetClass { name: "Default Signal".into(), track_width: 0.30, clearance: 0.20, via_dia: 0.85, visible: true },
        NetClass { name: "High-Speed / XTAL".into(), track_width: 0.25, clearance: 0.25, via_dia: 0.80, visible: true },
        NetClass { name: "GND Plane".into(), track_width: 0.45, clearance: 0.30, via_dia: 0.95, visible: true },
    ];

    PcbBoard {
        name: "STM32-Sensor-Rev2".into(),
        width_mm: 80.0,
        height_mm: 52.0,
        stackup_layers: 2,
        components,
        tracks,
        vias,
        zones: Vec::new(),
        keepouts: Vec::new(),
        kicad_drc: None,
        net_classes,
        sim_link: None,
        diff_pair_reports: Vec::new(),
        router_engine: String::new(),
    }
}

impl PcbPanel {
    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn snap(&self, v: f32) -> f32 {
        if self.grid_mm <= 0.001 {
            v
        } else {
            (v / self.grid_mm).round() * self.grid_mm
        }
    }

    fn world_to_screen(&self, rect: Rect, wx: f32, wy: f32) -> Pos2 {
        let cx = rect.center().x;
        let cy = rect.center().y;
        Pos2::new(
            cx + (wx - self.board.width_mm * 0.5 + self.pan_mm.x) * self.zoom,
            cy + (wy - self.board.height_mm * 0.5 + self.pan_mm.y) * self.zoom,
        )
    }

    fn screen_to_world(&self, rect: Rect, pos: Pos2) -> (f32, f32) {
        let cx = rect.center().x;
        let cy = rect.center().y;
        (
            (pos.x - cx) / self.zoom + self.board.width_mm * 0.5 - self.pan_mm.x,
            (pos.y - cy) / self.zoom + self.board.height_mm * 0.5 - self.pan_mm.y,
        )
    }

    fn fit_view(&mut self, rect: Rect) {
        let zx = (rect.width() * 0.84) / self.board.width_mm.max(10.0);
        let zy = (rect.height() * 0.84) / self.board.height_mm.max(10.0);
        self.zoom = zx.min(zy).clamp(2.5, 40.0);
        self.pan_mm = Vec2::ZERO;
        self.first_fit = false;
    }

    fn active_track_width(&self) -> f32 {
        if self.active_net.contains("3V3") || self.active_net.contains("5V") {
            self.board.net_classes.first().map(|n| n.track_width).unwrap_or(0.5)
        } else {
            self.board.net_classes.get(1).map(|n| n.track_width).unwrap_or(0.3)
        }
    }

    fn compute_ratsnest(&self) -> Vec<(String, (f32, f32), (f32, f32))> {
        // Collect all pads per net
        let mut pads_by_net: HashMap<&str, Vec<(f32, f32)>> = HashMap::new();
        for comp in &self.board.components {
            for pad in &comp.pads {
                if !pad.net.is_empty() && pad.net != "NC" {
                    pads_by_net.entry(pad.net.as_str()).or_default().push(comp.pad_world_pos(pad));
                }
            }
        }

        let mut lines = Vec::new();
        for (net, pts) in pads_by_net {
            if pts.len() < 2 {
                continue;
            }
            // If GND pour is on, treat GND as poured/connected
            if net == "GND" && self.show_gnd_pour {
                continue;
            }
            // Build connectivity union-find over pads + track endpoints + vias on this net
            let mut nodes: Vec<(f32, f32)> = pts.clone();
            let pad_count = pts.len();
            let mut edges: Vec<(usize, usize)> = Vec::new();
            let eps = 0.65f32;

            let find_or_push = |nodes: &mut Vec<(f32, f32)>, p: (f32, f32)| -> usize {
                for (i, n) in nodes.iter().enumerate() {
                    if ((n.0 - p.0).powi(2) + (n.1 - p.1).powi(2)).sqrt() <= eps {
                        return i;
                    }
                }
                nodes.push(p);
                nodes.len() - 1
            };

            for tr in &self.board.tracks {
                if tr.net == net {
                    let a = find_or_push(&mut nodes, (tr.x1, tr.y1));
                    let b = find_or_push(&mut nodes, (tr.x2, tr.y2));
                    edges.push((a, b));
                }
            }
            for via in &self.board.vias {
                if via.net == net {
                    let _ = find_or_push(&mut nodes, (via.x, via.y));
                }
            }

            let mut parent: Vec<usize> = (0..nodes.len()).collect();
            fn find(p: &mut [usize], mut x: usize) -> usize {
                while p[x] != x {
                    p[x] = p[p[x]];
                    x = p[x];
                }
                x
            }
            for (a, b) in edges {
                let ra = find(&mut parent, a);
                let rb = find(&mut parent, b);
                if ra != rb {
                    parent[ra] = rb;
                }
            }

            // Greedy MST between disconnected pad clusters
            let mut clusters: HashMap<usize, Vec<(f32, f32)>> = HashMap::new();
            for i in 0..pad_count {
                let r = find(&mut parent, i);
                clusters.entry(r).or_default().push(pts[i]);
            }
            if clusters.len() <= 1 {
                continue;
            }
            let mut keys: Vec<usize> = clusters.keys().copied().collect();
            keys.sort();
            let mut linked: HashSet<usize> = HashSet::new();
            linked.insert(keys[0]);
            while linked.len() < keys.len() {
                let mut best: Option<(f32, usize, (f32, f32), (f32, f32))> = None;
                for &k1 in &linked {
                    for &p1 in &clusters[&k1] {
                        for &k2 in &keys {
                            if linked.contains(&k2) {
                                continue;
                            }
                            for &p2 in &clusters[&k2] {
                                let d = ((p1.0 - p2.0).powi(2) + (p1.1 - p2.1).powi(2)).sqrt();
                                if best.map_or(true, |b| d < b.0) {
                                    best = Some((d, k2, p1, p2));
                                }
                            }
                        }
                    }
                }
                if let Some((_, k2, p1, p2)) = best {
                    linked.insert(k2);
                    lines.push((net.to_string(), p1, p2));
                } else {
                    break;
                }
            }
        }
        lines
    }

    fn run_drc(&mut self) {
        let mut violations = Vec::new();
        let min_clearance = self.board.net_classes.first().map(|c| c.clearance).unwrap_or(0.2);
        let edge_margin = 0.20f32; // matches KiCad min_copper_edge_clearance (0.20 mm)

        // 1. Copper pads violating board edge clearance (edge-mounted USB-C / RF antennas are legal!)
        for comp in &self.board.components {
            let mut comp_flagged = false;
            for pad in &comp.pads {
                if pad.net.is_empty() {
                    continue;
                }
                let (px, py) = comp.pad_world_pos(pad);
                let (pw, ph) = if (comp.rot_deg.round() as i32).rem_euclid(180) == 90 {
                    (pad.h, pad.w)
                } else {
                    (pad.w, pad.h)
                };
                if px - pw * 0.5 < edge_margin
                    || py - ph * 0.5 < edge_margin
                    || px + pw * 0.5 > self.board.width_mm - edge_margin
                    || py + ph * 0.5 > self.board.height_mm - edge_margin
                {
                    if !comp_flagged {
                        comp_flagged = true;
                        violations.push(DrcViolation {
                            x: px,
                            y: py,
                            severity: "WARN",
                            message: format!(
                                "{}.{} copper near/outside board edge (<{:.2}mm)",
                                comp.refdes, pad.num, edge_margin
                            ),
                        });
                    }
                }
            }
        }

        // 2. Foreign-net track vs rectangular pad edge clearance
        for tr in &self.board.tracks {
            for comp in &self.board.components {
                for pad in &comp.pads {
                    if pad.net == tr.net || pad.net.is_empty() {
                        continue;
                    }
                    if pad.kind == PadKind::Smd && comp.layer != tr.layer {
                        continue;
                    }
                    let (px, py) = comp.pad_world_pos(pad);
                    let (pw, ph) = if (comp.rot_deg.round() as i32).rem_euclid(180) == 90 {
                        (pad.h, pad.w)
                    } else {
                        (pad.w, pad.h)
                    };
                    let d = seg_to_rect_dist(
                        tr.x1, tr.y1, tr.x2, tr.y2,
                        px - pw * 0.5, py - ph * 0.5,
                        px + pw * 0.5, py + ph * 0.5,
                    );
                    let req = tr.width * 0.5 + min_clearance - 0.015;
                    if d < req {
                        violations.push(DrcViolation {
                            x: px,
                            y: py,
                            severity: "ERR",
                            message: format!(
                                "Clearance: track '{}' too close to {}.{} ('{}') ({:.2}mm < {:.2}mm)",
                                tr.net, comp.refdes, pad.num, pad.net, d, req
                            ),
                        });
                    }
                }
            }
        }

        // 3. Unrouted ratsnest airwires (and refresh cache for 2D rendering)
        let rats = self.compute_ratsnest();
        for (net, p1, p2) in &rats {
            violations.push(DrcViolation {
                x: (p1.0 + p2.0) * 0.5,
                y: (p1.1 + p2.1) * 0.5,
                severity: "AIR",
                message: format!("Unrouted net '{}' ({:.1}mm airwire)", net, ((p1.0 - p2.0).powi(2) + (p1.1 - p2.1).powi(2)).sqrt()),
            });
        }
        self.cached_ratsnest = rats;
        self.cached_ratsnest_gnd_pour = self.show_gnd_pour;

        // 4. Deterministic EE / DFM Design-Rule Checks (adapted from 30-rule PCB KB)
        let is_pwr = |n: &str| {
            let u = n.trim().to_ascii_uppercase();
            matches!(u.as_str(), "3V3" | "3.3V" | "5V" | "VBUS" | "VCC" | "VDD" | "VDDA" | "AVDD" | "VIN" | "VBAT" | "VOUT")
                || u.starts_with("+3") || u.starts_with("+5") || u.starts_with("VDD_") || u.starts_with("VCC_")
        };
        let is_gnd = |n: &str| {
            let u = n.trim().to_ascii_uppercase();
            matches!(u.as_str(), "GND" | "AGND" | "PGND" | "DGND" | "VSS" | "AVSS")
        };

        // 4a. Decoupling cap distance to nearest IC power pin on same rail (>5mm WARN)
        let mut ic_pwr_pads: Vec<(&str, &str, f32, f32)> = Vec::new();
        let mut has_ic = false;
        let mut has_cc1 = false;
        let mut has_cc2 = false;
        let mut cc1_res = false;
        let mut cc2_res = false;
        for comp in &self.board.components {
            let ru = comp.refdes.to_ascii_uppercase();
            if ru.starts_with('U') {
                has_ic = true;
                for pad in &comp.pads {
                    if is_pwr(&pad.net) {
                        let (px, py) = comp.pad_world_pos(pad);
                        ic_pwr_pads.push((&comp.refdes, &pad.net, px, py));
                    }
                }
            }
            let comp_has_gnd = comp.pads.iter().any(|p| is_gnd(&p.net));
            let comp_has_cc1 = comp.pads.iter().any(|p| {
                let u = p.net.trim().to_ascii_uppercase();
                u == "CC1" || u == "USB_CC1"
            });
            let comp_has_cc2 = comp.pads.iter().any(|p| {
                let u = p.net.trim().to_ascii_uppercase();
                u == "CC2" || u == "USB_CC2"
            });
            if comp_has_cc1 { has_cc1 = true; }
            if comp_has_cc2 { has_cc2 = true; }
            if ru.starts_with('R') && comp_has_gnd {
                if comp_has_cc1 { cc1_res = true; }
                if comp_has_cc2 { cc2_res = true; }
            }
        }
        for comp in &self.board.components {
            if !comp.refdes.to_ascii_uppercase().starts_with('C') {
                continue;
            }
            let has_g = comp.pads.iter().any(|p| is_gnd(&p.net));
            let pwr_pad = comp.pads.iter().find(|p| is_pwr(&p.net));
            if has_g {
                if let Some(pp) = pwr_pad {
                    let (px, py) = comp.pad_world_pos(pp);
                    let mut best = f32::MAX;
                    let mut best_ic = "";
                    for &(ic_ref, ic_net, ix, iy) in &ic_pwr_pads {
                        if ic_net.eq_ignore_ascii_case(&pp.net) {
                            let d = ((px - ix).powi(2) + (py - iy).powi(2)).sqrt();
                            if d < best {
                                best = d;
                                best_ic = ic_ref;
                            }
                        }
                    }
                    if best < f32::MAX && best > 5.0 {
                        violations.push(DrcViolation {
                            x: comp.x,
                            y: comp.y,
                            severity: "WARN",
                            message: format!(
                                "[power-decoupling] {} ({}) is {:.1}mm from {} power pin (target <=3mm)",
                                comp.refdes, pp.net, best, best_ic
                            ),
                        });
                    }
                }
            }
        }

        // 4b. Power trace width (<0.35mm WARN) + USB D+/D- length skew (>0.5mm WARN)
        let mut dp_len = 0.0f32;
        let mut dm_len = 0.0f32;
        let mut dp_pos: Option<(f32, f32)> = None;
        let mut thin_pwr_count = 0usize;
        for tr in &self.board.tracks {
            let seg_len = ((tr.x2 - tr.x1).powi(2) + (tr.y2 - tr.y1).powi(2)).sqrt();
            let nu = tr.net.trim().to_ascii_uppercase();
            if matches!(nu.as_str(), "D+" | "DP" | "USB_D+" | "USB_DP" | "USBD+") {
                dp_len += seg_len;
                dp_pos.get_or_insert(((tr.x1 + tr.x2) * 0.5, (tr.y1 + tr.y2) * 0.5));
            } else if matches!(nu.as_str(), "D-" | "DM" | "USB_D-" | "USB_DM" | "USBD-") {
                dm_len += seg_len;
            }
            if is_pwr(&tr.net) && tr.width < 0.35 && thin_pwr_count < 4 {
                thin_pwr_count += 1;
                violations.push(DrcViolation {
                    x: (tr.x1 + tr.x2) * 0.5,
                    y: (tr.y1 + tr.y2) * 0.5,
                    severity: "WARN",
                    message: format!(
                        "[power-trace-width] '{}' track is {:.2}mm (<0.35mm; recommend >=0.50mm)",
                        tr.net, tr.width
                    ),
                });
            }
        }
        if dp_len > 0.0 && dm_len > 0.0 && (dp_len - dm_len).abs() > 0.5 {
            let (ux, uy) = dp_pos.unwrap_or((self.board.width_mm * 0.5, self.board.height_mm * 0.5));
            violations.push(DrcViolation {
                x: ux,
                y: uy,
                severity: "WARN",
                message: format!(
                    "[usb-diff-length] USB D+/D- skew {:.2}mm (D+={:.1}mm, D-={:.1}mm; target <=0.15mm)",
                    (dp_len - dm_len).abs(), dp_len, dm_len
                ),
            });
        }

        // 4c. USB-C dual independent 5.1k CC1/CC2 pull-downs
        if has_cc1 && !cc1_res {
            violations.push(DrcViolation {
                x: self.board.width_mm * 0.5,
                y: self.board.height_mm * 0.5,
                severity: "ERR",
                message: "[usb-cc-resistor] USB-C CC1 missing independent 5.1k pull-down to GND".into(),
            });
        }
        if has_cc2 && !cc2_res {
            violations.push(DrcViolation {
                x: self.board.width_mm * 0.5,
                y: self.board.height_mm * 0.5,
                severity: "ERR",
                message: "[usb-cc-resistor] USB-C CC2 missing independent 5.1k pull-down to GND".into(),
            });
        }

        // 4d. Crystal proximity & GND pour presence
        for comp in &self.board.components {
            let ru = comp.refdes.to_ascii_uppercase();
            if ru.starts_with('Y') || ru.starts_with('X') {
                let min_ic = self.board.components.iter()
                    .filter(|u| u.refdes.to_ascii_uppercase().starts_with('U'))
                    .map(|u| ((comp.x - u.x).powi(2) + (comp.y - u.y).powi(2)).sqrt())
                    .fold(f32::MAX, f32::min);
                if min_ic < f32::MAX && min_ic > 14.0 {
                    violations.push(DrcViolation {
                        x: comp.x,
                        y: comp.y,
                        severity: "WARN",
                        message: format!("[mcu-crystal] {} is {:.1}mm from MCU (keep XTAL traces <=5-8mm)", comp.refdes, min_ic),
                    });
                }
            }
        }
        if has_ic && !self.show_gnd_pour {
            violations.push(DrcViolation {
                x: 4.0,
                y: 4.0,
                severity: "WARN",
                message: "[power-ground-plane] GND copper pour is disabled (solid B.Cu GND plane recommended)".into(),
            });
        }

        self.drc_violations = violations;
    }

    fn add_component_template(&mut self, kind: &str) {
        let id = self.alloc_id();
        let count = self.board.components.len() + 1;
        let cx = self.snap(self.board.width_mm * 0.5 + ((count % 4) as f32 - 1.5) * 5.0);
        let cy = self.snap(self.board.height_mm * 0.5 + ((count / 4) as f32 - 1.0) * 5.0);
        let comp = match kind {
            "R" => PcbComponent {
                id,
                refdes: format!("R{count}"),
                value: "10k".into(),
                footprint: "0805".into(),
                x: cx,
                y: cy,
                rot_deg: 0.0,
                layer: self.active_layer,
                body_w: 2.4,
                body_h: 1.5,
                pads: make_res_pads("SIG", "GND"),
            },
            "C" => PcbComponent {
                id,
                refdes: format!("C{count}"),
                value: "100nF".into(),
                footprint: "0805".into(),
                x: cx,
                y: cy,
                rot_deg: 0.0,
                layer: self.active_layer,
                body_w: 2.4,
                body_h: 1.5,
                pads: make_res_pads("3V3", "GND"),
            },
            "IC" => PcbComponent {
                id,
                refdes: format!("U{count}"),
                value: "SOIC-8".into(),
                footprint: "SOIC-8".into(),
                x: cx,
                y: cy,
                rot_deg: 0.0,
                layer: CopperLayer::Front,
                body_w: 6.4,
                body_h: 5.4,
                pads: (0..4)
                    .map(|i| PcbPad {
                        num: format!("{}", i + 1),
                        local_x: -3.2,
                        local_y: -1.905 + i as f32 * 1.27,
                        w: 1.4,
                        h: 0.65,
                        drill: 0.0,
                        kind: PadKind::Smd,
                        net: if i == 0 { "3V3".into() } else { format!("N{id}_{}", i + 1) },
                    })
                    .chain((0..4).map(|i| PcbPad {
                        num: format!("{}", 8 - i),
                        local_x: 3.2,
                        local_y: -1.905 + i as f32 * 1.27,
                        w: 1.4,
                        h: 0.65,
                        drill: 0.0,
                        kind: PadKind::Smd,
                        net: if i == 3 { "GND".into() } else { format!("N{id}_{}", 8 - i) },
                    }))
                    .collect(),
            },
            _ => PcbComponent {
                id,
                refdes: format!("J{count}"),
                value: "HDR-2".into(),
                footprint: "PinHeader_1x02".into(),
                x: cx,
                y: cy,
                rot_deg: 0.0,
                layer: CopperLayer::Front,
                body_w: 2.8,
                body_h: 5.4,
                pads: vec![
                    PcbPad { num: "1".into(), local_x: 0.0, local_y: -1.27, w: 1.75, h: 1.75, drill: 0.9, kind: PadKind::Tht, net: "3V3".into() },
                    PcbPad { num: "2".into(), local_x: 0.0, local_y: 1.27, w: 1.75, h: 1.75, drill: 0.9, kind: PadKind::Tht, net: "GND".into() },
                ],
            },
        };
        self.board.components.push(comp);
        self.selected = Some(Selection::Component(id));
        self.local_dirty = true;
        self.run_drc();
    }

    fn sync_from_server(&mut self, egui_ctx: egui::Context, push: bool) {
        if self.syncing {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.syncing = true;
        self.status_msg = if push { "Pushing board to :5051..." } else { "Syncing from :5051..." }.into();
        let tx = self.sync_tx.clone();
        let payload = if push {
            serde_json::to_string(&self.board).ok()
        } else {
            None
        };
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    if let Some(body) = payload {
                        match client
                            .post("http://127.0.0.1:5051/api/board")
                            .timeout(Duration::from_secs(4))
                            .header("Content-Type", "application/json")
                            .body(body)
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => SyncMsg::Status("Pushed board to :5051".into()),
                            Ok(r) => SyncMsg::Status(format!(":5051 POST returned {}", r.status())),
                            Err(_) => SyncMsg::Status("Offline (:5051 not running) — local mode active".into()),
                        }
                    } else {
                        match client
                            .get("http://127.0.0.1:5051/api/board")
                            .timeout(Duration::from_secs(4))
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => match r.json::<PcbBoard>().await {
                                Ok(b) => SyncMsg::Loaded(b, "Synced board from :5051".into()),
                                Err(e) => SyncMsg::Status(format!(":5051 JSON mismatch: {e}")),
                            },
                            Ok(r) => SyncMsg::Status(format!(":5051 returned {}", r.status())),
                            Err(_) => SyncMsg::Status("Offline (:5051 not running) — local starter board active".into()),
                        }
                    }
                }
                None => SyncMsg::Status("HTTP client init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn run_kicad_drc_server(&mut self, egui_ctx: egui::Context) {
        if self.syncing {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.syncing = true;
        self.status_msg = "Running KiCad CLI DRC on :5051...".into();
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({ "tool": "run_kicad_drc", "args": {} });
                    match client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(60))
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => match r.json::<serde_json::Value>().await {
                            Ok(v) if v.get("ok").and_then(|x| x.as_bool()) == Some(true) => {
                                let mut out = Vec::new();
                                if let Some(arr) = v.get("violations").and_then(|x| x.as_array()) {
                                    for item in arr {
                                        let sev = match item.get("severity").and_then(|x| x.as_str()).unwrap_or("error") {
                                            "warning" => "WARN",
                                            _ => "ERR",
                                        };
                                        let desc = item.get("description").and_then(|x| x.as_str()).unwrap_or("DRC violation");
                                        let vtype = item.get("type").and_then(|x| x.as_str()).unwrap_or("");
                                        out.push(DrcViolation {
                                            x: item.get("x_mm").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                                            y: item.get("y_mm").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                                            severity: sev,
                                            message: format!("[KiCad:{vtype}] {desc}"),
                                        });
                                    }
                                }
                                if let Some(arr) = v.get("unconnected_items").and_then(|x| x.as_array()) {
                                    for item in arr {
                                        let desc = item.get("description").and_then(|x| x.as_str()).unwrap_or("Unconnected");
                                        out.push(DrcViolation {
                                            x: item.get("x_mm").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                                            y: item.get("y_mm").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                                            severity: "ERR",
                                            message: format!("[KiCad:unconnected] {desc}"),
                                        });
                                    }
                                }
                                let errs = v.get("errors").and_then(|x| x.as_u64()).unwrap_or(0);
                                let warns = v.get("warnings").and_then(|x| x.as_u64()).unwrap_or(0);
                                let unconn = v.get("unconnected").and_then(|x| x.as_u64()).unwrap_or(0);
                                let kver = v.get("kicad_version").and_then(|x| x.as_str()).unwrap_or("KiCad");
                                let summary = format!("KiCad {kver} DRC: {errs} err, {warns} warn, {unconn} unconn");
                                SyncMsg::KicadDrc(out, summary)
                            }
                            Ok(v) => SyncMsg::Status(format!(
                                "KiCad DRC err: {}",
                                v.get("error").and_then(|x| x.as_str()).unwrap_or("failed")
                            )),
                            Err(e) => SyncMsg::Status(format!("KiCad DRC parse err: {e}")),
                        },
                        Ok(r) => SyncMsg::Status(format!(":5051 returned {}", r.status())),
                        Err(_) => SyncMsg::Status("Offline (:5051 not running — ask JAC or start pcb_tools.py)".into()),
                    }
                }
                None => SyncMsg::Status("HTTP client init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn auto_route_server(&mut self, egui_ctx: egui::Context) {
        if self.syncing {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.syncing = true;
        self.status_msg = "2-layer A* routing on :5051...".into();
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({ "tool": "auto_route_all", "args": {} });
                    match client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(60))
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(r) => {
                            let route_v = r.json::<serde_json::Value>().await.ok();
                            let routed = route_v.as_ref().and_then(|v| v.get("routed")).and_then(|x| x.as_u64()).unwrap_or(0);
                            let vias = route_v.as_ref().and_then(|v| v.get("n_vias")).and_then(|x| x.as_u64()).unwrap_or(0);
                            match client
                                .get("http://127.0.0.1:5051/api/board")
                                .timeout(Duration::from_secs(10))
                                .send()
                                .await
                            {
                                Ok(br) if br.status().is_success() => match br.json::<PcbBoard>().await {
                                    Ok(b) => SyncMsg::Loaded(b, format!("Auto-routed {routed} nets ({vias} vias)")),
                                    Err(e) => SyncMsg::Status(format!("Board parse err: {e}")),
                                },
                                _ => SyncMsg::Status(format!("Routed {routed} nets; refresh failed")),
                            }
                        }
                        Err(_) => SyncMsg::Status("Offline (:5051 not running)".into()),
                    }
                }
                None => SyncMsg::Status("HTTP client init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn poll_server_revision(&mut self, egui_ctx: egui::Context) {
        if self.rev_poll_inflight {
            return;
        }
        let Some(rt) = shared_rt() else {
            return;
        };
        self.last_poll = std::time::Instant::now();
        self.rev_poll_inflight = true;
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
                            let _ = tx.send(SyncMsg::ServerRev(rev, n));
                            sent = true;
                        }
                    }
                }
            }
            if !sent {
                let _ = tx.send(SyncMsg::RevPollDone);
            }
            egui_ctx.request_repaint();
        });
    }

    fn poll_live_sim(&mut self, egui_ctx: egui::Context) {
        if self.sim_poll_inflight {
            return;
        }
        let Some(rt) = shared_rt() else {
            return;
        };
        self.last_sim_poll = std::time::Instant::now();
        self.sim_poll_inflight = true;
        let sim_url = self
            .board
            .sim_link
            .as_ref()
            .map(|s| s.sim_url.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "http://127.0.0.1:8080".into());
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let ov = async {
                let Some(client) = shared_http() else {
                    return LiveSimOverlay::default();
                };
                let base = sim_url.trim_end_matches('/');
                let live_url = format!("{base}/api/live-bench");
                let resp = match client
                    .get(&live_url)
                    .timeout(Duration::from_millis(650))
                    .send()
                    .await
                {
                    Ok(r) => r,
                    Err(_) => return LiveSimOverlay::default(),
                };
                // Clean fallback to `/api/bench` when `/api/live-bench` returns 404 (e.g. pp_web v2)
                if resp.status() == reqwest::StatusCode::NOT_FOUND {
                    let bench_url = format!("{base}/api/bench");
                    let Ok(br) = client
                        .get(&bench_url)
                        .timeout(Duration::from_millis(650))
                        .send()
                        .await
                    else {
                        return LiveSimOverlay::default();
                    };
                    if !br.status().is_success() {
                        return LiveSimOverlay::default();
                    }
                    let Ok(bv) = br.json::<serde_json::Value>().await else {
                        return LiveSimOverlay::default();
                    };
                    let b0 = bv.get("boards").and_then(|x| x.as_array()).and_then(|a| a.first());
                    let running = b0
                        .and_then(|b| {
                            b.get("running")
                                .and_then(|x| x.as_bool())
                                .or_else(|| b.get("status").and_then(|x| x.as_str()).map(|s| s == "running"))
                        })
                        .unwrap_or(false);
                    let device = b0
                        .and_then(|b| {
                            b.get("device")
                                .or_else(|| b.get("machine"))
                                .or_else(|| b.get("board"))
                                .and_then(|x| x.as_str())
                        })
                        .unwrap_or("")
                        .to_string();
                    return LiveSimOverlay {
                        connected: true,
                        running,
                        solver: "dc".into(),
                        device,
                        ..Default::default()
                    };
                }
                if !resp.status().is_success() {
                    return LiveSimOverlay::default();
                }
                let Ok(v) = resp.json::<serde_json::Value>().await else {
                    return LiveSimOverlay::default();
                };
                let mut out = LiveSimOverlay {
                    connected: true,
                    running: v.get("running").and_then(|x| x.as_bool()).unwrap_or(false),
                    solver: v.get("solver").and_then(|x| x.as_str()).unwrap_or("dc").to_string(),
                    device: v.get("device").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    ..Default::default()
                };
                if let Some(nobj) = v.get("nets").and_then(|x| x.as_object()) {
                    for (k, val) in nobj {
                        if let Some(f) = val.as_f64() {
                            out.end_volts.insert(k.clone(), f);
                        }
                    }
                }
                if let Some(pobj) = v.get("parts").and_then(|x| x.as_object()) {
                    for (k, val) in pobj {
                        let brightness = val
                            .get("brightness")
                            .and_then(|x| x.as_f64())
                            .unwrap_or(0.0) as f32;
                        let amps = val.get("amps").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        let volts = val.get("volts").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        out.parts.insert(
                            k.clone(),
                            LiveSimPart {
                                brightness,
                                amps,
                                volts,
                            },
                        );
                    }
                }
                if let Some(warr) = v.get("warnings").and_then(|x| x.as_array()) {
                    for w in warr {
                        if let Some(s) = w.as_str() {
                            out.warnings.push(s.to_string());
                        }
                    }
                }
                out
            }
            .await;
            let _ = tx.send(SyncMsg::LiveSim(ov));
            egui_ctx.request_repaint();
        });
    }

    fn verify_copper_server(
        &mut self,
        egui_ctx: egui::Context,
        apply_to_sim: bool,
        restore_sim: bool,
    ) {
        if self.syncing {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.syncing = true;
        self.status_msg = if restore_sim {
            "Restoring ideal Renode bench...".into()
        } else if apply_to_sim {
            "Verifying copper & pushing faults to Renode...".into()
        } else {
            "Verifying 2-layer copper connectivity...".into()
        };
        let tx = self.sync_tx.clone();
        let push_body = if self.local_dirty && !restore_sim {
            serde_json::to_string(&self.board).ok()
        } else {
            None
        };
        self.local_dirty = false;
        let sim_url = self
            .board
            .sim_link
            .as_ref()
            .map(|s| s.sim_url.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "http://127.0.0.1:8080".into());
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    if let Some(b_json) = push_body {
                        let _ = client
                            .post("http://127.0.0.1:5051/api/board")
                            .timeout(Duration::from_secs(10))
                            .header("Content-Type", "application/json")
                            .body(b_json)
                            .send()
                            .await;
                    }
                    let body = serde_json::json!({
                        "tool": "verify_copper_connectivity",
                        "args": {
                            "apply_to_sim": apply_to_sim,
                            "restore_sim": restore_sim,
                            "sim_url": sim_url,
                        }
                    });
                    match client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(20))
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => match r.json::<serde_json::Value>().await {
                            Ok(v) if v.get("ok").and_then(|x| x.as_bool()) == Some(true) => {
                                let restored = v.get("restored").and_then(|x| x.as_bool()).unwrap_or(false);
                                let pass = v.get("copper_pass").and_then(|x| x.as_bool()).unwrap_or(restored);
                                let sim_applied = v.get("sim_applied").and_then(|x| x.as_bool()).unwrap_or(false);
                                let summary = v
                                    .get("summary")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("Copper verification complete")
                                    .to_string();
                                let opens = v
                                    .get("opens")
                                    .and_then(|x| x.as_array())
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|o| o.get("net").and_then(|n| n.as_str()).map(|s| s.to_string()))
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let shorts = v
                                    .get("shorts")
                                    .and_then(|x| x.as_array())
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|s| {
                                                let a = s.get("net_a").and_then(|x| x.as_str())?;
                                                let b = s.get("net_b").and_then(|x| x.as_str())?;
                                                Some(format!("{a}↔{b}"))
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                SyncMsg::CopperVerify(CopperVerifyBanner {
                                    pass,
                                    opens,
                                    shorts,
                                    sim_applied,
                                    restored,
                                    summary,
                                })
                            }
                            Ok(v) => SyncMsg::Status(format!(
                                "Copper check err: {}",
                                v.get("error").and_then(|x| x.as_str()).unwrap_or("failed")
                            )),
                            Err(e) => SyncMsg::Status(format!("Copper check parse err: {e}")),
                        },
                        Ok(r) => SyncMsg::Status(format!(":5051 returned {}", r.status())),
                        Err(_) => SyncMsg::Status("Offline (:5051 not running)".into()),
                    }
                }
                None => SyncMsg::Status("HTTP client init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn pcb_net_live_volts(&self, net: &str) -> Option<f64> {
        if !self.live_sim_enabled || !self.live_sim.connected || net.is_empty() {
            return None;
        }
        if let Some(link) = &self.board.sim_link {
            if let Some(ends) = link.net_to_sim_ends.get(net) {
                for ep in ends {
                    if let Some(&v) = self.live_sim.end_volts.get(ep) {
                        return Some(v);
                    }
                }
            }
        }
        // Fallback direct rail / pin lookup
        if let Some(&v) = self.live_sim.end_volts.get(&format!("rail:{net}")) {
            return Some(v);
        }
        if let Some(&v) = self.live_sim.end_volts.get(&format!("pin:b1/{net}")) {
            return Some(v);
        }
        if net.eq_ignore_ascii_case("GND") {
            return Some(0.0);
        }
        None
    }

    fn pcb_comp_live_part(&self, comp: &PcbComponent) -> Option<(&str, &LiveSimPart)> {
        if !self.live_sim_enabled || !self.live_sim.connected {
            return None;
        }
        let pid = self
            .board
            .sim_link
            .as_ref()
            .and_then(|l| l.ref_to_sim_part.get(&comp.refdes))
            .map(|s| s.as_str())?;
        self.live_sim.parts.get(pid).map(|st| (pid, st))
    }

    pub fn trigger_verify_copper(
        &mut self,
        egui_ctx: egui::Context,
        apply_to_sim: bool,
        restore_sim: bool,
    ) {
        self.verify_copper_server(egui_ctx, apply_to_sim, restore_sim);
    }

    pub fn set_view_3d(&mut self, egui_ctx: egui::Context, enabled: bool, side: &str) {
        self.view_3d = enabled;
        self.raytrace_overlay = false;
        if enabled {
            if !side.is_empty() {
                self.cam_3d.set_preset(side, &self.board);
            } else if !self.cam_3d.fitted {
                self.cam_3d.fit(&self.board);
            }
            if !self.mesh3d_loading
                && self.mesh3d.as_ref().map_or(true, |m| m.rev != self.server_rev && self.server_rev > 0)
            {
                self.fetch_mesh3d(egui_ctx.clone());
            }
            egui_ctx.request_repaint();
        }
    }

    pub fn trigger_enclosure_test(&mut self, egui_ctx: egui::Context, height_mm: f32) {
        self.view_3d = true;
        self.raytrace_overlay = false;
        if self.mesh3d.is_none() && !self.mesh3d_loading {
            self.fetch_mesh3d(egui_ctx.clone());
        }
        self.generate_enclosure_server(egui_ctx, height_mm);
    }

    fn fetch_mesh3d(&mut self, egui_ctx: egui::Context) {
        if self.mesh3d_loading {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.mesh3d_loading = true;
        self.status_msg = "Streaming real KiCad 10 STEP 3D meshes...".into();
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => match client
                    .get("http://127.0.0.1:5051/api/mesh3d")
                    .timeout(Duration::from_secs(60))
                    .send()
                    .await
                {
                    Ok(r) if r.status().is_success() => match r.bytes().await {
                        Ok(bytes) => match crate::pcb_3d::KicadMesh3d::from_bytes(&bytes) {
                            Some(m) => SyncMsg::Mesh3d(m),
                            None => SyncMsg::Status("GLB mesh3d decode failed".into()),
                        },
                        Err(e) => SyncMsg::Status(format!("mesh3d read err: {e}")),
                    },
                    _ => SyncMsg::Status("Using procedural 3D meshes (:5051 mesh3d unavailable)".into()),
                },
                None => SyncMsg::Status("HTTP client init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn load_enclosure_server(&mut self, egui_ctx: egui::Context, path: String) {
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.status_msg = format!("Checking mechanical enclosure {path}...");
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({"tool": "load_enclosure_mesh", "args": {"path": path}});
                    match client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(45))
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(r) => {
                            let v = r.json::<serde_json::Value>().await.unwrap_or_default();
                            let summary = v.get("summary").or_else(|| v.get("error")).and_then(|x| x.as_str()).unwrap_or("Enclosure loaded").to_string();
                            if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                                if let Ok(er) = client
                                    .get("http://127.0.0.1:5051/api/enclosure")
                                    .timeout(Duration::from_secs(45))
                                    .send()
                                    .await
                                {
                                    if let Ok(bytes) = er.bytes().await {
                                        if let Some(enc) = crate::pcb_3d::EnclosureMesh3d::from_bytes(&bytes) {
                                            let _ = tx.send(SyncMsg::Enclosure3d(Some(enc), summary));
                                            egui_ctx.request_repaint();
                                            return;
                                        }
                                    }
                                }
                            }
                            SyncMsg::Status(summary)
                        }
                        Err(_) => SyncMsg::Status("Offline (:5051 not running)".into()),
                    }
                }
                None => SyncMsg::Status("HTTP init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn generate_enclosure_server(&mut self, egui_ctx: egui::Context, inner_height_mm: f32) {
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.status_msg = format!("Generating {inner_height_mm:.1}mm enclosure & running 3D clearance check...");
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({"tool": "generate_enclosure_box", "args": {"inner_height_mm": inner_height_mm}});
                    match client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(45))
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(r) => {
                            let v = r.json::<serde_json::Value>().await.unwrap_or_default();
                            let summary = v.get("summary").and_then(|x| x.as_str()).unwrap_or("Enclosure ready").to_string();
                            if let Ok(er) = client
                                .get("http://127.0.0.1:5051/api/enclosure")
                                .timeout(Duration::from_secs(45))
                                .send()
                                .await
                            {
                                if let Ok(bytes) = er.bytes().await {
                                    if let Some(enc) = crate::pcb_3d::EnclosureMesh3d::from_bytes(&bytes) {
                                        let _ = tx.send(SyncMsg::Enclosure3d(Some(enc), summary));
                                        egui_ctx.request_repaint();
                                        return;
                                    }
                                }
                            }
                            SyncMsg::Status(summary)
                        }
                        Err(_) => SyncMsg::Status("Offline (:5051 not running)".into()),
                    }
                }
                None => SyncMsg::Status("HTTP init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn clear_enclosure_server(&mut self, egui_ctx: egui::Context) {
        self.enclosure3d = None;
        let Some(rt) = shared_rt() else {
            return;
        };
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            if let Some(client) = shared_http() {
                let _ = client
                    .post("http://127.0.0.1:5051")
                    .timeout(Duration::from_secs(4))
                    .json(&serde_json::json!({"tool": "clear_enclosure", "args": {}}))
                    .send()
                    .await;
            }
            let _ = tx.send(SyncMsg::Enclosure3d(None, "Enclosure overlay cleared".into()));
            egui_ctx.request_repaint();
        });
    }

    fn set_stackup_server(&mut self, egui_ctx: egui::Context, layers: u8) {
        self.board.stackup_layers = layers;
        self.local_dirty = true;
        self.status_msg = format!("Switching to {layers}-layer PCB stackup...");
        let Some(rt) = shared_rt() else {
            return;
        };
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({"tool": "set_stackup", "args": {"layers": layers}});
                    match client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(6))
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => {
                            let v = r.json::<serde_json::Value>().await.unwrap_or_default();
                            SyncMsg::Status(
                                v.get("summary")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or("Stackup updated")
                                    .to_string(),
                            )
                        }
                        _ => SyncMsg::Status(format!("Local {layers}-layer stackup set")),
                    }
                }
                None => SyncMsg::Status("HTTP init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn shove_move_server(&mut self, egui_ctx: egui::Context, comp_ref: String, x_mm: f32, y_mm: f32) {
        let Some(rt) = shared_rt() else { return; };
        let tx = self.sync_tx.clone();
        self.status_msg = format!("Shove-routing around moved {comp_ref}...");
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({
                        "tool": "shove_move_component",
                        "args": {"comp": comp_ref, "x_mm": x_mm, "y_mm": y_mm}
                    });
                    match client.post("http://127.0.0.1:5051").timeout(Duration::from_secs(15)).json(&body).send().await {
                        Ok(r) if r.status().is_success() => {
                            let v = r.json::<serde_json::Value>().await.unwrap_or_default();
                            let ms = v.get("elapsed_ms").and_then(|x| x.as_f64()).unwrap_or(0.0);
                            let n_shoved = v.get("shoved_nets").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0);
                            // Fetch updated board immediately after shove
                            if let Ok(br) = client.get("http://127.0.0.1:5051/api/board").timeout(Duration::from_secs(6)).send().await {
                                if let Ok(board) = br.json::<PcbBoard>().await {
                                    SyncMsg::Loaded(board, format!("Shove-routed {n_shoved} nets around {comp_ref} in {ms:.0}ms"))
                                } else {
                                    SyncMsg::Status(format!("Shove-routed {n_shoved} nets in {ms:.0}ms"))
                                }
                            } else {
                                SyncMsg::Status(format!("Shove-routed {n_shoved} nets in {ms:.0}ms"))
                            }
                        }
                        _ => SyncMsg::Status(format!("Moved {comp_ref} locally")),
                    }
                }
                None => SyncMsg::Status("HTTP init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn sync_kicad_live_server(&mut self, egui_ctx: egui::Context, direction: &'static str) {
        let Some(rt) = shared_rt() else { return; };
        let tx = self.sync_tx.clone();
        self.status_msg = format!("KiCad Live Sync ({direction})...");
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({"tool": "sync_kicad_live", "args": {"direction": direction}});
                    match client.post("http://127.0.0.1:5051").timeout(Duration::from_secs(15)).json(&body).send().await {
                        Ok(r) if r.status().is_success() => {
                            let v = r.json::<serde_json::Value>().await.unwrap_or_default();
                            let act = v.get("action").and_then(|x| x.as_str()).unwrap_or("synced");
                            let path = v.get("path").and_then(|x| x.as_str()).unwrap_or("");
                            if act == "pulled" || act == "auto_pulled" {
                                if let Ok(br) = client.get("http://127.0.0.1:5051/api/board").timeout(Duration::from_secs(6)).send().await {
                                    if let Ok(board) = br.json::<PcbBoard>().await {
                                        SyncMsg::Loaded(board, format!("KiCad Live Sync: {act} ← {path}"))
                                    } else {
                                        SyncMsg::Status(format!("KiCad Live Sync: {act}"))
                                    }
                                } else {
                                    SyncMsg::Status(format!("KiCad Live Sync: {act}"))
                                }
                            } else {
                                SyncMsg::Status(format!("KiCad Live Sync: {act} ({path})"))
                            }
                        }
                        _ => SyncMsg::Status("KiCad Live Sync failed".into()),
                    }
                }
                None => SyncMsg::Status("HTTP init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn export_fab_pack_server(&mut self, egui_ctx: egui::Context) {
        if self.syncing {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.syncing = true;
        self.status_msg = "Generating JLCPCB Gerbers + Excellon Drill + CPL + BOM ZIP...".into();
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({"tool": "export_fab_pack", "args": {}});
                    match client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(60))
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => {
                            let v = r.json::<serde_json::Value>().await.unwrap_or_default();
                            let s = v
                                .get("summary")
                                .or_else(|| v.get("error"))
                                .and_then(|x| x.as_str())
                                .unwrap_or("Fab Pack exported")
                                .to_string();
                            SyncMsg::Status(s)
                        }
                        _ => SyncMsg::Status("Fab Pack export failed (:5051 offline?)".into()),
                    }
                }
                None => SyncMsg::Status("HTTP init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn import_kicad_sch_server(&mut self, egui_ctx: egui::Context, path: String) {
        if self.syncing {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.syncing = true;
        self.status_msg = format!("Importing KiCad schematic {path}...");
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({"tool": "import_kicad_sch", "args": {"path": path}});
                    match client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(30))
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => {
                            let v = r.json::<serde_json::Value>().await.unwrap_or_default();
                            let s = v.get("summary").and_then(|x| x.as_str()).unwrap_or("Imported .kicad_sch").to_string();
                            if let Ok(br) = client
                                .get("http://127.0.0.1:5051/api/board")
                                .timeout(Duration::from_secs(10))
                                .send()
                                .await
                            {
                                if let Ok(b) = br.json::<PcbBoard>().await {
                                    let _ = tx.send(SyncMsg::Loaded(b, s));
                                    egui_ctx.request_repaint();
                                    return;
                                }
                            }
                            SyncMsg::Status(s)
                        }
                        _ => SyncMsg::Status("Import .kicad_sch failed".into()),
                    }
                }
                None => SyncMsg::Status("HTTP init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn fetch_3d_render(&mut self, egui_ctx: egui::Context, side: &str, rotate_override: Option<String>) {
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.view_3d_side = side.to_string();
        self.view_3d_loading = true;
        self.raytrace_overlay = true;
        self.status_msg = format!("Raytracing Studio 3D STEP ({side})...");
        let tx = self.sync_tx.clone();
        let side_s = side.to_string();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let mut url = format!("http://127.0.0.1:5051/api/render?side={side_s}&w=1280&h=860&quality=high");
                    if let Some(rot) = rotate_override {
                        if !rot.is_empty() {
                            url.push_str(&format!("&rotate={rot}"));
                        }
                    }
                    match client.get(&url).timeout(Duration::from_secs(60)).send().await {
                        Ok(r) if r.status().is_success() => match r.bytes().await {
                            Ok(bytes) => match image::load_from_memory(&bytes) {
                                Ok(img) => {
                                    let rgba = img.to_rgba8();
                                    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
                                    SyncMsg::Render3d(side_s, rgba.into_raw(), w, h)
                                }
                                Err(e) => SyncMsg::Status(format!("3D PNG decode err: {e}")),
                            },
                            Err(e) => SyncMsg::Status(format!("3D read err: {e}")),
                        },
                        Ok(r) => SyncMsg::Status(format!("3D render returned {}", r.status())),
                        Err(_) => SyncMsg::Status("Offline (:5051 not running)".into()),
                    }
                }
                None => SyncMsg::Status("HTTP client init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn fetch_checkpoints(&mut self, egui_ctx: egui::Context) {
        let Some(rt) = shared_rt() else { return };
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            if let Some(client) = shared_http() {
                if let Ok(r) = client
                    .get("http://127.0.0.1:5051/api/checkpoints")
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    if let Ok(v) = r.json::<serde_json::Value>().await {
                        if let Some(arr) = v.get("checkpoints") {
                            if let Ok(list) = serde_json::from_value::<Vec<CheckpointEntry>>(arr.clone()) {
                                let _ = tx.send(SyncMsg::Checkpoints(list));
                                egui_ctx.request_repaint();
                            }
                        }
                    }
                }
            }
        });
    }

    fn create_checkpoint_server(&mut self, egui_ctx: egui::Context, label: String) {
        let Some(rt) = shared_rt() else { return };
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            if let Some(client) = shared_http() {
                let body = serde_json::json!({"tool": "create_checkpoint", "args": {"label": label}});
                let _ = client
                    .post("http://127.0.0.1:5051")
                    .timeout(Duration::from_secs(6))
                    .json(&body)
                    .send()
                    .await;
                if let Ok(r) = client
                    .get("http://127.0.0.1:5051/api/checkpoints")
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    if let Ok(v) = r.json::<serde_json::Value>().await {
                        if let Some(arr) = v.get("checkpoints") {
                            if let Ok(list) = serde_json::from_value::<Vec<CheckpointEntry>>(arr.clone()) {
                                let _ = tx.send(SyncMsg::Checkpoints(list));
                            }
                        }
                    }
                }
                let _ = tx.send(SyncMsg::Status("Saved design checkpoint".into()));
                egui_ctx.request_repaint();
            }
        });
    }

    fn restore_checkpoint_server(&mut self, egui_ctx: egui::Context, cp_id: u64) {
        if self.syncing {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.syncing = true;
        self.status_msg = format!("Restoring checkpoint #{cp_id}...");
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({"tool": "restore_checkpoint", "args": {"id": cp_id}});
                    let _ = client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(10))
                        .json(&body)
                        .send()
                        .await;
                    match client
                        .get("http://127.0.0.1:5051/api/board")
                        .timeout(Duration::from_secs(10))
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => match r.json::<PcbBoard>().await {
                            Ok(b) => SyncMsg::Loaded(b, format!("Restored checkpoint #{cp_id}")),
                            Err(e) => SyncMsg::Status(format!("Parse err: {e}")),
                        },
                        _ => SyncMsg::Status("Checkpoint restore failed".into()),
                    }
                }
                None => SyncMsg::Status("HTTP init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn diff_checkpoint_server(&mut self, egui_ctx: egui::Context, cp_id: u64) {
        let Some(rt) = shared_rt() else { return };
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            if let Some(client) = shared_http() {
                let body = serde_json::json!({"tool": "diff_checkpoint", "args": {"id": cp_id}});
                if let Ok(r) = client
                    .post("http://127.0.0.1:5051")
                    .timeout(Duration::from_secs(8))
                    .json(&body)
                    .send()
                    .await
                {
                    if let Ok(v) = r.json::<serde_json::Value>().await {
                        if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                            let added = v
                                .get("added_tracks")
                                .and_then(|x| serde_json::from_value::<Vec<DiffSeg>>(x.clone()).ok())
                                .unwrap_or_default();
                            let removed = v
                                .get("removed_tracks")
                                .and_then(|x| serde_json::from_value::<Vec<DiffSeg>>(x.clone()).ok())
                                .unwrap_or_default();
                            let summary = v
                                .get("summary")
                                .and_then(|x| x.as_str())
                                .unwrap_or("Diff ready")
                                .to_string();
                            let _ = tx.send(SyncMsg::CopperDiff(CopperDiffOverlay {
                                checkpoint_id: cp_id,
                                summary,
                                added_tracks: added,
                                removed_tracks: removed,
                            }));
                            egui_ctx.request_repaint();
                        }
                    }
                }
            }
        });
    }

    fn import_kicad_pcb_server(&mut self, egui_ctx: egui::Context, path: String) {
        if self.syncing {
            return;
        }
        let Some(rt) = shared_rt() else {
            self.status_msg = "Async runtime unavailable".into();
            return;
        };
        self.syncing = true;
        self.status_msg = format!("Importing KiCad board {path}...");
        let tx = self.sync_tx.clone();
        rt.spawn(async move {
            let msg = match shared_http() {
                Some(client) => {
                    let body = serde_json::json!({"tool": "import_kicad_pcb", "args": {"path": path}});
                    match client
                        .post("http://127.0.0.1:5051")
                        .timeout(Duration::from_secs(30))
                        .json(&body)
                        .send()
                        .await
                    {
                        Ok(r) if r.status().is_success() => match client
                            .get("http://127.0.0.1:5051/api/board")
                            .timeout(Duration::from_secs(10))
                            .send()
                            .await
                        {
                            Ok(br) if br.status().is_success() => match br.json::<PcbBoard>().await {
                                Ok(b) => SyncMsg::Loaded(b, "Imported real .kicad_pcb board".into()),
                                Err(e) => SyncMsg::Status(format!("Parse err: {e}")),
                            },
                            _ => SyncMsg::Status("Imported .kicad_pcb; refresh failed".into()),
                        },
                        _ => SyncMsg::Status("Import .kicad_pcb failed (:5051 offline?)".into()),
                    }
                }
                None => SyncMsg::Status("HTTP init failed".into()),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    fn toggle_pin_entity(&mut self, entity: PinnedEntity) {
        if let Some(idx) = self.pinned_entities.iter().position(|e| e.key == entity.key) {
            self.pinned_entities.remove(idx);
        } else {
            self.pinned_entities.push(entity);
        }
    }

    fn pin_selected_entity(&mut self) {
        match self.selected {
            Some(Selection::Component(cid)) => {
                if let Some(c) = self.board.components.iter().find(|c| c.id == cid).cloned() {
                    let nets: Vec<String> = c
                        .pads
                        .iter()
                        .filter(|p| !p.net.is_empty())
                        .take(10)
                        .map(|p| {
                            if let Some(v) = self.pcb_net_live_volts(&p.net) {
                                format!("{}={}({:.2}V)", p.num, p.net, v)
                            } else {
                                format!("{}={}", p.num, p.net)
                            }
                        })
                        .collect();
                    let chip = format!("{} ({})", c.refdes, c.value);
                    let detail = format!(
                        "Component {} [{}] fp={} at ({:.2}, {:.2})mm rot {:.0}° nets=[{}]",
                        c.refdes,
                        c.value,
                        c.footprint,
                        c.x,
                        c.y,
                        c.rot_deg,
                        nets.join(", ")
                    );
                    self.toggle_pin_entity(PinnedEntity {
                        key: format!("comp:{}", c.refdes),
                        chip,
                        detail,
                    });
                }
            }
            Some(Selection::Track(tid)) => {
                if let Some(tr) = self.board.tracks.iter().find(|t| t.id == tid).cloned() {
                    let vstr = self
                        .pcb_net_live_volts(&tr.net)
                        .map(|v| format!(" · {:.2}V", v))
                        .unwrap_or_default();
                    let chip = format!("Net:{} ({}){}", tr.net, tr.layer.label(), vstr);
                    let detail = format!(
                        "Track #{} net={} layer={} width={:.2}mm ({:.2},{:.2})->({:.2},{:.2})mm{}",
                        tr.id,
                        tr.net,
                        tr.layer.label(),
                        tr.width,
                        tr.x1,
                        tr.y1,
                        tr.x2,
                        tr.y2,
                        vstr
                    );
                    self.toggle_pin_entity(PinnedEntity {
                        key: format!("trk:{}", tr.id),
                        chip,
                        detail,
                    });
                }
            }
            Some(Selection::Via(vid)) => {
                if let Some(v) = self.board.vias.iter().find(|v| v.id == vid).cloned() {
                    let chip = format!("Via:{} ({:.1},{:.1})", v.net, v.x, v.y);
                    let detail = format!(
                        "Via #{} net={} at ({:.2},{:.2})mm outer={:.2}mm drill={:.2}mm",
                        v.id, v.net, v.x, v.y, v.outer_dia, v.drill_dia
                    );
                    self.toggle_pin_entity(PinnedEntity {
                        key: format!("via:{}", v.id),
                        chip,
                        detail,
                    });
                }
            }
            None => {}
        }
    }

    fn build_pinned_prompt(&self) -> String {
        let mut s = format!(
            "Review these {} pinned PCB entities on '{}' ({:.1}x{:.1}mm, {} DRC items):\n",
            self.pinned_entities.len(),
            self.board.name,
            self.board.width_mm,
            self.board.height_mm,
            self.drc_violations.len()
        );
        for (i, e) in self.pinned_entities.iter().enumerate() {
            s.push_str(&format!("{}. {}\n", i + 1, e.detail));
        }
        s.push_str("Diagnose layout, routing, decoupling, or electrical issues and propose exact fixes.");
        s
    }

    pub fn trigger_kicad_drc(&mut self, egui_ctx: egui::Context) {
        self.run_kicad_drc_server(egui_ctx);
    }

    pub fn trigger_auto_route(&mut self, egui_ctx: egui::Context) {
        self.auto_route_server(egui_ctx);
    }

    pub fn trigger_sync(&mut self, egui_ctx: egui::Context) {
        self.sync_from_server(egui_ctx, false);
    }

    pub fn status_summary(&self) -> (usize, usize, usize, usize, String) {
        (
            self.board.components.len(),
            self.board.tracks.len(),
            self.board.vias.len(),
            self.drc_violations.len(),
            self.status_msg.clone(),
        )
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;

        // Live-watch :5051 revision counter every 1.2s so external/agent edits appear automatically
        if self.live_watch && !self.syncing && !self.rev_poll_inflight && self.last_poll.elapsed().as_millis() >= 1200 {
            self.poll_server_revision(ui.ctx().clone());
        }
        if self.cached_ratsnest_gnd_pour != self.show_gnd_pour {
            self.cached_ratsnest = self.compute_ratsnest();
            self.cached_ratsnest_gnd_pour = self.show_gnd_pour;
        }
        // Phase 2: Poll live Renode voltages & LED states from :8080/api/live-bench at ~4 Hz
        let sim_poll_ms: u128 = if self.live_sim.connected { 220 } else { 1400 };
        if self.live_sim_enabled && !self.sim_poll_inflight && self.last_sim_poll.elapsed().as_millis() >= sim_poll_ms {
            self.poll_live_sim(ui.ctx().clone());
        }
        if self.live_sim_enabled && self.live_sim.connected {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(220));
        } else if self.live_watch {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(1200));
        }

        // Auto-refresh live whenever the AI agent mutates the board via jac__pcb_* tools
        if ctx.pcb_revision > self.last_seen_revision && !self.syncing {
            self.last_seen_revision = ctx.pcb_revision;
            self.sync_from_server(ui.ctx().clone(), false);
        }

        // Cross-probing: if Schematic panel selected a component ref, mirror selection here
        if ctx.cross_probe_ref.is_some() && *ctx.cross_probe_ref != self.last_probed_ref {
            if let Some(ref target_ref) = *ctx.cross_probe_ref {
                if let Some(c) = self.board.components.iter().find(|c| c.refdes == *target_ref) {
                    self.selected = Some(Selection::Component(c.id));
                    self.pan_mm = Vec2::new(self.board.width_mm * 0.5 - c.x, self.board.height_mm * 0.5 - c.y);
                    self.status_msg = format!("Cross-probed {}", c.refdes);
                }
            }
            self.last_probed_ref = ctx.cross_probe_ref.clone();
        }

        // Drain async sync messages
        let mut need_pull = false;
        while let Ok(msg) = self.sync_rx.try_recv() {
            match msg {
                SyncMsg::Loaded(b, s) => {
                    self.syncing = false;
                    self.local_dirty = false;
                    self.next_id = compute_next_id(&b);
                    self.board = b;
                    self.selected = None;
                    self.first_fit = true;
                    self.cam_3d.fitted = false;
                    self.status_msg = s;
                    if let Some(kd) = self.board.kicad_drc.clone() {
                        self.cached_ratsnest = self.compute_ratsnest();
                        self.cached_ratsnest_gnd_pour = self.show_gnd_pour;
                        self.drc_violations = kd
                            .violations
                            .iter()
                            .map(|v| DrcViolation {
                                x: v.x_mm,
                                y: v.y_mm,
                                severity: if v.severity.eq_ignore_ascii_case("warning") {
                                    "WARN"
                                } else {
                                    "ERR"
                                },
                                message: v.description.clone(),
                            })
                            .collect();
                        if !kd.kicad_version.is_empty() {
                            self.status_msg = format!(
                                "{} · KiCad {} DRC: {} err, {} warn, {} unconn",
                                self.status_msg, kd.kicad_version, kd.errors, kd.warnings, kd.unconnected
                            );
                        }
                    } else {
                        self.run_drc();
                    }
                }
                SyncMsg::KicadDrc(viols, summary) => {
                    self.syncing = false;
                    self.drc_violations = viols;
                    self.show_drc = true;
                    self.show_drawer = true;
                    self.drawer_tab = 2;
                    self.status_msg = summary;
                }
                SyncMsg::ServerRev(rev, n_comps) => {
                    self.rev_poll_inflight = false;
                    if rev != self.server_rev && n_comps > 0 {
                        self.server_rev = rev;
                        need_pull = true;
                    }
                }
                SyncMsg::RevPollDone => {
                    self.rev_poll_inflight = false;
                }
                SyncMsg::LiveSim(ov) => {
                    self.sim_poll_inflight = false;
                    self.live_sim = ov;
                }
                SyncMsg::CopperVerify(banner) => {
                    self.syncing = false;
                    self.status_msg = banner.summary.clone();
                    self.copper_banner = Some(banner);
                }
                SyncMsg::Render3d(side, rgba, w, h) => {
                    self.view_3d_loading = false;
                    let img = ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                    self.view_3d_tex = Some(ui.ctx().load_texture(
                        format!("pcb_3d_{side}"),
                        img,
                        TextureOptions::LINEAR,
                    ));
                    self.status_msg = format!("KiCad 10 3D render ({side}, {w}×{h})");
                }
                SyncMsg::Mesh3d(m) => {
                    self.mesh3d_loading = false;
                    self.status_msg = format!("Loaded real KiCad 10 3D STEP meshes ({} tris)", m.tris.len());
                    self.mesh3d = Some(m);
                }
                SyncMsg::Enclosure3d(enc, summary) => {
                    self.enclosure3d = enc;
                    self.status_msg = summary;
                }
                SyncMsg::Checkpoints(list) => {
                    self.checkpoints = list;
                }
                SyncMsg::CopperDiff(diff) => {
                    self.status_msg = diff.summary.clone();
                    self.active_diff = Some(diff);
                    self.view_3d = false;
                }
                SyncMsg::Status(s) => {
                    self.syncing = false;
                    self.view_3d_loading = false;
                    self.mesh3d_loading = false;
                    self.status_msg = s;
                }
            }
        }
        if need_pull && !self.syncing {
            self.sync_from_server(ui.ctx().clone(), false);
        }

        // Top Toolbar — crisp, uncluttered Altium/Flux-style bar (zero emoji tofu, never collides in split view)
        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;

                    // Segmented primary tool group
                    egui::Frame::NONE
                        .fill(pal.bg)
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(3, 2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                let tool_btn = |ui: &mut Ui, active: bool, label: &str| {
                                    let btn = egui::Button::new(
                                        RichText::new(label)
                                            .size(11.0)
                                            .strong()
                                            .color(if active { Color32::WHITE } else { pal.dim }),
                                    )
                                    .fill(if active { pal.accent } else { Color32::TRANSPARENT })
                                    .frame(active)
                                    .corner_radius(CornerRadius::same(4));
                                    ui.add(btn).clicked()
                                };
                                if tool_btn(ui, self.tool == PcbTool::Select, "Select") {
                                    self.tool = PcbTool::Select;
                                    self.route_start = None;
                                }
                                if tool_btn(ui, self.tool == PcbTool::Route, "Route") {
                                    self.tool = PcbTool::Route;
                                }
                                if tool_btn(ui, self.tool == PcbTool::Via, "Via") {
                                    self.tool = PcbTool::Via;
                                    self.route_start = None;
                                }
                                if tool_btn(ui, self.tool == PcbTool::Annotate, "Pin") {
                                    self.tool = PcbTool::Annotate;
                                    self.route_start = None;
                                    self.view_3d = false;
                                }
                            });
                        });

                    ui.add_space(2.0);

                    // Active copper layer pill + 2L/4L stackup switcher
                    let layer_col = self.active_layer.color();
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(format!("● {}", self.active_layer.label()))
                                    .size(11.0)
                                    .strong()
                                    .color(layer_col),
                            )
                            .fill(layer_col.gamma_multiply(0.16))
                            .stroke(Stroke::new(1.0_f32, layer_col.gamma_multiply(0.55)))
                            .corner_radius(CornerRadius::same(5)),
                        )
                        .on_hover_text("Switch active copper layer (press V while routing)")
                        .clicked()
                    {
                        self.active_layer = self.active_layer.toggle();
                    }

                    let is_4l = self.board.stackup_layers >= 4;
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(if is_4l { "4L" } else { "2L" })
                                    .size(10.5)
                                    .strong()
                                    .color(if is_4l { pal.accent } else { pal.dim }),
                            )
                            .fill(pal.surface)
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(5)),
                        )
                        .on_hover_text("Toggle 2-Layer vs 4-Layer stackup")
                        .clicked()
                    {
                        let next_l = if is_4l { 2 } else { 4 };
                        self.set_stackup_server(ui.ctx().clone(), next_l);
                    }

                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Shove")
                                    .size(11.0)
                                    .strong()
                                    .color(if self.shove_enabled { pal.accent } else { pal.dim }),
                            )
                            .fill(pal.surface)
                            .stroke(Stroke::new(1.0_f32, if self.shove_enabled { pal.accent } else { pal.border }))
                            .corner_radius(CornerRadius::same(5)),
                        )
                        .on_hover_text("Interactive Push-and-Shove: dragging a part surgically reroutes colliding tracks via Rust jac-router (<40ms)")
                        .clicked()
                    {
                        self.shove_enabled = !self.shove_enabled;
                    }

                    if ui
                        .add_enabled(
                            !self.syncing,
                            egui::Button::new(RichText::new("KiCad Sync").size(11.0).color(pal.fg))
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(5)),
                        )
                        .on_hover_text("Live two-way KiCad sync (pulls edits saved in KiCad GUI or initializes live board.kicad_pcb)")
                        .clicked()
                    {
                        self.sync_kicad_live_server(ui.ctx().clone(), "auto");
                    }

                    if !self.board.diff_pair_reports.is_empty() {
                        for dp in self.board.diff_pair_reports.iter().take(2) {
                            let dp_col = if dp.ok { pal.success } else { pal.amber };
                            let txt = format!("{} {:.0}Ω Δ{:.2}mm", dp.name, dp.target_ohm, dp.skew_mm);
                            ui.label(RichText::new(txt).size(10.5).strong().color(dp_col))
                                .on_hover_text(format!(
                                    "Differential pair {} ({:.0} Ω): P={:.2} mm, N={:.2} mm, skew={:.3} mm",
                                    dp.name, dp.target_ohm, dp.pos_len_mm, dp.neg_len_mm, dp.skew_mm
                                ));
                        }
                    }

                    ui.add_space(2.0);

                    if ui
                        .add_enabled(
                            !self.syncing,
                            egui::Button::new(RichText::new("Auto-Route").size(11.0).color(pal.fg))
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(5)),
                        )
                        .on_hover_text("Compiled Rust N-layer PathFinder + Diff-Pair autorouter via :5051")
                        .clicked()
                    {
                        self.auto_route_server(ui.ctx().clone());
                    }

                    let drc_label = format!("DRC {}", self.drc_violations.len());
                    let drc_col = if self.drc_violations.iter().any(|v| v.severity == "ERR") {
                        pal.error
                    } else if !self.drc_violations.is_empty() {
                        pal.amber
                    } else {
                        pal.success
                    };
                    if ui
                        .add_enabled(
                            !self.syncing,
                            egui::Button::new(RichText::new(drc_label).size(11.0).strong().color(drc_col))
                                .fill(drc_col.gamma_multiply(0.12))
                                .stroke(Stroke::new(1.0_f32, drc_col.gamma_multiply(0.4)))
                                .corner_radius(CornerRadius::same(5)),
                        )
                        .on_hover_text("Run local KiCad CLI DRC")
                        .clicked()
                    {
                        self.run_kicad_drc_server(ui.ctx().clone());
                    }

                    let v3d_bg = if self.view_3d { pal.violet } else { pal.surface };
                    let v3d_fg = if self.view_3d { Color32::WHITE } else { pal.fg };
                    let v3d_lbl = if self.view_3d_loading { "3D…" } else { "3D" };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(v3d_lbl).size(11.0).strong().color(v3d_fg))
                                .fill(v3d_bg)
                                .stroke(Stroke::new(1.0_f32, if self.view_3d { pal.violet } else { pal.border }))
                                .corner_radius(CornerRadius::same(5)),
                        )
                        .on_hover_text("Toggle interactive 3D board viewport / KiCad raytrace")
                        .clicked()
                    {
                        let next = !self.view_3d;
                        self.set_view_3d(ui.ctx().clone(), next, "");
                    }

                    // Compact Tools menu (Live Sim, Copper->Sim, Fab Pack) so toolbar stays airy even in split pane
                    let sim_active = self.live_sim_enabled && self.live_sim.connected;
                    ui.menu_button(
                        RichText::new(if sim_active { "Tools ●" } else { "Tools ▾" })
                            .size(11.0)
                            .color(if sim_active { Color32::from_rgb(110, 255, 190) } else { pal.dim }),
                        |ui| {
                            if ui.checkbox(&mut self.live_sim_enabled, "Live Renode Sim Overlay (:8080)").changed() && self.live_sim_enabled {
                                self.poll_live_sim(ui.ctx().clone());
                            }
                            if ui.add_enabled(!self.syncing, egui::Button::new("Verify Copper -> Sim")).clicked() {
                                self.verify_copper_server(ui.ctx().clone(), true, false);
                                ui.close_menu();
                            }
                            if self.copper_banner.as_ref().is_some_and(|b| b.sim_applied && !b.restored) {
                                if ui.add_enabled(!self.syncing, egui::Button::new("Restore Bench Wires")).clicked() {
                                    self.verify_copper_server(ui.ctx().clone(), false, true);
                                    ui.close_menu();
                                }
                            }
                            ui.separator();
                            if ui.add_enabled(!self.syncing, egui::Button::new("Export JLCPCB / PCBWay Fab Pack")).clicked() {
                                self.export_fab_pack_server(ui.ctx().clone());
                                ui.close_menu();
                            }
                        },
                    );

                    // Right-aligned quiet menus
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;

                        if ui.selectable_label(self.show_drawer, RichText::new("Inspector").size(11.0)).clicked() {
                            self.show_drawer = !self.show_drawer;
                        }

                        let sync_lbl = if self.syncing {
                            RichText::new("◌ Sync").size(10.5).color(pal.amber)
                        } else if self.live_watch {
                            RichText::new("● Live").size(10.5).color(pal.success)
                        } else {
                            RichText::new("○ Offline").size(10.5).color(pal.dim)
                        };
                        ui.menu_button(sync_lbl, |ui| {
                            if ui.checkbox(&mut self.live_watch, "Auto-sync :5051").changed() {}
                            ui.separator();
                            if ui.button("↻ Pull from :5051").clicked() {
                                self.sync_from_server(ui.ctx().clone(), false);
                                ui.close_menu();
                            }
                            if ui.button("↑ Push to :5051").clicked() {
                                self.sync_from_server(ui.ctx().clone(), true);
                                ui.close_menu();
                            }
                            if ui.button("Run local DRC").clicked() {
                                self.show_drc = true;
                                self.run_drc();
                                self.show_drawer = true;
                                self.drawer_tab = 2;
                                ui.close_menu();
                            }
                        });

                        ui.menu_button(RichText::new("File ▾").size(11.0).color(pal.dim), |ui| {
                            if ui.button("Import KiCad .kicad_pcb...").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .add_filter("KiCad PCB", &["kicad_pcb"])
                                    .pick_file()
                                {
                                    self.import_kicad_pcb_server(
                                        ui.ctx().clone(),
                                        p.to_string_lossy().to_string(),
                                    );
                                }
                                ui.close_menu();
                            }
                            if ui.button("Import KiCad .kicad_sch...").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .add_filter("KiCad Schematic", &["kicad_sch"])
                                    .pick_file()
                                {
                                    self.import_kicad_sch_server(
                                        ui.ctx().clone(),
                                        p.to_string_lossy().to_string(),
                                    );
                                }
                                ui.close_menu();
                            }
                            if ui.button("Open PCB JSON...").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("PCB JSON", &["json"]).pick_file() {
                                    match std::fs::read_to_string(&p)
                                        .ok()
                                        .and_then(|s| serde_json::from_str::<PcbBoard>(&s).ok())
                                    {
                                        Some(b) => {
                                            self.next_id = compute_next_id(&b);
                                            self.board = b;
                                            self.selected = None;
                                            self.first_fit = true;
                                            self.run_drc();
                                            self.status_msg = format!("Opened {}", p.file_name().unwrap_or_default().to_string_lossy());
                                        }
                                        None => self.status_msg = "Failed to parse PCB JSON".into(),
                                    }
                                }
                                ui.close_menu();
                            }
                            if ui.button("Save PCB JSON...").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .set_file_name(format!("{}.pcb.json", self.board.name))
                                    .add_filter("PCB JSON", &["json"])
                                    .save_file()
                                {
                                    if let Ok(text) = serde_json::to_string_pretty(&self.board) {
                                        if std::fs::write(&p, text).is_ok() {
                                            self.status_msg = format!("Saved {}", p.file_name().unwrap_or_default().to_string_lossy());
                                        }
                                    }
                                }
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button("Load Starter Sample").clicked() {
                                self.board = sample_board();
                                self.next_id = compute_next_id(&self.board);
                                self.selected = Some(Selection::Component(1));
                                self.route_start = None;
                                self.first_fit = true;
                                self.run_drc();
                                self.status_msg = "Loaded starter STM32 board".into();
                                ui.close_menu();
                            }
                            if ui.button("Clear Board").clicked() {
                                self.board.components.clear();
                                self.board.tracks.clear();
                                self.board.vias.clear();
                                self.selected = None;
                                self.route_start = None;
                                self.run_drc();
                                self.status_msg = "Board cleared".into();
                                ui.close_menu();
                            }
                        });

                        ui.menu_button(RichText::new("View ▾").size(11.0).color(pal.dim), |ui| {
                            if ui.button("Fit Board to View").clicked() {
                                self.first_fit = true;
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.checkbox(&mut self.show_gnd_pour, "B.Cu GND Pour").changed() {
                                self.run_drc();
                            }
                            ui.checkbox(&mut self.show_ratsnest, "Ratsnest Airwires");
                            ui.checkbox(&mut self.show_drc, "DRC Markers");
                            ui.checkbox(&mut self.high_contrast_layer, "High-Contrast Active Layer");
                            ui.separator();
                            ui.label(RichText::new("Board Theme").size(10.5).color(pal.dim));
                            ui.selectable_value(&mut self.mask_theme, 0, "Editorial Blueprint");
                            ui.selectable_value(&mut self.mask_theme, 3, "KiCad Crimson Pour");
                            ui.selectable_value(&mut self.mask_theme, 1, "Deep Emerald");
                            ui.selectable_value(&mut self.mask_theme, 2, "Midnight Blue");
                            ui.selectable_value(&mut self.mask_theme, 4, "Matte Obsidian");
                            ui.separator();
                            ui.label(RichText::new("Grid Snap").size(10.5).color(pal.dim));
                            for g in [0.5_f32, 1.0, 1.27, 2.54] {
                                ui.selectable_value(&mut self.grid_mm, g, format!("{g:.2} mm"));
                            }
                        });

                        ui.menu_button(RichText::new("+ Part ▾").size(11.0).color(pal.dim), |ui| {
                            if ui.button("0805 Resistor").clicked() {
                                self.add_component_template("R");
                                ui.close_menu();
                            }
                            if ui.button("0805 Capacitor").clicked() {
                                self.add_component_template("C");
                                ui.close_menu();
                            }
                            if ui.button("SOIC-8 IC").clicked() {
                                self.add_component_template("IC");
                                ui.close_menu();
                            }
                            if ui.button("2-Pin Header").clicked() {
                                self.add_component_template("HDR");
                                ui.close_menu();
                            }
                        });
                    });
                });
            });

        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, pal.border),
        );

        // Main Split: Canvas + Resizable Right Side Drawer
        let avail = ui.available_rect_before_wrap();
        let max_dw = (avail.width() * 0.48).clamp(180.0, 560.0);
        let mut drawer_w = if self.show_drawer {
            jac_ui::splitter::load_split(ui, "pcb_drawer_w", 276.0, 180.0, max_dw)
        } else {
            0.0
        };
        let canvas_rect = Rect::from_min_max(avail.min, Pos2::new(avail.max.x - drawer_w, avail.max.y));

        if self.first_fit && canvas_rect.width() > 40.0 && canvas_rect.height() > 40.0 {
            self.fit_view(canvas_rect);
        }

        // Draw & Interact with either 60 FPS Interactive 3D Viewport (or KiCad Raytrace) OR 2D Live Copper Canvas
        if self.view_3d {
            if self.raytrace_overlay {
                let rt_resp = ui.allocate_rect(canvas_rect, Sense::click_and_drag());
                // Dragging or scrolling immediately returns to 60 FPS interactive 3D orbit!
                if rt_resp.dragged()
                    || (rt_resp.hovered() && ui.input(|i| i.smooth_scroll_delta.y.abs() > 0.5))
                {
                    self.raytrace_overlay = false;
                }
                let p = ui.painter_at(canvas_rect);
                p.rect_filled(canvas_rect, CornerRadius::ZERO, Color32::from_rgb(16, 19, 25));
                if let Some(tex) = &self.view_3d_tex {
                    let sz = tex.size_vec2();
                    let scale = ((canvas_rect.width() - 24.0) / sz.x.max(1.0))
                        .min((canvas_rect.height() - 56.0) / sz.y.max(1.0))
                        .max(0.05);
                    let draw_sz = sz * scale;
                    let img_rect = Rect::from_center_size(
                        canvas_rect.center() + Vec2::new(0.0, 12.0),
                        draw_sz,
                    );
                    p.image(
                        tex.id(),
                        img_rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    p.rect_stroke(
                        img_rect,
                        CornerRadius::same(6),
                        Stroke::new(1.0_f32, pal.border),
                        StrokeKind::Outside,
                    );
                } else {
                    p.text(
                        canvas_rect.center(),
                        Align2::CENTER_CENTER,
                        if self.view_3d_loading {
                            "Raytracing KiCad 10 3D STEP board at current camera angle..."
                        } else {
                            "Click 📷 Raytrace to render KiCad 10 STEP snapshot"
                        },
                        FontId::proportional(13.0),
                        pal.dim,
                    );
                }
            } else {
                // 60 FPS Real-Time Interactive 3D PCB Orbit / Pan / Zoom / Click / Live Renode LEDs!
                let live_on = self.live_sim_enabled && self.live_sim.connected;
                let mut net_volts: HashMap<String, f64> = HashMap::new();
                let mut comp_parts: HashMap<String, (String, f32, f64, f64)> = HashMap::new();
                if live_on {
                    for tr in &self.board.tracks {
                        if !net_volts.contains_key(&tr.net) {
                            if let Some(v) = self.pcb_net_live_volts(&tr.net) {
                                net_volts.insert(tr.net.clone(), v);
                            }
                        }
                    }
                    for c in &self.board.components {
                        for pad in &c.pads {
                            if !pad.net.is_empty() && !net_volts.contains_key(&pad.net) {
                                if let Some(v) = self.pcb_net_live_volts(&pad.net) {
                                    net_volts.insert(pad.net.clone(), v);
                                }
                            }
                        }
                        if let Some((pid, st)) = self.pcb_comp_live_part(c) {
                            comp_parts.insert(
                                c.refdes.clone(),
                                (pid.to_string(), st.brightness, st.amps, st.volts),
                            );
                        }
                    }
                }
                let ann_list: Vec<(usize, f32, f32, String, bool)> = self
                    .annotations
                    .iter()
                    .map(|a| (a.id, a.x_mm, a.y_mm, a.note.clone(), a.resolved))
                    .collect();
                let tel = crate::pcb_3d::Live3dTelemetry {
                    live_on,
                    running: self.live_sim.running,
                    solver: &self.live_sim.solver,
                    net_volts: &net_volts,
                    comp_parts: &comp_parts,
                    mesh3d: self.mesh3d.as_ref(),
                    enclosure: self.enclosure3d.as_ref(),
                    annotations: &ann_list,
                };
                let sel_cid = match self.selected {
                    Some(Selection::Component(id)) => Some(id),
                    _ => None,
                };
                let resp3d = ui.allocate_rect(canvas_rect, Sense::click_and_drag());
                let out3d = crate::pcb_3d::interact_and_paint_3d(
                    ui,
                    ui.painter_at(canvas_rect),
                    canvas_rect,
                    &resp3d,
                    &self.board,
                    &mut self.cam_3d,
                    sel_cid,
                    self.show_gnd_pour,
                    &tel,
                    pal,
                );
                if let Some(cid) = out3d.clicked_comp {
                    self.selected = Some(Selection::Component(cid));
                    if let Some(c) = self.board.components.iter().find(|c| c.id == cid) {
                        *ctx.cross_probe_ref = Some(c.refdes.clone());
                        self.last_probed_ref = Some(c.refdes.clone());
                    }
                }
                if let Some(cid) = out3d.shift_clicked_comp {
                    self.selected = Some(Selection::Component(cid));
                    self.pin_selected_entity();
                }
            }

            // Floating 3D interactive camera preset + Enclosure Fit-Check + KiCad Raytrace bar
            let bar_rect = Rect::from_min_size(
                Pos2::new(canvas_rect.min.x + 12.0, canvas_rect.min.y + 10.0),
                Vec2::new((canvas_rect.width() - 24.0).min(720.0), 30.0),
            );
            let mut bar_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(bar_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            egui::Frame::NONE
                .fill(Color32::from_rgba_unmultiplied(15, 18, 25, 232))
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(8, 4))
                .show(&mut bar_ui, |ui| {
                    for (code, lbl) in [
                        ("iso", "Iso"),
                        ("top", "Top"),
                        ("bottom", "Bottom"),
                        ("edge", "Edge"),
                    ] {
                        if ui.small_button(lbl).clicked() {
                            self.raytrace_overlay = false;
                            self.cam_3d.set_preset(code, &self.board);
                        }
                    }
                    if ui.small_button("Reset").clicked() {
                        self.raytrace_overlay = false;
                        self.cam_3d.set_preset("iso", &self.board);
                    }
                    ui.separator();
                    // ECAD/MCAD Enclosure Fit-Check menu
                    let enc_lbl = match &self.enclosure3d {
                        Some(e) if e.pass => "📦 Enc ✓",
                        Some(_) => "📦 Enc ⚠",
                        None => "📦 Enclosure ▾",
                    };
                    ui.menu_button(RichText::new(enc_lbl).size(11.0).color(pal.fg), |ui| {
                        if ui.button("Load .STL / .OBJ / .STEP...").clicked() {
                            if let Some(p) = rfd::FileDialog::new()
                                .add_filter("3D CAD Enclosure", &["stl", "obj", "glb", "step", "stp"])
                                .pick_file()
                            {
                                self.load_enclosure_server(ui.ctx().clone(), p.to_string_lossy().to_string());
                            }
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Snap-Fit Box (15 mm — Clearance Pass)").clicked() {
                            self.generate_enclosure_server(ui.ctx().clone(), 15.0);
                            ui.close_menu();
                        }
                        if ui.button("Low-Profile Box (9.5 mm — Clash Test)").clicked() {
                            self.generate_enclosure_server(ui.ctx().clone(), 9.5);
                            ui.close_menu();
                        }
                        if self.enclosure3d.is_some() {
                            ui.separator();
                            if ui.button("Clear Enclosure").clicked() {
                                self.clear_enclosure_server(ui.ctx().clone());
                                ui.close_menu();
                            }
                        }
                    });
                    if ui
                        .small_button(if self.mesh3d_loading { "◌ STEP..." } else { "↻ STEP" })
                        .on_hover_text("Reload real KiCad 10 .step GLB 3D meshes from :5051")
                        .clicked()
                    {
                        self.fetch_mesh3d(ui.ctx().clone());
                    }
                    ui.separator();
                    let rt_lbl = if self.view_3d_loading {
                        "◌ Raytracing..."
                    } else if self.raytrace_overlay {
                        "🧊 Back to Orbit"
                    } else {
                        "📷 Raytrace"
                    };
                    if ui
                        .small_button(rt_lbl)
                        .on_hover_text("Render photorealistic KiCad 10 STEP raytrace at this exact orbited angle")
                        .clicked()
                    {
                        if self.raytrace_overlay {
                            self.raytrace_overlay = false;
                        } else {
                            let (side, rot) = self.cam_3d.kicad_rotate_arg();
                            self.fetch_3d_render(ui.ctx().clone(), &side, Some(rot));
                        }
                    }
                    if ui.small_button("2D Copper").clicked() {
                        self.view_3d = false;
                        self.raytrace_overlay = false;
                    }
                });
        } else {
            let prev_sel = self.selected;
            let response = ui.allocate_rect(canvas_rect, Sense::click_and_drag());
            self.handle_canvas_input(ui, canvas_rect, &response);
            if self.selected != prev_sel {
                if let Some(Selection::Component(cid)) = self.selected {
                    if let Some(c) = self.board.components.iter().find(|c| c.id == cid) {
                        *ctx.cross_probe_ref = Some(c.refdes.clone());
                        self.last_probed_ref = Some(c.refdes.clone());
                    }
                }
            }
            self.paint_canvas(ui.painter_at(canvas_rect), canvas_rect, pal, response.hover_pos());

            // Backplane-style Multi-Entity Pin-to-Prompt Workbar (floating right above HUD when items pinned)
            if !self.pinned_entities.is_empty() {
                let wb_rect = Rect::from_min_max(
                    Pos2::new(canvas_rect.min.x + 10.0, canvas_rect.max.y - 60.0),
                    Pos2::new(canvas_rect.max.x - 10.0, canvas_rect.max.y - 30.0),
                );
                let mut wb_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(wb_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                let mut remove_idx: Option<usize> = None;
                let mut clear_all = false;
                let mut send_prompt = false;
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(16, 22, 32, 238))
                    .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.55)))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 3))
                    .show(&mut wb_ui, |ui| {
                        ui.label(RichText::new("📌 Workbar:").size(10.5).strong().color(pal.accent));
                        for (idx, ent) in self.pinned_entities.iter().enumerate() {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(format!("{} ×", ent.chip)).size(10.0).color(pal.fg),
                                    )
                                    .fill(pal.surface)
                                    .corner_radius(CornerRadius::same(4)),
                                )
                                .on_hover_text(&ent.detail)
                                .clicked()
                            {
                                remove_idx = Some(idx);
                            }
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(format!("Ask JAC ({}) →", self.pinned_entities.len()))
                                        .size(10.5)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(pal.accent)
                                .corner_radius(CornerRadius::same(4)),
                            )
                            .clicked()
                        {
                            send_prompt = true;
                        }
                        if ui.small_button("Clear").clicked() {
                            clear_all = true;
                        }
                    });
                if let Some(i) = remove_idx {
                    self.pinned_entities.remove(i);
                }
                if send_prompt {
                    ctx.seed_chat = Some(self.build_pinned_prompt());
                    ctx.open_panel = Some(jac_core::types::PanelId::Chat);
                }
                if clear_all {
                    self.pinned_entities.clear();
                }
            }
        }

        // Floating/docked Resizable Right Drawer
        if self.show_drawer && drawer_w > 120.0 {
            let drawer_rect = Rect::from_min_max(Pos2::new(canvas_rect.max.x, avail.min.y), avail.max);
            ui.painter().rect_filled(drawer_rect, CornerRadius::ZERO, pal.chrome);
            let mut child_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(drawer_rect.shrink2(Vec2::new(8.0, 6.0)))
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            let mut drawer_action: Option<(Option<String>, Option<jac_core::types::PanelId>)> = None;
            self.paint_drawer(&mut child_ui, pal, &mut drawer_action);
            if jac_ui::splitter::v_splitter(
                ui,
                "pcb_drawer_split",
                drawer_rect.min.x,
                drawer_rect.y_range(),
                &mut drawer_w,
                276.0,
                180.0,
                max_dw,
                true,
                pal,
            ) {
                jac_ui::splitter::store_split(ui, "pcb_drawer_w", drawer_w);
            }
            if let Some((seed, open_p)) = drawer_action {
                if seed.is_some() {
                    ctx.seed_chat = seed;
                }
                if open_p.is_some() {
                    ctx.open_panel = open_p;
                }
            }
        }
    }

    fn handle_canvas_input(&mut self, ui: &Ui, rect: Rect, resp: &egui::Response) {
        let wants_kb = ui.ctx().wants_keyboard_input();

        // Zoom toward cursor
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.1 {
                let hover = resp.hover_pos().unwrap_or(rect.center());
                let (wx_before, wy_before) = self.screen_to_world(rect, hover);
                let factor = (1.0 + scroll * 0.0025).clamp(0.75, 1.35);
                self.zoom = (self.zoom * factor).clamp(2.0, 60.0);
                let (wx_after, wy_after) = self.screen_to_world(rect, hover);
                self.pan_mm.x += wx_after - wx_before;
                self.pan_mm.y += wy_after - wy_before;
            }
        }

        // Pan on middle or right drag
        if resp.dragged_by(PointerButton::Middle) || resp.dragged_by(PointerButton::Secondary) {
            let d = resp.drag_delta();
            self.pan_mm.x += d.x / self.zoom;
            self.pan_mm.y += d.y / self.zoom;
        }

        // Right-click cancels active route
        if resp.secondary_clicked() && self.route_start.is_some() {
            self.route_start = None;
        }

        // Keyboard shortcuts
        if !wants_kb {
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.route_start = None;
                self.tool = PcbTool::Select;
            }
            if ui.input(|i| i.key_pressed(Key::R)) {
                if let Some(Selection::Component(cid)) = self.selected {
                    if let Some(c) = self.board.components.iter_mut().find(|c| c.id == cid) {
                        c.rot_deg = (c.rot_deg + 90.0) % 360.0;
                        self.local_dirty = true;
                        self.run_drc();
                    }
                }
            }
            if ui.input(|i| i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace)) {
                if let Some(sel) = self.selected.take() {
                    match sel {
                        Selection::Component(id) => self.board.components.retain(|c| c.id != id),
                        Selection::Track(id) => self.board.tracks.retain(|t| t.id != id),
                        Selection::Via(id) => self.board.vias.retain(|v| v.id != id),
                    }
                    self.local_dirty = true;
                    self.run_drc();
                }
            }
            if ui.input(|i| i.key_pressed(Key::V)) {
                if let Some((sx, sy, net)) = self.route_start.clone() {
                    let (vx, vy) = resp
                        .hover_pos()
                        .map(|p| {
                            let (wx, wy) = self.screen_to_world(rect, p);
                            (self.snap(wx), self.snap(wy))
                        })
                        .unwrap_or((sx, sy));
                    if (vx - sx).abs() > 0.05 || (vy - sy).abs() > 0.05 {
                        let id = self.alloc_id();
                        let width = self.active_track_width();
                        self.board.tracks.push(PcbTrack {
                            id,
                            x1: sx,
                            y1: sy,
                            x2: vx,
                            y2: vy,
                            width,
                            layer: self.active_layer,
                            net: net.clone(),
                        });
                    }
                    let vid = self.alloc_id();
                    self.board.vias.push(PcbVia {
                        id: vid,
                        x: vx,
                        y: vy,
                        outer_dia: 0.9,
                        drill_dia: 0.45,
                        net: net.clone(),
                    });
                    self.active_layer = self.active_layer.toggle();
                    self.route_start = Some((vx, vy, net));
                    self.status_msg = format!("Placed via, switched to {}", self.active_layer.label());
                    self.local_dirty = true;
                    self.run_drc();
                } else {
                    self.active_layer = self.active_layer.toggle();
                }
            }
        }

        // Primary pointer interactions
        if let Some(pos) = resp.interact_pointer_pos() {
            let (wx, wy) = self.screen_to_world(rect, pos);

            match self.tool {
                PcbTool::Select => {
                    if resp.drag_started_by(PointerButton::Primary) {
                        if let Some(cid) = self.hit_component(wx, wy) {
                            self.selected = Some(Selection::Component(cid));
                            if let Some(c) = self.board.components.iter().find(|c| c.id == cid) {
                                self.dragging_comp = Some((cid, Vec2::new(wx - c.x, wy - c.y)));
                            }
                        }
                    } else if resp.dragged_by(PointerButton::Primary) {
                        if let Some((cid, offset)) = self.dragging_comp {
                            let nx = self.snap(wx - offset.x);
                            let ny = self.snap(wy - offset.y);
                            if let Some(c) = self.board.components.iter_mut().find(|c| c.id == cid) {
                                c.x = nx;
                                c.y = ny;
                            }
                        }
                    } else if resp.drag_stopped_by(PointerButton::Primary) {
                        if let Some((cid, _)) = self.dragging_comp.take() {
                            self.local_dirty = true;
                            if self.shove_enabled {
                                if let Some(c) = self.board.components.iter().find(|c| c.id == cid) {
                                    let r = c.refdes.clone();
                                    let (cx, cy) = (c.x, c.y);
                                    self.shove_move_server(ui.ctx().clone(), r, cx, cy);
                                }
                            }
                            self.run_drc();
                        }
                    } else if resp.clicked_by(PointerButton::Primary) {
                        if let Some(cid) = self.hit_component(wx, wy) {
                            self.selected = Some(Selection::Component(cid));
                        } else if let Some(vid) = self.hit_via(wx, wy) {
                            self.selected = Some(Selection::Via(vid));
                        } else if let Some(tid) = self.hit_track(wx, wy) {
                            self.selected = Some(Selection::Track(tid));
                        } else {
                            self.selected = None;
                        }
                        if ui.input(|i| i.modifiers.shift) && self.selected.is_some() {
                            self.pin_selected_entity();
                        }
                    }
                }
                PcbTool::Route => {
                    if resp.clicked_by(PointerButton::Primary) {
                        let (tx, ty, hit_net) = self.snap_to_pad_or_grid(wx, wy);
                        if let Some((sx, sy, net)) = self.route_start.clone() {
                            if (tx - sx).abs() > 0.05 || (ty - sy).abs() > 0.05 {
                                let (mx, my) = route_45_elbow(sx, sy, tx, ty);
                                let width = self.active_track_width();
                                if (mx - sx).abs() > 0.02 || (my - sy).abs() > 0.02 {
                                    let id = self.alloc_id();
                                    self.board.tracks.push(PcbTrack {
                                        id,
                                        x1: sx,
                                        y1: sy,
                                        x2: mx,
                                        y2: my,
                                        width,
                                        layer: self.active_layer,
                                        net: net.clone(),
                                    });
                                }
                                if (tx - mx).abs() > 0.02 || (ty - my).abs() > 0.02 {
                                    let id = self.alloc_id();
                                    self.board.tracks.push(PcbTrack {
                                        id,
                                        x1: mx,
                                        y1: my,
                                        x2: tx,
                                        y2: ty,
                                        width,
                                        layer: self.active_layer,
                                        net: net.clone(),
                                    });
                                }
                                self.local_dirty = true;
                                self.run_drc();
                            }
                            if hit_net.is_some() {
                                self.route_start = None;
                            } else {
                                self.route_start = Some((tx, ty, net));
                            }
                        } else {
                            let net = hit_net.unwrap_or_else(|| self.active_net.clone());
                            self.active_net = net.clone();
                            self.route_start = Some((tx, ty, net));
                        }
                    }
                }
                PcbTool::Via => {
                    if resp.clicked_by(PointerButton::Primary) {
                        let vid = self.alloc_id();
                        self.board.vias.push(PcbVia {
                            id: vid,
                            x: self.snap(wx),
                            y: self.snap(wy),
                            outer_dia: 0.9,
                            drill_dia: 0.45,
                            net: self.active_net.clone(),
                        });
                        self.selected = Some(Selection::Via(vid));
                        self.local_dirty = true;
                        self.run_drc();
                    }
                }
                PcbTool::Annotate => {
                    if resp.clicked_by(PointerButton::Primary) {
                        let pid = self.next_pin_id;
                        self.next_pin_id += 1;
                        let near = self
                            .hit_component(wx, wy)
                            .and_then(|cid| self.board.components.iter().find(|c| c.id == cid))
                            .map(|c| format!("Review {} ({})", c.refdes, c.value))
                            .unwrap_or_else(|| format!("Review area ({wx:.1}, {wy:.1})mm"));
                        self.annotations.push(ReviewPin {
                            id: pid,
                            x_mm: wx,
                            y_mm: wy,
                            note: near,
                            resolved: false,
                        });
                        self.show_drawer = true;
                        self.drawer_tab = 3;
                        self.status_msg = format!("Dropped review pin #{pid} at ({wx:.1}, {wy:.1})mm");
                    }
                }
            }
        }
    }

    fn snap_to_pad_or_grid(&self, wx: f32, wy: f32) -> (f32, f32, Option<String>) {
        let mut best: Option<(f32, f32, f32, String)> = None;
        for c in &self.board.components {
            for p in &c.pads {
                let (px, py) = c.pad_world_pos(p);
                let d = ((px - wx).powi(2) + (py - wy).powi(2)).sqrt();
                if d < 1.25 && best.as_ref().map_or(true, |b| d < b.0) {
                    best = Some((d, px, py, p.net.clone()));
                }
            }
        }
        if let Some((_, px, py, net)) = best {
            (px, py, Some(net))
        } else {
            (self.snap(wx), self.snap(wy), None)
        }
    }

    fn hit_component(&self, wx: f32, wy: f32) -> Option<u32> {
        for c in self.board.components.iter().rev() {
            let (bw, bh) = c.world_body_size();
            if (wx - c.x).abs() <= bw * 0.5 + 1.2 && (wy - c.y).abs() <= bh * 0.5 + 1.2 {
                return Some(c.id);
            }
        }
        None
    }

    fn hit_via(&self, wx: f32, wy: f32) -> Option<u32> {
        for v in self.board.vias.iter().rev() {
            if ((wx - v.x).powi(2) + (wy - v.y).powi(2)).sqrt() <= v.outer_dia.max(0.9) {
                return Some(v.id);
            }
        }
        None
    }

    fn hit_track(&self, wx: f32, wy: f32) -> Option<u32> {
        for t in self.board.tracks.iter().rev() {
            if point_to_seg_dist(wx, wy, t.x1, t.y1, t.x2, t.y2) <= t.width.max(0.5) + 0.45 {
                return Some(t.id);
            }
        }
        None
    }

    fn paint_canvas(&self, p: Painter, rect: Rect, pal: &jac_ui::theme::JacPalette, hover_pos: Option<Pos2>) {
        let canvas_bg = Color32::from_rgb(10, 12, 16);
        p.rect_filled(rect, CornerRadius::ZERO, canvas_bg);

        // Determine hovered net & hovered component for live CAD net highlighting
        let mut hovered_net: Option<String> = None;
        let mut hovered_comp: Option<u32> = None;
        let mut cursor_mm: Option<(f32, f32)> = None;
        if let Some(hp) = hover_pos {
            if rect.contains(hp) {
                let (wx, wy) = self.screen_to_world(rect, hp);
                cursor_mm = Some((wx, wy));
                'hpad: for c in &self.board.components {
                    for pad in &c.pads {
                        let (px, py) = c.pad_world_pos(pad);
                        let d = ((wx - px).powi(2) + (wy - py).powi(2)).sqrt();
                        if d <= pad.w.max(pad.h).max(0.75) * 0.72 {
                            if !pad.net.is_empty() {
                                hovered_net = Some(pad.net.clone());
                            }
                            hovered_comp = Some(c.id);
                            break 'hpad;
                        }
                    }
                }
                if hovered_net.is_none() {
                    if let Some(tid) = self.hit_track(wx, wy) {
                        if let Some(tr) = self.board.tracks.iter().find(|t| t.id == tid) {
                            if !tr.net.is_empty() {
                                hovered_net = Some(tr.net.clone());
                            }
                        }
                    }
                }
                if hovered_comp.is_none() {
                    hovered_comp = self.hit_component(wx, wy);
                }
            }
        }
        // Also highlight selected track/via net
        let active_hl_net: Option<&str> = hovered_net.as_deref().or_else(|| match self.selected {
            Some(Selection::Track(tid)) => self
                .board
                .tracks
                .iter()
                .find(|t| t.id == tid && !t.net.is_empty())
                .map(|t| t.net.as_str()),
            Some(Selection::Via(vid)) => self
                .board
                .vias
                .iter()
                .find(|v| v.id == vid && !v.net.is_empty())
                .map(|v| v.net.as_str()),
            _ => None,
        });

        // Clean modern EDA dot grid (Altium / Flux.ai style — zero noisy wireframe mesh!)
        let mut step_mm = self.grid_mm;
        while step_mm * self.zoom < 18.0 {
            step_mm *= 2.0;
        }
        let (x0, y0) = self.screen_to_world(rect, rect.min);
        let (x1, y1) = self.screen_to_world(rect, rect.max);
        let gx_start = (x0 / step_mm).floor() as i32;
        let gx_end = (x1 / step_mm).ceil() as i32;
        let gy_start = (y0 / step_mm).floor() as i32;
        let gy_end = (y1 / step_mm).ceil() as i32;

        let dot_minor = Color32::from_rgba_unmultiplied(130, 150, 180, 42);
        let dot_major = Color32::from_rgba_unmultiplied(165, 190, 225, 92);
        if (gx_end - gx_start).abs() <= 140 && (gy_end - gy_start).abs() <= 100 {
            for gx in gx_start..=gx_end {
                let sx = self.world_to_screen(rect, gx as f32 * step_mm, 0.0).x;
                let mx = gx % 5 == 0;
                for gy in gy_start..=gy_end {
                    let sy = self.world_to_screen(rect, 0.0, gy as f32 * step_mm).y;
                    let major = mx && (gy % 5 == 0);
                    p.circle_filled(Pos2::new(sx, sy), if major { 1.35 } else { 0.85 }, if major { dot_major } else { dot_minor });
                }
            }
        }

        // Subtle origin crosshair at (0, 0)
        let orig = self.world_to_screen(rect, 0.0, 0.0);
        if rect.contains(orig) {
            let oc = Color32::from_rgba_unmultiplied(110, 195, 255, 95);
            p.line_segment([orig - Vec2::new(10.0, 0.0), orig + Vec2::new(10.0, 0.0)], Stroke::new(1.0_f32, oc));
            p.line_segment([orig - Vec2::new(0.0, 10.0), orig + Vec2::new(0.0, 10.0)], Stroke::new(1.0_f32, oc));
        }

        // Board substrate with realistic multi-layer drop shadow, R2.5mm KiCad rounded corners & selectable matte soldermask
        let bmin = self.world_to_screen(rect, 0.0, 0.0);
        let bmax = self.world_to_screen(rect, self.board.width_mm, self.board.height_mm);
        let brect = Rect::from_min_max(bmin, bmax);
        let board_cr = ((2.5 * self.zoom).clamp(5.0, 24.0)) as u8;

        for (expand, off_y, alpha) in [(16.0_f32, 10.0_f32, 24u8), (9.0, 6.0, 42), (4.0, 3.0, 64)] {
            p.rect_filled(
                brect.expand(expand).translate(Vec2::new(0.0, off_y)),
                CornerRadius::same(board_cr.saturating_add(3)),
                Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
            );
        }

        let (substrate, pour_fill, pour_edge, edge_col) = match self.mask_theme {
            1 => (
                Color32::from_rgb(12, 36, 26),                              // Deep Emerald
                Color32::from_rgba_unmultiplied(36, 118, 84, 72),
                Color32::from_rgba_unmultiplied(84, 198, 146, 128),
                Color32::from_rgb(208, 182, 102),
            ),
            2 => (
                Color32::from_rgb(13, 24, 48),                              // Midnight Blue
                Color32::from_rgba_unmultiplied(48, 106, 196, 68),
                Color32::from_rgba_unmultiplied(108, 170, 250, 124),
                Color32::from_rgb(204, 184, 116),
            ),
            3 => (
                Color32::from_rgb(13, 19, 31),                              // KiCad Crimson Pour (@robbederks)
                Color32::from_rgba_unmultiplied(178, 42, 48, 86),
                Color32::from_rgba_unmultiplied(230, 82, 88, 155),
                Color32::from_rgb(192, 174, 108),
            ),
            4 => (
                Color32::from_rgb(19, 22, 27),                              // Matte Obsidian
                Color32::from_rgba_unmultiplied(64, 96, 148, 48),
                Color32::from_rgba_unmultiplied(96, 150, 224, 98),
                Color32::from_rgb(198, 172, 92),
            ),
            _ => (
                Color32::from_rgb(12, 20, 34),                              // Editorial Blueprint (@0x50484244 PHBD)
                Color32::from_rgba_unmultiplied(34, 74, 112, 58),
                Color32::from_rgba_unmultiplied(78, 152, 208, 118),
                Color32::from_rgb(214, 178, 96),
            ),
        };
        let pour_spoke_col = Color32::from_rgba_unmultiplied(
            pour_edge.r(),
            pour_edge.g(),
            pour_edge.b(),
            175,
        );
        let drill_bore_col = if self.mask_theme == 3 {
            Color32::from_rgb(38, 196, 214)
        } else {
            Color32::from_rgb(9, 13, 22)
        };
        let clr_px = (0.24 * self.zoom).clamp(2.2, 5.5);
        p.rect_filled(brect, CornerRadius::same(board_cr), substrate);
        // Subtle top-left specular bevel on board laminate
        p.rect_stroke(
            brect.shrink(1.0),
            CornerRadius::same(board_cr.saturating_sub(1)),
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 16)),
            StrokeKind::Inside,
        );

        // Native filled copper pour zones (B.Cu / In1.Cu / In2.Cu / F.Cu SW & split planes) + RF antenna keepouts
        if self.show_gnd_pour {
            let pour_rect = brect.shrink((0.9 * self.zoom).min(11.0));
            if !self.board.zones.is_empty() {
                // Draw at most one rich pour backdrop so dual F.Cu+B.Cu pours stay crisp with clean moats
                let z = self
                    .board
                    .zones
                    .iter()
                    .find(|z| z.layer == self.active_layer)
                    .unwrap_or(&self.board.zones[0]);
                if z.poly.len() >= 3 {
                    let pts: Vec<Pos2> = z.poly.iter().map(|pt| self.world_to_screen(rect, pt[0], pt[1])).collect();
                    p.add(egui::Shape::convex_polygon(pts, pour_fill, Stroke::new(1.0_f32, pour_edge)));
                } else {
                    p.rect_filled(pour_rect, CornerRadius::same(4), pour_fill);
                    p.rect_stroke(pour_rect, CornerRadius::same(4), Stroke::new(0.9_f32, pour_edge), StrokeKind::Inside);
                }
            } else {
                p.rect_filled(pour_rect, CornerRadius::same(4), pour_fill);
                p.rect_stroke(pour_rect, CornerRadius::same(4), Stroke::new(0.9_f32, pour_edge), StrokeKind::Inside);
            }
            for ko in &self.board.keepouts {
                let kmin = self.world_to_screen(rect, ko.x1, ko.y1);
                let kmax = self.world_to_screen(rect, ko.x2, ko.y2);
                let krect = Rect::from_min_max(kmin, kmax).intersect(pour_rect);
                if krect.width() > 2.0 && krect.height() > 2.0 {
                    p.rect_filled(krect, CornerRadius::same(2), substrate);
                    p.rect_stroke(
                        krect,
                        CornerRadius::same(2),
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(235, 145, 70, 145)),
                        StrokeKind::Inside,
                    );
                    if krect.width() > 75.0 && krect.height() > 16.0 {
                        let lbl = if ko.label.is_empty() { "RF KEEPOUT" } else { &ko.label };
                        p.text(
                            Pos2::new(krect.min.x + 6.0, krect.min.y + 4.0),
                            Align2::LEFT_TOP,
                            lbl,
                            FontId::proportional(9.5),
                            Color32::from_rgba_unmultiplied(245, 170, 96, 190),
                        );
                    }
                }
            }
        }

        // Crisp FR4 Edge.Cuts gold-bevel outline + subtle board dimension callouts
        p.rect_stroke(brect, CornerRadius::same(board_cr), Stroke::new(1.5_f32, edge_col), StrokeKind::Outside);
        if brect.width() > 140.0 {
            let dim_col = Color32::from_rgba_unmultiplied(150, 165, 186, 150);
            p.text(
                Pos2::new(brect.center().x, brect.min.y - 11.0),
                Align2::CENTER_CENTER,
                format!("{:.1} mm", self.board.width_mm),
                FontId::monospace(9.5),
                dim_col,
            );
            p.text(
                Pos2::new(brect.max.x + 26.0, brect.center().y),
                Align2::CENTER_CENTER,
                format!("{:.1} mm", self.board.height_mm),
                FontId::monospace(9.5),
                dim_col,
            );
        }

        // Render all 4 stackup layers with inactive layers first (dimmed in High-Contrast mode) and active layer on top!
        let live_on = self.live_sim_enabled && self.live_sim.connected;
        let mut layer_order: Vec<CopperLayer> = [CopperLayer::Back, CopperLayer::In2, CopperLayer::In1, CopperLayer::Front]
            .into_iter()
            .filter(|&l| l != self.active_layer)
            .collect();
        layer_order.push(self.active_layer);
        // Carve crisp dark copper-pour clearance moats around all non-GND tracks BEFORE drawing copper traces!
        if self.show_gnd_pour {
            for tr in &self.board.tracks {
                if tr.net.eq_ignore_ascii_case("GND") {
                    continue;
                }
                if tr.layer != self.active_layer && self.mask_theme == 3 {
                    continue;
                }
                let a = self.world_to_screen(rect, tr.x1, tr.y1);
                let b = self.world_to_screen(rect, tr.x2, tr.y2);
                let w = (tr.width * self.zoom).max(2.0) + clr_px * 2.0;
                p.line_segment([a, b], Stroke::new(w, substrate));
                p.circle_filled(a, w * 0.5, substrate);
                p.circle_filled(b, w * 0.5, substrate);
            }
        }

        // Precompute via positions for smooth copper teardrops where tracks join vias
        let via_screen_pts: Vec<(Pos2, f32, CopperLayer)> = self
            .board
            .vias
            .iter()
            .map(|v| {
                (
                    self.world_to_screen(rect, v.x, v.y),
                    (v.outer_dia * 0.5 * self.zoom).max(3.6),
                    self.active_layer,
                )
            })
            .collect();

        for layer in layer_order {
            let is_active_layer = layer == self.active_layer;
            for tr in &self.board.tracks {
                if tr.layer != layer {
                    continue;
                }
                let a = self.world_to_screen(rect, tr.x1, tr.y1);
                let b = self.world_to_screen(rect, tr.x2, tr.y2);
                let w = (tr.width * self.zoom).max(2.0);
                let is_sel = self.selected == Some(Selection::Track(tr.id));
                let is_net_hl = active_hl_net.is_some_and(|n| !tr.net.is_empty() && n == tr.net);
                let live_v = if live_on { self.pcb_net_live_volts(&tr.net) } else { None };
                let mut col = if is_sel {
                    Color32::from_rgb(255, 224, 102)
                } else if let Some(v) = live_v {
                    live_voltage_color(v, &tr.net, tr.layer)
                } else {
                    tr.layer.themed_color(self.mask_theme)
                };
                if self.high_contrast_layer && !is_active_layer && !is_sel && !is_net_hl {
                    col = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 125);
                }
                if is_active_layer && !self.show_gnd_pour {
                    p.line_segment(
                        [a, b],
                        Stroke::new(w + 2.4, Color32::from_rgba_unmultiplied(substrate.r(), substrate.g(), substrate.b(), 175)),
                    );
                }
                if is_net_hl && !is_sel {
                    let glow = Color32::from_rgba_unmultiplied(255, 214, 102, 85);
                    p.line_segment([a, b], Stroke::new(w + 5.0, glow));
                    p.circle_filled(a, (w + 5.0) * 0.5, glow);
                    p.circle_filled(b, (w + 5.0) * 0.5, glow);
                } else if let Some(v) = live_v {
                    if v >= 0.35 && !is_sel {
                        let glow_col = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 62);
                        p.line_segment([a, b], Stroke::new(w + 4.5, glow_col));
                    }
                }
                p.line_segment([a, b], Stroke::new(w, col));
                p.circle_filled(a, w * 0.5, col);
                p.circle_filled(b, w * 0.5, col);
                // Smooth tapered teardrop fillets where tracks enter vias!
                let seg_vec = b - a;
                let seg_len = seg_vec.length();
                if seg_len > 5.0 {
                    let dir = seg_vec / seg_len;
                    let nrm = Vec2::new(-dir.y, dir.x);
                    for &(vp, vr, _) in &via_screen_pts {
                        if vp.distance(a) < 1.8 && vr > w * 0.55 {
                            let neck = a + dir * (vr * 1.55).min(seg_len * 0.45);
                            p.add(egui::Shape::convex_polygon(
                                vec![a + nrm * (vr * 0.88), neck, a - nrm * (vr * 0.88)],
                                col,
                                Stroke::NONE,
                            ));
                        } else if vp.distance(b) < 1.8 && vr > w * 0.55 {
                            let neck = b - dir * (vr * 1.55).min(seg_len * 0.45);
                            p.add(egui::Shape::convex_polygon(
                                vec![b + nrm * (vr * 0.88), b - nrm * (vr * 0.88), neck],
                                col,
                                Stroke::NONE,
                            ));
                        }
                    }
                }
                // Subtle center copper specular highlight on zoomed traces
                if w >= 4.0 && (is_active_layer || is_net_hl || is_sel) {
                    p.line_segment([a, b], Stroke::new((w * 0.24).max(1.0), Color32::from_rgba_unmultiplied(255, 255, 255, 42)));
                }
            }
        }

        // Vias (hollowed dark/cyan microvia bore + ENIG annular ring + real copper-pour clearance moat)
        for via in &self.board.vias {
            let pos = self.world_to_screen(rect, via.x, via.y);
            let outer = (via.outer_dia * 0.5 * self.zoom).max(3.6);
            let inner = (via.drill_dia * 0.5 * self.zoom).max(1.8);
            let is_sel = self.selected == Some(Selection::Via(via.id));
            let is_net_hl = active_hl_net.is_some_and(|n| !via.net.is_empty() && n == via.net);
            if self.show_gnd_pour && !via.net.eq_ignore_ascii_case("GND") {
                p.circle_filled(pos, outer + clr_px, substrate);
            }
            if is_net_hl {
                p.circle_filled(pos, outer + 3.5, Color32::from_rgba_unmultiplied(255, 214, 102, 95));
            }
            let ring_col = if is_sel { Color32::WHITE } else { Color32::from_rgb(224, 188, 104) };
            p.circle_filled(pos, outer, ring_col);
            p.circle_stroke(pos, outer, Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(255, 240, 190, 105)));
            p.circle_filled(pos, inner, drill_bore_col);
        }

        // Components: realistic footprint-aware silhouettes + ENIG beveled pads + calm silkscreen!
        for comp in &self.board.components {
            let is_sel = self.selected == Some(Selection::Component(comp.id));
            let is_hov = hovered_comp == Some(comp.id);
            let center = self.world_to_screen(rect, comp.x, comp.y);
            let (bw, bh) = comp.world_body_size();
            let body_rect = Rect::from_center_size(center, Vec2::new((bw * self.zoom).max(8.0), (bh * self.zoom).max(6.0)));

            // Courtyard ONLY visible when selected or hovered (eliminates canvas wireframe clutter)
            if is_sel || is_hov {
                let cy_rect = body_rect.expand(4.5);
                p.rect_stroke(
                    cy_rect,
                    CornerRadius::same(3),
                    Stroke::new(
                        if is_sel { 1.5_f32 } else { 1.0_f32 },
                        if is_sel { pal.amber } else { Color32::from_rgba_unmultiplied(180, 210, 245, 110) },
                    ),
                    StrokeKind::Outside,
                );
            }

            // Classify footprint family from refdes / footprint / value for realistic 2D EDA package rendering
            let ref_u = comp.refdes.to_ascii_uppercase();
            let fp_u = comp.footprint.to_ascii_uppercase();
            let val_u = comp.value.to_ascii_uppercase();
            let is_mhole = fp_u.contains("MOUNTINGHOLE") || (ref_u.starts_with('H') && !fp_u.contains("HDR") && !fp_u.contains("PINHEADER"));
            let is_buzzer = ref_u.starts_with("BZ") || fp_u.contains("BUZZER") || val_u.contains("BUZZER") || val_u.contains("PIEZO");
            let is_ic = !is_buzzer && !is_mhole && (ref_u.starts_with('U') || fp_u.contains("QFP") || fp_u.contains("QFN") || fp_u.contains("SOIC") || fp_u.contains("SOT") || comp.pads.len() >= 6);
            let is_usb = fp_u.contains("USB") || val_u.contains("USB");
            let is_res = ref_u.starts_with('R') && !is_ic;
            let is_cap = ref_u.starts_with('C') && !is_ic;
            let is_sw = ref_u.starts_with("SW") || fp_u.contains("SW") || val_u.contains("BTN") || val_u.contains("TACT");
            let is_hdr = !is_mhole && ((ref_u.starts_with('J') || fp_u.contains("HDR") || fp_u.contains("PINHEADER")) && !is_usb);

            // Corner ENIG Mounting Ring (`H1..H4`, PHBD / commercial dev-board look!)
            if is_mhole {
                let drill_mm = comp.pads.first().map(|pd| pd.drill.max(2.2)).unwrap_or(2.2);
                let r_in = (drill_mm * 0.5 * self.zoom).max(4.0);
                let r_out = r_in * 1.65;
                if self.show_gnd_pour {
                    p.circle_filled(center, r_out + clr_px, substrate);
                }
                p.circle_filled(center, r_out, Color32::from_rgb(218, 182, 96));
                p.circle_stroke(center, r_out, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 244, 198, 125)));
                p.circle_filled(center, r_in, drill_bore_col);
                continue;
            }

            // Pads first for SMD ICs/passives so package body sits naturally over inner pad edge
            for pad in &comp.pads {
                let (px, py) = comp.pad_world_pos(pad);
                let (pw, ph) = comp.pad_world_size(pad);
                let ps = self.world_to_screen(rect, px, py);
                let pad_rect = Rect::from_center_size(ps, Vec2::new((pw * self.zoom).max(4.0), (ph * self.zoom).max(4.0)));
                let pad_live_v = if live_on { self.pcb_net_live_volts(&pad.net) } else { None };
                let pad_hl = active_hl_net.is_some_and(|n| !pad.net.is_empty() && n == pad.net);
                let is_gnd_pad = pad.net.eq_ignore_ascii_case("GND");

                if pad_hl {
                    p.rect_filled(pad_rect.expand(2.5), CornerRadius::same(3), Color32::from_rgba_unmultiplied(255, 214, 102, 105));
                }

                match pad.kind {
                    PadKind::Smd => {
                        // Real copper-pour clearance moat + 4-spoke '+' thermal reliefs on GND SMD pads!
                        if self.show_gnd_pour && comp.layer == self.active_layer {
                            let moat = pad_rect.expand(clr_px);
                            p.rect_filled(moat, CornerRadius::same(3), substrate);
                            if is_gnd_pad {
                                let spoke_w = (0.24 * self.zoom).clamp(1.6, 3.4);
                                p.line_segment(
                                    [Pos2::new(moat.min.x - 1.0, ps.y), Pos2::new(moat.max.x + 1.0, ps.y)],
                                    Stroke::new(spoke_w, pour_spoke_col),
                                );
                                p.line_segment(
                                    [Pos2::new(ps.x, moat.min.y - 1.0), Pos2::new(ps.x, moat.max.y + 1.0)],
                                    Stroke::new(spoke_w, pour_spoke_col),
                                );
                            }
                        }
                        let pad_col = if let Some(v) = pad_live_v {
                            if v >= 0.35 {
                                live_voltage_color(v, &pad.net, comp.layer)
                            } else {
                                Color32::from_rgb(132, 146, 164)
                            }
                        } else if self.mask_theme == 3 && comp.layer == CopperLayer::Front {
                            Color32::from_rgb(224, 68, 72)
                        } else if comp.layer == CopperLayer::Front {
                            Color32::from_rgb(218, 174, 78) // Warm ENIG gold
                        } else {
                            Color32::from_rgb(98, 162, 248)
                        };
                        p.rect_filled(pad_rect, CornerRadius::same(2), pad_col);
                        // Metallic ENIG bevel sheen
                        p.rect_stroke(
                            pad_rect.shrink(0.5),
                            CornerRadius::same(2),
                            Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(255, 244, 200, 95)),
                            StrokeKind::Inside,
                        );
                    }
                    PadKind::Tht => {
                        let r = (pw.max(ph) * 0.5 * self.zoom).max(4.5);
                        if self.show_gnd_pour {
                            p.circle_filled(ps, r + clr_px, substrate);
                            if is_gnd_pad {
                                let spoke_w = (0.26 * self.zoom).clamp(1.8, 3.6);
                                let ext = r + clr_px + 1.2;
                                p.line_segment([Pos2::new(ps.x - ext, ps.y), Pos2::new(ps.x + ext, ps.y)], Stroke::new(spoke_w, pour_spoke_col));
                                p.line_segment([Pos2::new(ps.x, ps.y - ext), Pos2::new(ps.x, ps.y + ext)], Stroke::new(spoke_w, pour_spoke_col));
                            }
                        }
                        let tht_col = if let Some(v) = pad_live_v {
                            if v >= 0.35 {
                                live_voltage_color(v, &pad.net, CopperLayer::Front)
                            } else {
                                Color32::from_rgb(138, 154, 174)
                            }
                        } else {
                            Color32::from_rgb(224, 182, 84)
                        };
                        p.circle_filled(ps, r, tht_col);
                        p.circle_stroke(ps, r, Stroke::new(0.9_f32, Color32::from_rgba_unmultiplied(255, 242, 198, 110)));
                        p.circle_filled(ps, (pad.drill * 0.5 * self.zoom).max(2.0), drill_bore_col);
                    }
                }
                // Only draw pad net text if it genuinely fits inside the pad (no more bleeding overlap!)
                if pad_rect.width() >= 24.0 && pad_rect.height() >= 11.0 && !pad.net.is_empty() {
                    let short_net: String = pad.net.chars().take((pad_rect.width() / 5.6) as usize).collect();
                    p.text(
                        ps,
                        Align2::CENTER_CENTER,
                        short_net,
                        FontId::monospace(8.5),
                        Color32::from_rgb(18, 20, 24),
                    );
                }
            }

            // Realistic Component Body Silhouette
            if is_buzzer {
                let bz_r = (6.0 * self.zoom).max(body_rect.width().max(body_rect.height()) * 0.52);
                p.circle_filled(center + Vec2::new(1.4, 2.0), bz_r, Color32::from_rgba_unmultiplied(0, 0, 0, 85));
                p.circle_filled(center, bz_r, Color32::from_rgb(26, 29, 36));
                p.circle_stroke(center, bz_r, Stroke::new(1.3_f32, Color32::from_rgb(98, 108, 126)));
                p.circle_stroke(center, bz_r * 0.82, Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 26)));
                p.circle_filled(center, bz_r * 0.24, Color32::from_rgb(186, 162, 98));
                p.circle_filled(center, bz_r * 0.14, Color32::from_rgb(12, 14, 18));
            } else {
                p.rect_filled(
                    body_rect.translate(Vec2::new(1.2, 1.8)),
                    CornerRadius::same(3),
                    Color32::from_rgba_unmultiplied(0, 0, 0, 75),
                );
            }
            if is_buzzer {
                // Already painted cylindrical acoustic housing above
            } else if is_usb {
                // Brushed metallic USB shield shell
                p.rect_filled(body_rect, CornerRadius::same(3), Color32::from_rgb(154, 162, 174));
                p.rect_filled(
                    body_rect.shrink2(Vec2::new(body_rect.width() * 0.12, body_rect.height() * 0.14)),
                    CornerRadius::same(2),
                    Color32::from_rgb(122, 130, 142),
                );
                p.rect_stroke(body_rect, CornerRadius::same(3), Stroke::new(1.1_f32, Color32::from_rgb(212, 220, 232)), StrokeKind::Inside);
            } else if is_ic {
                // Matte dark-epoxy IC package with crisp bevel & subtle silkscreen corners
                p.rect_filled(body_rect, CornerRadius::same(3), Color32::from_rgb(28, 31, 38));
                p.rect_stroke(body_rect, CornerRadius::same(3), Stroke::new(1.1_f32, Color32::from_rgb(76, 84, 98)), StrokeKind::Inside);
                p.rect_stroke(
                    body_rect.shrink(2.2),
                    CornerRadius::same(2),
                    Stroke::new(0.7_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 22)),
                    StrokeKind::Inside,
                );
            } else if is_res {
                // Realistic 0805/0603 resistor: silver tin end caps + dark ceramic center
                let horiz = body_rect.width() >= body_rect.height();
                p.rect_filled(body_rect, CornerRadius::same(2), Color32::from_rgb(188, 194, 204));
                let inner = if horiz {
                    body_rect.shrink2(Vec2::new(body_rect.width() * 0.22, 0.5))
                } else {
                    body_rect.shrink2(Vec2::new(0.5, body_rect.height() * 0.22))
                };
                p.rect_filled(inner, CornerRadius::same(1), Color32::from_rgb(32, 36, 44));
                p.rect_stroke(body_rect, CornerRadius::same(2), Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(230, 236, 245, 90)), StrokeKind::Inside);
            } else if is_cap {
                // Realistic MLCC ceramic capacitor: silver end caps + warm tan dielectric center
                let horiz = body_rect.width() >= body_rect.height();
                p.rect_filled(body_rect, CornerRadius::same(2), Color32::from_rgb(188, 194, 204));
                let inner = if horiz {
                    body_rect.shrink2(Vec2::new(body_rect.width() * 0.22, 0.5))
                } else {
                    body_rect.shrink2(Vec2::new(0.5, body_rect.height() * 0.22))
                };
                p.rect_filled(inner, CornerRadius::same(1), Color32::from_rgb(156, 118, 72));
                p.rect_stroke(body_rect, CornerRadius::same(2), Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(238, 218, 185, 85)), StrokeKind::Inside);
            } else if is_sw {
                // Tactile switch: metallic bezel + circular plunger
                p.rect_filled(body_rect, CornerRadius::same(3), Color32::from_rgb(162, 168, 178));
                p.rect_filled(body_rect.shrink(2.0), CornerRadius::same(2), Color32::from_rgb(44, 48, 56));
                let pr = (body_rect.width().min(body_rect.height()) * 0.30).max(3.0);
                p.circle_filled(center, pr, Color32::from_rgb(26, 29, 35));
                p.circle_stroke(center, pr, Stroke::new(1.0_f32, Color32::from_rgb(120, 128, 142)));
            } else if is_hdr {
                // Dark shrouded pin header housing
                p.rect_filled(body_rect, CornerRadius::same(2), Color32::from_rgba_unmultiplied(26, 30, 38, 220));
                p.rect_stroke(body_rect, CornerRadius::same(2), Stroke::new(1.1_f32, Color32::from_rgb(182, 190, 204)), StrokeKind::Inside);
            } else {
                p.rect_filled(body_rect, CornerRadius::same(2), Color32::from_rgba_unmultiplied(30, 34, 44, 225));
                p.rect_stroke(body_rect, CornerRadius::same(2), Stroke::new(1.0_f32, Color32::from_rgb(176, 188, 204)), StrokeKind::Inside);
            }

            // Pin 1 dimple / dot on ICs & polarized parts
            if is_ic || is_hdr {
                if let Some(p1) = comp.pads.first() {
                    let (px, py) = comp.pad_world_pos(p1);
                    let p1s = self.world_to_screen(rect, px, py);
                    let dir = (center - p1s).normalized();
                    p.circle_filled(p1s + dir * (self.zoom * 1.05).min(11.0), 2.3, Color32::from_rgb(245, 210, 96));
                }
            }

            // Phase 2: Live SMD LED glow & current badge directly on the KiCad PCB footprint!
            let ref_meta = self.board.sim_link.as_ref().and_then(|l| l.ref_meta.get(&comp.refdes));
            let is_led = ref_meta.is_some_and(|m| m.kind == "led")
                || comp.value.to_ascii_uppercase().starts_with("LED");
            if is_led {
                let col_name = ref_meta
                    .and_then(|m| m.color.as_deref())
                    .unwrap_or(if comp.value.to_ascii_uppercase().contains("RED") {
                        "red"
                    } else if comp.value.to_ascii_uppercase().contains("BLUE") {
                        "blue"
                    } else if comp.value.to_ascii_uppercase().contains("AMBER")
                        || comp.value.to_ascii_uppercase().contains("YELLOW")
                    {
                        "amber"
                    } else {
                        "green"
                    });
                let base = led_base_color(col_name);
                let live_part = self.pcb_comp_live_part(comp).map(|(_, st)| st);
                let bright = live_part.map(|s| s.brightness.clamp(0.0, 1.0)).unwrap_or(0.0);
                let lr = (self.zoom * 0.72).clamp(4.5, 13.0);
                if live_on && bright > 0.02 {
                    p.circle_filled(
                        center,
                        lr * (2.6 + bright * 1.6),
                        Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), (42.0 + bright * 58.0) as u8),
                    );
                    p.circle_filled(
                        center,
                        lr * (1.55 + bright * 0.65),
                        Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), (90.0 + bright * 95.0) as u8),
                    );
                    p.circle_filled(center, lr, base);
                    p.circle_filled(
                        center - Vec2::new(lr * 0.22, lr * 0.22),
                        lr * 0.42,
                        Color32::from_rgba_unmultiplied(255, 255, 255, (140.0 + bright * 115.0) as u8),
                    );
                    if let Some(st) = live_part {
                        let ma = st.amps.abs() * 1000.0;
                        if ma >= 0.05 {
                            p.text(
                                center + Vec2::new(0.0, -(lr + 9.0)),
                                Align2::CENTER_CENTER,
                                format!("{ma:.1}mA"),
                                FontId::monospace(9.0),
                                Color32::from_rgb(230, 255, 240),
                            );
                        }
                    }
                } else {
                    p.circle_filled(center, lr * 0.85, base.gamma_multiply(0.32));
                    p.circle_stroke(center, lr * 0.85, Stroke::new(1.0_f32, base.gamma_multiply(0.62)));
                }
            }

            // Crisp Silkscreen RefDes & Value — placed cleanly (inside large ICs, floating neatly above tiny passives!)
            let large_body = body_rect.width() >= 44.0 && body_rect.height() >= 26.0;
            if large_body {
                p.text(
                    center - Vec2::new(0.0, 5.5),
                    Align2::CENTER_CENTER,
                    &comp.refdes,
                    FontId::monospace((self.zoom * 1.1).clamp(9.5, 13.0)),
                    Color32::from_rgb(236, 240, 246),
                );
                if self.zoom > 7.0 && !comp.value.is_empty() {
                    let max_ch = (body_rect.width() / 6.2).max(4.0) as usize;
                    let short_val: String = comp.value.chars().take(max_ch).collect();
                    p.text(
                        center + Vec2::new(0.0, 6.5),
                        Align2::CENTER_CENTER,
                        short_val,
                        FontId::monospace(8.5),
                        Color32::from_rgb(152, 166, 184),
                    );
                }
            } else if self.zoom >= 5.5 {
                // Float refdes crisply right above small 0805/header bodies so it never collides with pads
                let lbl_pos = Pos2::new(center.x, body_rect.min.y - 6.5);
                p.text(
                    lbl_pos,
                    Align2::CENTER_CENTER,
                    &comp.refdes,
                    FontId::monospace(8.8),
                    Color32::from_rgba_unmultiplied(226, 232, 242, 220),
                );
            }
        }

        // Delicate cyan-white Ratsnest airwires (Altium/Flux look — zero visual noise)
        if self.show_ratsnest {
            for (net, p1, p2) in &self.cached_ratsnest {
                let a = self.world_to_screen(rect, p1.0, p1.1);
                let b = self.world_to_screen(rect, p2.0, p2.1);
                let hl = active_hl_net.is_some_and(|n| !net.is_empty() && n == net);
                let rat_col = if hl {
                    Color32::from_rgba_unmultiplied(255, 224, 112, 235)
                } else {
                    Color32::from_rgba_unmultiplied(148, 222, 255, 105)
                };
                p.line_segment([a, b], Stroke::new(if hl { 1.4_f32 } else { 0.85_f32 }, rat_col));
            }
        }

        // Interactive route preview
        if self.tool == PcbTool::Route {
            if let (Some((sx, sy, _)), Some(hpos)) = (&self.route_start, hover_pos) {
                let (wx, wy) = self.screen_to_world(rect, hpos);
                let (tx, ty, _) = self.snap_to_pad_or_grid(wx, wy);
                let (mx, my) = route_45_elbow(*sx, *sy, tx, ty);
                let a = self.world_to_screen(rect, *sx, *sy);
                let m = self.world_to_screen(rect, mx, my);
                let b = self.world_to_screen(rect, tx, ty);
                let col = self.active_layer.color().gamma_multiply(0.9);
                let w = (self.active_track_width() * self.zoom).max(2.0);
                p.line_segment([a, m], Stroke::new(w, col));
                p.line_segment([m, b], Stroke::new(w, col));
                p.circle_stroke(b, 5.0, Stroke::new(1.5_f32, Color32::WHITE));
            }
        }

        // Visual Checkpoint Copper Diff ghost overlay (green = added copper, coral = removed copper)
        if let Some(diff) = &self.active_diff {
            for s in &diff.removed_tracks {
                let a = self.world_to_screen(rect, s.x1, s.y1);
                let b = self.world_to_screen(rect, s.x2, s.y2);
                let w = (s.width * self.zoom).max(2.5) + 3.0;
                p.line_segment([a, b], Stroke::new(w, Color32::from_rgba_unmultiplied(255, 72, 82, 165)));
            }
            for s in &diff.added_tracks {
                let a = self.world_to_screen(rect, s.x1, s.y1);
                let b = self.world_to_screen(rect, s.x2, s.y2);
                let w = (s.width * self.zoom).max(2.5) + 3.0;
                p.line_segment([a, b], Stroke::new(w, Color32::from_rgba_unmultiplied(48, 255, 145, 165)));
            }
        }

        // Spatial Review Annotation Pins on 2D PCB canvas
        for pin in &self.annotations {
            let pos = self.world_to_screen(rect, pin.x_mm, pin.y_mm);
            let col = if pin.resolved { pal.success } else { pal.amber };
            p.circle_filled(pos, 9.0, Color32::from_rgb(20, 24, 32));
            p.circle_stroke(pos, 9.0, Stroke::new(1.8_f32, col));
            p.text(pos, Align2::CENTER_CENTER, format!("{}", pin.id), FontId::monospace(9.5), col);
        }

        // Crisp translucent DRC diamond badges (instead of clunky raw red X circles)
        if self.show_drc {
            for v in &self.drc_violations {
                let pos = self.world_to_screen(rect, v.x, v.y);
                let col = match v.severity {
                    "ERR" => pal.error,
                    "WARN" => pal.amber,
                    _ => Color32::from_rgb(245, 198, 66),
                };
                let r = 6.0_f32;
                let diamond = vec![
                    Pos2::new(pos.x, pos.y - r),
                    Pos2::new(pos.x + r, pos.y),
                    Pos2::new(pos.x, pos.y + r),
                    Pos2::new(pos.x - r, pos.y),
                ];
                p.add(egui::Shape::convex_polygon(
                    diamond.clone(),
                    Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 46),
                    Stroke::new(1.4_f32, col),
                ));
                p.circle_filled(pos, 1.8, col);
            }
        }

        // Sleek floating CAD status strip pinned cleanly to the bottom edge of the canvas
        let bar_h = 22.0_f32;
        let bar_rect = Rect::from_min_max(Pos2::new(rect.min.x, rect.max.y - bar_h), rect.max);
        p.rect_filled(bar_rect, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(12, 15, 21, 232));
        p.hline(bar_rect.x_range(), bar_rect.min.y, Stroke::new(1.0_f32, pal.border));
        let coords = match cursor_mm {
            Some((cx, cy)) => format!("X:{cx:6.2}  Y:{cy:6.2} mm"),
            None => "X:  —     Y:  —   mm".into(),
        };
        let net_str = match active_hl_net {
            Some(n) => format!("  ·  NET: {n}"),
            None => String::new(),
        };
        let left_status = format!(
            "{}  ·  Grid {:.2} mm  ·  {:.0}%{}",
            coords,
            self.grid_mm,
            (self.zoom / 8.5 * 100.0).clamp(10.0, 2000.0),
            net_str
        );
        p.text(
            Pos2::new(bar_rect.min.x + 10.0, bar_rect.center().y),
            Align2::LEFT_CENTER,
            left_status,
            FontId::monospace(10.0),
            if active_hl_net.is_some() { Color32::from_rgb(255, 218, 120) } else { pal.dim },
        );
        if bar_rect.width() > 380.0 && !self.status_msg.is_empty() {
            p.text(
                Pos2::new(bar_rect.max.x - 10.0, bar_rect.center().y),
                Align2::RIGHT_CENTER,
                &self.status_msg,
                FontId::proportional(10.0),
                pal.dim,
            );
        }

        // Phase 2: Floating Live Renode Hover Probe Tooltip (Pad / Track / Part)
        if live_on {
            if let Some(hp) = hover_pos {
                let (wx, wy) = self.screen_to_world(rect, hp);
                let mut probe_text: Option<String> = None;
                // 1. Check pads first
                'pad_hit: for c in &self.board.components {
                    for pad in &c.pads {
                        let (px, py) = c.pad_world_pos(pad);
                        let d = ((wx - px).powi(2) + (wy - py).powi(2)).sqrt();
                        if d <= pad.w.max(pad.h).max(0.75) * 0.75 {
                            if let Some(v) = self.pcb_net_live_volts(&pad.net) {
                                probe_text = Some(format!(
                                    "⚡ {}.{} ({}) · {:.2} V  [LIVE RENODE]",
                                    c.refdes, pad.num, pad.net, v
                                ));
                                break 'pad_hit;
                            }
                        }
                    }
                }
                // 2. Check component body (e.g. LED / resistor / pot live amps/volts)
                if probe_text.is_none() {
                    if let Some(cid) = self.hit_component(wx, wy) {
                        if let Some(c) = self.board.components.iter().find(|c| c.id == cid) {
                            if let Some((pid, st)) = self.pcb_comp_live_part(c) {
                                let ma = st.amps.abs() * 1000.0;
                                if st.brightness > 0.02 {
                                    probe_text = Some(format!(
                                        "⚡ {} ({}) · ON · {:.2} mA  [LIVE RENODE]",
                                        c.refdes, pid, ma
                                    ));
                                } else if ma > 0.01 {
                                    probe_text = Some(format!(
                                        "⚡ {} ({}) · {:.2} mA · {:.2} V  [LIVE RENODE]",
                                        c.refdes, pid, ma, st.volts
                                    ));
                                } else {
                                    probe_text = Some(format!(
                                        "⚡ {} ({}) · {:.2} V  [LIVE RENODE]",
                                        c.refdes, pid, st.volts
                                    ));
                                }
                            }
                        }
                    }
                }
                // 3. Check copper tracks
                if probe_text.is_none() {
                    if let Some(tid) = self.hit_track(wx, wy) {
                        if let Some(tr) = self.board.tracks.iter().find(|t| t.id == tid) {
                            if let Some(v) = self.pcb_net_live_volts(&tr.net) {
                                probe_text = Some(format!(
                                    "⚡ Net {} ({}) · {:.2} V  [LIVE RENODE]",
                                    tr.net,
                                    tr.layer.label(),
                                    v
                                ));
                            }
                        }
                    }
                }
                if let Some(txt) = probe_text {
                    let tw = (txt.len() as f32 * 6.5 + 14.0).min(rect.width() - 24.0);
                    let tip_x = (hp.x + 14.0).min(rect.max.x - tw - 8.0);
                    let tip_y = (hp.y - 26.0).max(rect.min.y + 8.0);
                    let tip_rect = Rect::from_min_size(Pos2::new(tip_x, tip_y), Vec2::new(tw, 22.0));
                    p.rect_filled(
                        tip_rect,
                        CornerRadius::same(6),
                        Color32::from_rgba_unmultiplied(10, 22, 18, 240),
                    );
                    p.rect_stroke(
                        tip_rect,
                        CornerRadius::same(6),
                        Stroke::new(1.2, Color32::from_rgb(52, 235, 160)),
                        StrokeKind::Inside,
                    );
                    p.text(
                        tip_rect.left_center() + Vec2::new(7.0, 0.0),
                        Align2::LEFT_CENTER,
                        txt,
                        FontId::monospace(10.5),
                        Color32::from_rgb(175, 255, 220),
                    );
                }
            }

            // Top-right LIVE RENODE status pill
            let run_dot = if self.live_sim.running { "●" } else { "◐" };
            let badge_txt = format!(
                "{run_dot} LIVE RENODE ({}) · {} nets probed",
                self.live_sim.solver.to_uppercase(),
                self.board
                    .sim_link
                    .as_ref()
                    .map(|l| l.net_to_sim_ends.len())
                    .unwrap_or(0)
            );
            let bw = (badge_txt.len() as f32 * 6.4 + 14.0).min(rect.width() * 0.6);
            let brect_badge = Rect::from_min_size(
                Pos2::new(rect.max.x - bw - 10.0, rect.min.y + 10.0),
                Vec2::new(bw, 22.0),
            );
            p.rect_filled(
                brect_badge,
                CornerRadius::same(6),
                Color32::from_rgba_unmultiplied(12, 42, 30, 228),
            );
            p.rect_stroke(
                brect_badge,
                CornerRadius::same(6),
                Stroke::new(1.1, Color32::from_rgb(52, 225, 150)),
                StrokeKind::Inside,
            );
            p.text(
                brect_badge.center(),
                Align2::CENTER_CENTER,
                badge_txt,
                FontId::monospace(10.0),
                Color32::from_rgb(130, 255, 200),
            );
        }

        // Phase 3: Copper-Back-to-Sim verification badge top-left
        if let Some(cb) = &self.copper_banner {
            let (bg, border, fg, icon) = if cb.restored {
                (
                    Color32::from_rgba_unmultiplied(36, 30, 14, 228),
                    pal.amber,
                    pal.amber,
                    "↺",
                )
            } else if cb.pass {
                (
                    Color32::from_rgba_unmultiplied(12, 42, 30, 228),
                    pal.success,
                    Color32::from_rgb(135, 255, 195),
                    "✓",
                )
            } else {
                (
                    Color32::from_rgba_unmultiplied(54, 16, 18, 236),
                    pal.error,
                    Color32::from_rgb(255, 175, 175),
                    "⚠",
                )
            };
            let msg = format!("{icon} {}", cb.summary);
            let cw = (msg.len() as f32 * 6.3 + 16.0).min(rect.width() * 0.65);
            let crect = Rect::from_min_size(Pos2::new(rect.min.x + 10.0, rect.min.y + 10.0), Vec2::new(cw, 22.0));
            p.rect_filled(crect, CornerRadius::same(6), bg);
            p.rect_stroke(crect, CornerRadius::same(6), Stroke::new(1.2, border), StrokeKind::Inside);
            p.text(
                crect.left_center() + Vec2::new(8.0, 0.0),
                Align2::LEFT_CENTER,
                msg,
                FontId::monospace(10.0),
                fg,
            );
        }

        // HUD overlay bottom-left
        let hud = if let Some(hp) = hover_pos {
            let (wx, wy) = self.screen_to_world(rect, hp);
            format!(
                "{}  |  {:.2}, {:.2} mm  |  Layer: {}  |  Zoom: {:.1}x  |  R: Rotate  V: Via  Del: Delete",
                self.board.name,
                wx,
                wy,
                self.active_layer.label(),
                self.zoom / 8.0
            )
        } else {
            if self.status_msg.trim().is_empty() {
                format!(
                    "{}  |  {:.0}×{:.0} mm  |  {} comps, {} tracks, {} vias",
                    self.board.name,
                    self.board.width_mm,
                    self.board.height_mm,
                    self.board.components.len(),
                    self.board.tracks.len(),
                    self.board.vias.len()
                )
            } else {
                format!(
                    "{}  |  {:.0}×{:.0} mm  |  {} comps, {} tracks, {} vias  |  {}",
                    self.board.name,
                    self.board.width_mm,
                    self.board.height_mm,
                    self.board.components.len(),
                    self.board.tracks.len(),
                    self.board.vias.len(),
                    self.status_msg
                )
            }
        };
        let hud_rect = Rect::from_min_size(
            Pos2::new(rect.min.x + 10.0, rect.max.y - 26.0),
            Vec2::new((hud.len() as f32 * 6.4).min(rect.width() - 20.0), 20.0),
        );
        p.rect_filled(hud_rect, CornerRadius::same(5), Color32::from_rgba_unmultiplied(14, 17, 23, 215));
        p.text(
            hud_rect.left_center() + Vec2::new(7.0, 0.0),
            Align2::LEFT_CENTER,
            hud,
            FontId::monospace(10.5),
            pal.dim,
        );
    }

    fn paint_drawer(
        &mut self,
        ui: &mut Ui,
        pal: &jac_ui::theme::JacPalette,
        action: &mut Option<(Option<String>, Option<jac_core::types::PanelId>)>,
    ) {
        ui.horizontal(|ui| {
            for (idx, title) in [(0, "Props"), (1, "Nets"), (2, "DRC"), (3, "History")] {
                let active = self.drawer_tab == idx;
                if ui.selectable_label(active, RichText::new(title).size(11.5)).clicked() {
                    self.drawer_tab = idx;
                    if idx == 3 {
                        self.fetch_checkpoints(ui.ctx().clone());
                    }
                }
            }
        });
        ui.separator();

        ScrollArea::vertical().id_salt("pcb_drawer_scroll").show(ui, |ui| match self.drawer_tab {
            0 => {
                if self.selected.is_some() {
                    ui.horizontal(|ui| {
                        if ui
                            .small_button("📌 + Pin to Workbar")
                            .on_hover_text("Pin selected part/trace/via to the Workbar (or Shift+Click on canvas) to send structured context to JAC Chat")
                            .clicked()
                        {
                            self.pin_selected_entity();
                        }
                    });
                    ui.add_space(4.0);
                }
                if self.tool != PcbTool::Select {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Active Net:").size(11.0).color(pal.dim));
                        ui.add(egui::TextEdit::singleline(&mut self.active_net).desired_width(130.0));
                    });
                    ui.separator();
                }

                match self.selected {
                    Some(Selection::Component(cid)) => {
                        let mut changed = false;
                        if let Some(c) = self.board.components.iter_mut().find(|c| c.id == cid) {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("COMPONENT {}", c.refdes)).strong().color(pal.accent));
                                if ui.small_button("Ask JAC").on_hover_text("Seed chat with this component").clicked() {
                                    let nets: Vec<String> = c.pads.iter().filter(|p| !p.net.is_empty()).map(|p| format!("{}={}", p.num, p.net)).collect();
                                    *action = Some((
                                        Some(format!(
                                            "Inspect PCB component {} ({}, footprint {}) at ({:.1}mm, {:.1}mm, rot {:.0}°). Connected pads: {}. Suggest any layout, decoupling, or routing improvements.",
                                            c.refdes, c.value, c.footprint, c.x, c.y, c.rot_deg,
                                            if nets.is_empty() { "none".into() } else { nets.join(", ") }
                                        )),
                                        Some(jac_core::types::PanelId::Chat),
                                    ));
                                }
                                if ui.small_button("→ Sch").on_hover_text("Jump to Schematic").clicked() {
                                    *action = Some((None, Some(jac_core::types::PanelId::Schematic)));
                                }
                            });
                            egui::Grid::new("pcb_comp_props").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                                ui.label("RefDes");
                                changed |= ui.text_edit_singleline(&mut c.refdes).changed();
                                ui.end_row();
                                ui.label("Value");
                                changed |= ui.text_edit_singleline(&mut c.value).changed();
                                ui.end_row();
                                ui.label("Footprint");
                                ui.label(RichText::new(&c.footprint).monospace().color(pal.dim));
                                ui.end_row();
                                ui.label("X (mm)");
                                changed |= ui.add(egui::DragValue::new(&mut c.x).speed(0.25)).changed();
                                ui.end_row();
                                ui.label("Y (mm)");
                                changed |= ui.add(egui::DragValue::new(&mut c.y).speed(0.25)).changed();
                                ui.end_row();
                                ui.label("Rot (°)");
                                changed |= ui.add(egui::DragValue::new(&mut c.rot_deg).speed(15.0).range(0.0..=359.0)).changed();
                                ui.end_row();
                            });
                            ui.add_space(6.0);
                            ui.label(RichText::new(format!("PADS ({})", c.pads.len())).size(10.0).strong().color(pal.dim));
                            for pad in &mut c.pads {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(format!("#{:>2}", pad.num)).monospace().color(pal.dim));
                                    if ui.add(egui::TextEdit::singleline(&mut pad.net).desired_width(130.0)).changed() {
                                        changed = true;
                                    }
                                });
                            }
                        }
                        if changed {
                            self.local_dirty = true;
                            self.run_drc();
                        }
                    }
                    Some(Selection::Track(tid)) => {
                        let mut changed = false;
                        if let Some(t) = self.board.tracks.iter_mut().find(|t| t.id == tid) {
                            ui.label(RichText::new("SELECTED TRACK").strong().color(pal.accent));
                            ui.horizontal(|ui| {
                                ui.label("Net:");
                                changed |= ui.text_edit_singleline(&mut t.net).changed();
                            });
                            ui.horizontal(|ui| {
                                ui.label("Width (mm):");
                                changed |= ui.add(egui::DragValue::new(&mut t.width).speed(0.05).range(0.1..=3.0)).changed();
                            });
                            ui.horizontal(|ui| {
                                ui.label("Layer:");
                                if ui.button(t.layer.label()).clicked() {
                                    t.layer = t.layer.toggle();
                                    changed = true;
                                }
                            });
                        }
                        if changed {
                            self.local_dirty = true;
                            self.run_drc();
                        }
                    }
                    Some(Selection::Via(vid)) => {
                        let mut changed = false;
                        if let Some(v) = self.board.vias.iter_mut().find(|v| v.id == vid) {
                            ui.label(RichText::new("SELECTED VIA").strong().color(pal.accent));
                            ui.horizontal(|ui| {
                                ui.label("Net:");
                                changed |= ui.text_edit_singleline(&mut v.net).changed();
                            });
                            ui.horizontal(|ui| {
                                ui.label("Outer Ø:");
                                changed |= ui.add(egui::DragValue::new(&mut v.outer_dia).speed(0.05).range(0.4..=2.5)).changed();
                            });
                            ui.horizontal(|ui| {
                                ui.label("Drill Ø:");
                                changed |= ui.add(egui::DragValue::new(&mut v.drill_dia).speed(0.05).range(0.2..=1.5)).changed();
                            });
                        }
                        if changed {
                            self.local_dirty = true;
                            self.run_drc();
                        }
                    }
                    None => {
                        let mut changed = false;
                        let mut geom_changed = false;
                        ui.label(RichText::new("BOARD OUTLINE").strong().color(pal.accent));
                        egui::Grid::new("pcb_board_props").num_columns(2).show(ui, |ui| {
                            ui.label("Name");
                            changed |= ui.text_edit_singleline(&mut self.board.name).changed();
                            ui.end_row();
                            ui.label("Width (mm)");
                            geom_changed |= ui.add(egui::DragValue::new(&mut self.board.width_mm).range(20.0..=300.0)).changed();
                            ui.end_row();
                            ui.label("Height (mm)");
                            geom_changed |= ui.add(egui::DragValue::new(&mut self.board.height_mm).range(20.0..=300.0)).changed();
                            ui.end_row();
                        });
                        if changed || geom_changed {
                            self.local_dirty = true;
                        }
                        if geom_changed {
                            self.run_drc();
                        }
                        ui.add_space(6.0);
                        ui.label(RichText::new("Click a component, track, or via to inspect.").size(11.0).color(pal.dim));
                    }
                }
            }
            1 => {
                ui.label(RichText::new("NET CLASSES").size(10.5).strong().color(pal.dim));
                let mut changed = false;
                for nc in &mut self.board.net_classes {
                    egui::Frame::NONE
                        .fill(pal.surface)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(7))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&nc.name).strong().size(11.5));
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("W:").size(10.5).color(pal.dim));
                                changed |= ui.add(egui::DragValue::new(&mut nc.track_width).speed(0.02).range(0.1..=2.5).suffix("mm")).changed();
                                ui.label(RichText::new("Clr:").size(10.5).color(pal.dim));
                                changed |= ui.add(egui::DragValue::new(&mut nc.clearance).speed(0.02).range(0.1..=1.5).suffix("mm")).changed();
                            });
                        });
                    ui.add_space(4.0);
                }
                if changed {
                    self.local_dirty = true;
                    self.run_drc();
                }
            }
            2 => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("DRC REPORT ({})", self.drc_violations.len())).strong().size(11.0));
                    if ui.small_button("Re-run").clicked() {
                        self.run_drc();
                    }
                });
                ui.add_space(4.0);
                if self.drc_violations.is_empty() {
                    ui.label(RichText::new("✓ 0 violations — board is clean!").color(pal.success));
                } else {
                    for v in &self.drc_violations {
                        let c = match v.severity {
                            "ERR" => pal.error,
                            "WARN" => pal.amber,
                            _ => pal.accent,
                        };
                        egui::Frame::NONE
                            .fill(pal.surface)
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::same(6))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(format!("[{}]", v.severity)).strong().size(10.5).color(c));
                                    ui.label(RichText::new(&v.message).size(10.5));
                                });
                            });
                        ui.add_space(3.0);
                    }
                }
            }
            _ => {
                // Spatial Review Annotation Pins section
                if !self.annotations.is_empty() {
                    let open_cnt = self.annotations.iter().filter(|a| !a.resolved).count();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("REVIEW PINS ({open_cnt} open)")).strong().size(11.0).color(pal.amber));
                        if open_cnt > 0 && ui.small_button("Ask JAC →").clicked() {
                            let mut prompt = format!("Resolve these {} spatial PCB review pins on '{}':\n", open_cnt, self.board.name);
                            for a in self.annotations.iter().filter(|a| !a.resolved) {
                                prompt.push_str(&format!("- Pin #{} at ({:.2}, {:.2})mm: {}\n", a.id, a.x_mm, a.y_mm, a.note));
                            }
                            *action = Some((Some(prompt), Some(jac_core::types::PanelId::Chat)));
                        }
                    });
                    let mut del_pin: Option<usize> = None;
                    for (idx, pin) in self.annotations.iter_mut().enumerate() {
                        egui::Frame::NONE
                            .fill(pal.surface)
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::same(5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut pin.resolved, RichText::new(format!("#{}", pin.id)).strong().size(10.5));
                                    ui.label(RichText::new(format!("({:.1},{:.1})mm", pin.x_mm, pin.y_mm)).size(9.5).color(pal.dim));
                                    if ui.small_button("×").clicked() {
                                        del_pin = Some(idx);
                                    }
                                });
                                ui.text_edit_singleline(&mut pin.note);
                            });
                        ui.add_space(3.0);
                    }
                    if let Some(i) = del_pin {
                        self.annotations.remove(i);
                    }
                    ui.separator();
                }

                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("CHECKPOINTS ({})", self.checkpoints.len())).strong().size(11.0));
                    if ui.small_button("+ Save").clicked() {
                        self.create_checkpoint_server(ui.ctx().clone(), format!("Manual ({})", self.board.name));
                    }
                    if ui.small_button("↻").on_hover_text("Refresh checkpoints").clicked() {
                        self.fetch_checkpoints(ui.ctx().clone());
                    }
                });
                if let Some(diff) = self.active_diff.clone() {
                    ui.add_space(4.0);
                    egui::Frame::NONE
                        .fill(Color32::from_rgba_unmultiplied(18, 36, 30, 220))
                        .stroke(Stroke::new(1.0_f32, pal.success.gamma_multiply(0.5)))
                        .corner_radius(CornerRadius::same(5))
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&diff.summary).size(10.5).color(pal.success));
                            if ui.small_button("Clear Diff Overlay").clicked() {
                                self.active_diff = None;
                            }
                        });
                }
                ui.add_space(6.0);
                if self.checkpoints.is_empty() {
                    ui.label(RichText::new("Checkpoints are auto-saved before every routing/layout mutation.").size(10.5).color(pal.dim));
                } else {
                    let cps = self.checkpoints.clone();
                    for cp in cps {
                        let is_diff = self.active_diff.as_ref().is_some_and(|d| d.checkpoint_id == cp.id);
                        egui::Frame::NONE
                            .fill(pal.surface)
                            .stroke(Stroke::new(1.0_f32, if is_diff { pal.accent } else { pal.border }))
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::same(6))
                            .show(ui, |ui| {
                                ui.label(RichText::new(format!("#{} · {}", cp.id, cp.label)).strong().size(11.0));
                                ui.label(
                                    RichText::new(format!(
                                        "{} · {} parts · {} segs · {} vias",
                                        cp.ts, cp.n_components, cp.n_tracks, cp.n_vias
                                    ))
                                    .size(10.0)
                                    .color(pal.dim),
                                );
                                ui.horizontal(|ui| {
                                    if ui.small_button("Diff").on_hover_text("Overlay added (green) & removed (red) copper vs this checkpoint").clicked() {
                                        self.diff_checkpoint_server(ui.ctx().clone(), cp.id);
                                    }
                                    if ui.small_button("↺ Restore").on_hover_text("Roll board back to this checkpoint").clicked() {
                                        self.active_diff = None;
                                        self.restore_checkpoint_server(ui.ctx().clone(), cp.id);
                                    }
                                });
                            });
                        ui.add_space(4.0);
                    }
                }
            }
        });
    }
}

pub(crate) fn live_voltage_color(v: f64, net: &str, layer: CopperLayer) -> Color32 {
    if net.eq_ignore_ascii_case("GND") || v < 0.15 {
        match layer {
            CopperLayer::Front => Color32::from_rgb(92, 128, 168),
            CopperLayer::Back => Color32::from_rgb(66, 108, 172),
            CopperLayer::In1 => Color32::from_rgb(208, 162, 68),
            CopperLayer::In2 => Color32::from_rgb(64, 178, 172),
        }
    } else if net.eq_ignore_ascii_case("3V3")
        || net.eq_ignore_ascii_case("5V")
        || net.eq_ignore_ascii_case("VCC")
        || v >= 3.22
    {
        Color32::from_rgb(255, 88, 92)
    } else if v >= 1.75 {
        Color32::from_rgb(48, 242, 156)
    } else {
        Color32::from_rgb(250, 198, 56)
    }
}

pub(crate) fn led_base_color(name: &str) -> Color32 {
    match name.to_ascii_lowercase().as_str() {
        "red" => Color32::from_rgb(255, 68, 68),
        "blue" => Color32::from_rgb(76, 166, 255),
        "yellow" | "amber" | "orange" => Color32::from_rgb(255, 196, 48),
        "white" => Color32::from_rgb(245, 248, 255),
        _ => Color32::from_rgb(56, 245, 132),
    }
}

fn route_45_elbow(x1: f32, y1: f32, x2: f32, y2: f32) -> (f32, f32) {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let adx = dx.abs();
    let ady = dy.abs();
    if adx > ady {
        (x2 - dy.abs() * dx.signum(), y1)
    } else {
        (x1, y2 - dx.abs() * dy.signum())
    }
}

fn point_to_seg_dist(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-6 {
        return ((px - x1).powi(2) + (py - y1).powi(2)).sqrt();
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / len_sq).clamp(0.0, 1.0);
    let cx = x1 + t * dx;
    let cy = y1 + t * dy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn seg_to_rect_dist(x1: f32, y1: f32, x2: f32, y2: f32, rx1: f32, ry1: f32, rx2: f32, ry2: f32) -> f32 {
    // Check if segment intersects rect directly (distance = 0)
    if clip_line_to_rect(
        Pos2::new(x1, y1),
        Pos2::new(x2, y2),
        Rect::from_min_max(Pos2::new(rx1, ry1), Pos2::new(rx2, ry2)),
    )
    .is_some()
    {
        return 0.0;
    }
    let pt_to_rect = |px: f32, py: f32| -> f32 {
        let dx = if px < rx1 { rx1 - px } else if px > rx2 { px - rx2 } else { 0.0 };
        let dy = if py < ry1 { ry1 - py } else if py > ry2 { py - ry2 } else { 0.0 };
        (dx * dx + dy * dy).sqrt()
    };
    let mut best = pt_to_rect(x1, y1).min(pt_to_rect(x2, y2));
    for (cx, cy) in [(rx1, ry1), (rx2, ry1), (rx2, ry2), (rx1, ry2)] {
        best = best.min(point_to_seg_dist(cx, cy, x1, y1, x2, y2));
    }
    best
}

fn clip_line_to_rect(a: Pos2, b: Pos2, r: Rect) -> Option<(Pos2, Pos2)> {
    // Liang-Barsky clip
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let mut t0 = 0.0f32;
    let mut t1 = 1.0f32;
    let checks = [
        (-dx, a.x - r.min.x),
        (dx, r.max.x - a.x),
        (-dy, a.y - r.min.y),
        (dy, r.max.y - a.y),
    ];
    for (p, q) in checks {
        if p.abs() < 1e-6 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return None;
                }
                if t > t0 {
                    t0 = t;
                }
            } else {
                if t < t0 {
                    return None;
                }
                if t < t1 {
                    t1 = t;
                }
            }
        }
    }
    Some((
        Pos2::new(a.x + t0 * dx, a.y + t0 * dy),
        Pos2::new(a.x + t1 * dx, a.y + t1 * dy),
    ))
}
