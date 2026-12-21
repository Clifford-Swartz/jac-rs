use crate::context::PanelContext;
use crate::sim_bench::{
    bench_to_json, make_new_part, paint_full_bench, paint_mini_pcb_thumb,
    paint_selected_part_inspector, parse_bench, parse_benchstate, parse_workspace, BenchAction,
    BenchCanvasState, BenchData, BenchStateData, WorkspaceGeom,
};
use crate::sim_code::{
    compile_sketch, load_arch_starter_sketch, load_board_catalog, load_board_catalog_from_api,
    load_click_catalog, paint_firmware_studio, resolve_board_mk, BoardCatalogEntry, BuildOutcome,
    ClickCatalogEntry, CodeAction, SimCodeState,
};
use crate::sim_hw::{
    flash_elf_to_hardware, scan_hardware, FlashTarget, HardwareInventory, HwSerialBridge,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{
    Align2, Color32, ColorImage, CornerRadius, FontId, Margin, Pos2, Rect, RichText, ScrollArea,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use jac_ui::splitter::{h_splitter, v_splitter};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const SIM_URL: &str = "http://127.0.0.1:8080";
const MAX_CONCURRENT_THUMBS: usize = 6;

static THUMB_INFLIGHT: AtomicUsize = AtomicUsize::new(0);

fn shared_rt() -> Option<&'static tokio::runtime::Runtime> {
    static RT: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("jac-sim-io")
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

#[derive(Debug, Clone, Default)]
struct FleetSummary {
    boards: usize,
    vendors: usize,
    architectures: usize,
    verified_chips: usize,
    _clicks_modeled: usize,
    _carriers_and_wings: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SimViewMode {
    Bench,
    Code,
    Split,
    Trace,
}

#[derive(Debug, Clone, Default)]
struct WsBundle {
    workspace: Option<WorkspaceGeom>,
    bench: Option<BenchData>,
    benchstate: Option<BenchStateData>,
    click_state: HashMap<String, Value>,
}

#[derive(Debug, Clone, Default)]
struct SimBoardInfo {
    key: String,
    board_id: String,
    machine: String,
    firmware: String,
    _engine: String,
    _engines: Vec<String>,
    running: bool,
    leds: Vec<(String, bool)>,
    leds_raw: HashMap<String, bool>,
    clicks: Vec<(String, String)>,
    click_values: HashMap<String, HashMap<String, f64>>,
    faults: Vec<String>,
}

#[derive(Debug, Clone)]
struct TimelineRow {
    label: String,
    kind: String,
    /// Normalized [0.0..1.0] segments: (x0, x1, level_or_kind, text)
    spans: Vec<(f32, f32, u8, String)>,
}

#[derive(Debug, Clone)]
struct SimSnapshot {
    connected: bool,
    boards: Vec<SimBoardInfo>,
    selected_twin: Option<String>,
    board_types: Vec<String>,
    clicks: Vec<String>,
    templates: Vec<String>,
    uart_text: String,
    timeline_available: bool,
    timeline_span_ms: f64,
    rows: Vec<TimelineRow>,
    click_state: HashMap<String, Value>,
    workspace: Option<WorkspaceGeom>,
    bench: Option<BenchData>,
    benchstate: Option<BenchStateData>,
    status: String,
}

impl Default for SimSnapshot {
    fn default() -> Self {
        Self {
            connected: false,
            boards: Vec::new(),
            selected_twin: None,
            board_types: Vec::new(),
            clicks: Vec::new(),
            templates: Vec::new(),
            uart_text: String::new(),
            timeline_available: false,
            timeline_span_ms: 2000.0,
            rows: Vec::new(),
            click_state: HashMap::new(),
            workspace: None,
            bench: None,
            benchstate: None,
            status: "Offline — click Boot Engine or start py -m tools.pp_web --port 8080".into(),
        }
    }
}

enum SimMsg {
    Snapshot(SimSnapshot),
    CatalogLoaded {
        boards: Vec<BoardCatalogEntry>,
        clicks: Vec<ClickCatalogEntry>,
        fleet: Option<FleetSummary>,
        from_api: bool,
    },
    PollDone,
    ImageLoaded(String, ColorImage),
    BoardThumbLoaded(String, ColorImage),
    ClickThumbLoaded(String, ColorImage),
    BuildFinished(BuildOutcome),
    HardwareScanned(HardwareInventory),
    DatasheetReady(PathBuf),
    PcbDropped(String),
    EngineSpawned(u32),
    Offline,
    Status(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoardFilter {
    All,
    CStudio,
    Pic32,
    Sam,
    Pic1618,
    Pic24,
    Avr,
    Wireless,
    Mips,
    Mpu,
    RiscV,
    BareChip,
    Nano,
    ProUltra,
}

impl BoardFilter {
    const ALL: &'static [BoardFilter] = &[
        Self::All,
        Self::CStudio,
        Self::Pic32,
        Self::Sam,
        Self::Pic1618,
        Self::Pic24,
        Self::Avr,
        Self::Wireless,
        Self::Mips,
        Self::Mpu,
        Self::RiscV,
        Self::BareChip,
        Self::Nano,
        Self::ProUltra,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::CStudio => "C Studio",
            Self::Pic32 => "PIC32",
            Self::Sam => "SAM",
            Self::Pic1618 => "PIC16/18",
            Self::Pic24 => "PIC24/dsPIC",
            Self::Avr => "AVR",
            Self::Wireless => "Wireless",
            Self::Mips => "MIPS",
            Self::Mpu => "Linux MPU",
            Self::RiscV => "RISC-V",
            Self::BareChip => "Bare Chips",
            Self::Nano => "Nano",
            Self::ProUltra => "Pro / Ultra",
        }
    }

    fn matches(self, e: &BoardCatalogEntry) -> bool {
        match self {
            Self::All => true,
            Self::CStudio => e.c_studio_ready,
            Self::Pic32 => e.family == "PIC32",
            Self::Sam => e.family == "SAM",
            Self::Pic1618 => e.family == "PIC16 / 18",
            Self::Pic24 => e.family == "PIC24 / dsPIC",
            Self::Avr => e.family == "AVR",
            Self::Wireless => e.family == "Wireless",
            Self::Mips => e.family == "PIC32 MIPS",
            Self::Mpu => e.family == "Linux MPU",
            Self::RiscV => e.family == "RISC-V",
            Self::BareChip => e.family == "Bare Chip",
            Self::Nano => e.form_factor == "Nano",
            Self::ProUltra => matches!(e.form_factor, "Pro / XPro" | "Ultra"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClickFilter {
    All,
    Displays,
    Sensors,
    Inputs,
    Actuators,
    WirelessIo,
}

impl ClickFilter {
    const ALL: &'static [ClickFilter] = &[
        Self::All,
        Self::Displays,
        Self::Sensors,
        Self::Inputs,
        Self::Actuators,
        Self::WirelessIo,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Displays => "Displays",
            Self::Sensors => "Sensors",
            Self::Inputs => "Inputs",
            Self::Actuators => "Actuators",
            Self::WirelessIo => "Wireless / I/O",
        }
    }

    fn matches(self, e: &ClickCatalogEntry) -> bool {
        match self {
            Self::All => true,
            Self::Displays => e.group == "Displays",
            Self::Sensors => e.group == "Sensors",
            Self::Inputs => e.group == "Inputs",
            Self::Actuators => e.group == "Actuators",
            Self::WirelessIo => e.group == "Wireless / I/O",
        }
    }
}

pub struct SimulatorPanel {
    snap: SimSnapshot,
    view_mode: SimViewMode,
    workspace_geom: WorkspaceGeom,
    bench_data: BenchData,
    bench_state: BenchStateData,
    bench_canvas: BenchCanvasState,
    code_state: SimCodeState,
    flash_target: FlashTarget,
    hw_inv: HardwareInventory,
    hw_serial: Option<HwSerialBridge>,
    hw_uart_text: String,
    hw_selected_port: Option<String>,
    last_hw_scan: Instant,
    last_board_id: String,
    repo_override: Option<PathBuf>,
    // Visual searchable Board Picker (840+ boards & bare IC packages across 20 architectures)
    board_catalog: Vec<BoardCatalogEntry>,
    board_catalog_loaded: bool,
    board_catalog_loading: bool,
    board_catalog_from_api: bool,
    fleet_summary: Option<FleetSummary>,
    board_picker_open: bool,
    board_picker_query: String,
    board_picker_filter: BoardFilter,
    board_picker_vendor: String,
    board_picker_focus_req: bool,
    board_thumbs: HashMap<String, TextureHandle>,
    board_thumbs_requested: std::collections::HashSet<String>,
    // Visual searchable 38-Click Picker
    click_catalog: Vec<ClickCatalogEntry>,
    click_picker_open: bool,
    click_picker_slot: String,
    click_picker_query: String,
    click_picker_filter: ClickFilter,
    click_picker_focus_req: bool,
    click_thumbs: HashMap<String, TextureHandle>,
    click_thumbs_requested: std::collections::HashSet<String>,
    // Microchip 3,790-part Parametric & Lowest-Power Advisor modal
    advisor_open: bool,
    advisor_query: String,
    advisor_arch: String,
    advisor_ultra_low: bool,
    advisor_sim_only: bool,
    advisor_compare_dev: Option<String>,
    advisor_focus_req: bool,
    advisor_power_tab: bool,
    power_battery_idx: usize,
    power_active_mhz: f64,
    power_active_ms: f64,
    power_period_s: f64,
    power_deep_sleep: bool,
    power_ext_active_ma: f64,
    power_ext_sleep_ua: f64,
    // Microchip DFP .atdf / .PIC Silicon Inspector modal (Pinout + Register Map)
    silicon_open: bool,
    silicon_device_input: String,
    silicon_device: Option<std::sync::Arc<jac_core::dfp::SiliconDevice>>,
    silicon_err: Option<String>,
    silicon_tab: u8, // 0 = Overview, 1 = Pinout, 2 = Registers
    silicon_filter: String,
    silicon_selected_module: String,
    owned_job: Option<std::sync::Arc<jac_core::job::ProcessJob>>,
    owned_pid: Option<u32>,
    stop_on_tab_close: bool,
    auto_boot_attempted: bool,
    live_poll: bool,
    show_inspector: bool,
    // VS Code-style resizable internal pane sizes
    inspector_w: f32,
    code_w: f32,
    uart_h: f32,
    split_bench_h: f32,
    span_ms: u64,
    uart_input: String,
    fault_pad: String,
    busy: bool,
    poll_inflight: bool,
    last_poll: Instant,
    oled_textures: HashMap<String, (u64, TextureHandle)>,
    control_drafts: HashMap<String, f64>,
    tx: Sender<SimMsg>,
    rx: Receiver<SimMsg>,
}

impl Default for SimulatorPanel {
    fn default() -> Self {
        let (tx, rx) = unbounded();
        Self {
            snap: SimSnapshot::default(),
            view_mode: SimViewMode::Bench,
            workspace_geom: WorkspaceGeom::default(),
            bench_data: BenchData::default(),
            bench_state: BenchStateData::default(),
            bench_canvas: BenchCanvasState::default(),
            code_state: SimCodeState::default(),
            flash_target: FlashTarget::Sim,
            hw_inv: HardwareInventory::default(),
            hw_serial: None,
            hw_uart_text: String::new(),
            hw_selected_port: None,
            last_hw_scan: Instant::now() - Duration::from_secs(10),
            last_board_id: String::new(),
            repo_override: None,
            board_catalog: Vec::new(),
            board_catalog_loaded: false,
            board_catalog_loading: false,
            board_catalog_from_api: false,
            fleet_summary: None,
            board_picker_open: false,
            board_picker_query: String::new(),
            board_picker_filter: BoardFilter::All,
            board_picker_vendor: "All".into(),
            board_picker_focus_req: false,
            board_thumbs: HashMap::new(),
            board_thumbs_requested: std::collections::HashSet::new(),
            click_catalog: Vec::new(),
            click_picker_open: false,
            click_picker_slot: "ext1".into(),
            click_picker_query: String::new(),
            click_picker_filter: ClickFilter::All,
            click_picker_focus_req: false,
            click_thumbs: HashMap::new(),
            click_thumbs_requested: std::collections::HashSet::new(),
            advisor_open: false,
            advisor_query: String::new(),
            advisor_arch: "All".into(),
            advisor_ultra_low: false,
            advisor_sim_only: false,
            advisor_compare_dev: None,
            advisor_focus_req: false,
            advisor_power_tab: false,
            power_battery_idx: 0,
            power_active_mhz: 12.0,
            power_active_ms: 5.0,
            power_period_s: 10.0,
            power_deep_sleep: false,
            power_ext_active_ma: 0.0,
            power_ext_sleep_ua: 0.0,
            silicon_open: false,
            silicon_device_input: String::new(),
            silicon_device: None,
            silicon_err: None,
            silicon_tab: 0,
            silicon_filter: String::new(),
            silicon_selected_module: String::new(),
            owned_job: None,
            owned_pid: None,
            stop_on_tab_close: true,
            auto_boot_attempted: false,
            live_poll: true,
            show_inspector: true,
            inspector_w: 276.0,
            code_w: 640.0,
            uart_h: 195.0,
            split_bench_h: 420.0,
            span_ms: 2000,
            uart_input: String::new(),
            fault_pad: "PA04".into(),
            busy: false,
            poll_inflight: false,
            last_poll: Instant::now() - Duration::from_secs(5),
            oled_textures: HashMap::new(),
            control_drafts: HashMap::new(),
            tx,
            rx,
        }
    }
}

impl Drop for SimulatorPanel {
    fn drop(&mut self) {
        self.stop_engine();
    }
}

fn find_pp_python() -> String {
    if let Ok(env_py) = std::env::var("PP_PYTHON") {
        if PathBuf::from(&env_py).is_file() {
            return env_py;
        }
    }
    #[cfg(windows)]
    {
        if let Some(home) = dirs::home_dir() {
            for ver in ["Python312", "Python313", "Python311"] {
                let cand = home
                    .join("AppData")
                    .join("Local")
                    .join("Programs")
                    .join("Python")
                    .join(ver)
                    .join("python.exe");
                if cand.is_file() {
                    return cand.to_string_lossy().into_owned();
                }
            }
        }
        "py".into()
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = dirs::home_dir() {
            let vpy = home.join("venvs/jac-mcp/bin/python");
            if vpy.is_file() {
                return vpy.to_string_lossy().into_owned();
            }
        }
        "python3".into()
    }
}

fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Dimensions `(w, h)` for Peripheral Pretender panel Clicks (`tools/pp_web/clicks.json`).
fn click_panel_dims(click_id: &str) -> Option<(usize, usize)> {
    match click_id {
        "oledc" => Some((96, 96)),
        "oledb" | "oledw" => Some((96, 39)),
        "lcdmini" => Some((296, 82)),
        _ => None,
    }
}

/// Decode Peripheral Pretender's base64 big-endian RGB565 framebuffer into an egui ColorImage.
fn decode_rgb565_frame(b64: &str, w: usize, h: usize) -> Option<ColorImage> {
    let raw = B64.decode(b64.as_bytes()).ok()?;
    let expected = w * h * 2;
    if raw.len() < expected {
        return None;
    }
    let mut pixels = Vec::with_capacity(w * h);
    for i in 0..(w * h) {
        let v = u16::from_be_bytes([raw[i * 2], raw[i * 2 + 1]]);
        let r = (((v >> 11) & 0x1f) as u32 * 255 / 31) as u8;
        let g = (((v >> 5) & 0x3f) as u32 * 255 / 63) as u8;
        let b = ((v & 0x1f) as u32 * 255 / 31) as u8;
        pixels.push(Color32::from_rgb(r, g, b));
    }
    Some(ColorImage {
        size: [w, h],
        pixels,
    })
}

/// Minimal RFC 6455 loopback snapshot client to fetch live `workspace`, `bench`, `benchstate`,
/// and `clickstate` (OLED frames + LED rings) from `ws://127.0.0.1:8080/ws`.
async fn fetch_ws_bundle(need_workspace: bool) -> WsBundle {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut out = WsBundle::default();
    let Ok(Ok(mut stream)) = tokio::time::timeout(
        Duration::from_millis(400),
        tokio::net::TcpStream::connect("127.0.0.1:8080"),
    )
    .await
    else {
        return out;
    };

    let req = "GET /ws HTTP/1.1\r\n\
               Host: 127.0.0.1:8080\r\n\
               Upgrade: websocket\r\n\
               Connection: Upgrade\r\n\
               Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
               Sec-WebSocket-Version: 13\r\n\r\n";
    if stream.write_all(req.as_bytes()).await.is_err() {
        return out;
    }

    // Read HTTP 101 response header up to \r\n\r\n
    let mut hdr = Vec::with_capacity(512);
    let mut b = [0u8; 1];
    let deadline = tokio::time::Instant::now() + Duration::from_millis(650);
    while hdr.len() < 4096 {
        let Ok(Ok(n)) = tokio::time::timeout_at(deadline, stream.read(&mut b)).await else {
            return out;
        };
        if n == 0 {
            return out;
        }
        hdr.push(b[0]);
        if hdr.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    if !String::from_utf8_lossy(&hdr).contains("101") {
        return out;
    }

    // Read initial snapshot frames (`workspace`, `bench`, `benchstate`, `clickstate`)
    let mut msg_buf = Vec::new();
    for _ in 0..32 {
        let mut h2 = [0u8; 2];
        if tokio::time::timeout_at(deadline, stream.read_exact(&mut h2))
            .await
            .map(|r| r.is_ok())
            != Ok(true)
        {
            break;
        }
        let fin = (h2[0] & 0x80) != 0;
        let opcode = h2[0] & 0x0f;
        let masked = (h2[1] & 0x80) != 0;
        let len7 = (h2[1] & 0x7f) as u64;
        let payload_len = if len7 == 126 {
            let mut ext = [0u8; 2];
            if tokio::time::timeout_at(deadline, stream.read_exact(&mut ext))
                .await
                .map(|r| r.is_ok())
                != Ok(true)
            {
                break;
            }
            u16::from_be_bytes(ext) as u64
        } else if len7 == 127 {
            let mut ext = [0u8; 8];
            if tokio::time::timeout_at(deadline, stream.read_exact(&mut ext))
                .await
                .map(|r| r.is_ok())
                != Ok(true)
            {
                break;
            }
            u64::from_be_bytes(ext)
        } else {
            len7
        };
        if payload_len > 6_000_000 {
            break;
        }
        let mut mask = [0u8; 4];
        if masked
            && tokio::time::timeout_at(deadline, stream.read_exact(&mut mask))
                .await
                .map(|r| r.is_ok())
                != Ok(true)
        {
            break;
        }
        let mut payload = vec![0u8; payload_len as usize];
        if payload_len > 0
            && tokio::time::timeout_at(deadline, stream.read_exact(&mut payload))
                .await
                .map(|r| r.is_ok())
                != Ok(true)
        {
            break;
        }
        if masked {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
        }
        if opcode == 0x8 {
            break; // Close frame
        }
        if opcode == 0x1 || opcode == 0x0 {
            msg_buf.extend_from_slice(&payload);
            if fin {
                if let Ok(val) = serde_json::from_slice::<Value>(&msg_buf) {
                    match val.get("type").and_then(|x| x.as_str()).unwrap_or("") {
                        "workspace" => {
                            if need_workspace {
                                out.workspace = Some(parse_workspace(&val));
                            }
                        }
                        "bench" => {
                            out.bench = Some(parse_bench(&val));
                        }
                        "benchstate" => {
                            out.benchstate = Some(parse_benchstate(&val));
                        }
                        "clickstate" => {
                            if let Some(obj) = val.get("state").and_then(|x| x.as_object()) {
                                for (k, v) in obj {
                                    out.click_state.insert(k.clone(), v.clone());
                                }
                            }
                            break;
                        }
                        _ => {}
                    }
                }
                msg_buf.clear();
            }
        }
    }
    out
}

fn find_pp_repo(override_path: Option<&PathBuf>) -> Option<PathBuf> {
    let mut cands = Vec::new();
    if let Ok(env_p) = std::env::var("PERIPHERAL_PRETENDER_DIR") {
        if !env_p.trim().is_empty() {
            cands.push(PathBuf::from(env_p));
        }
    }
    if let Some(p) = override_path {
        if !p.as_os_str().is_empty() {
            cands.push(p.clone());
        }
    }
    // Prefer the primary 840-board / 3,196-chip Desktop/Projects/Peripheral Pretender repo
    // ahead of older worktrees such as E:\pp-wt\jac-renode.
    if let Some(home) = dirs::home_dir() {
        cands.push(home.join("Projects").join("Peripheral Pretender"));
        cands.push(home.join("Projects").join("peripheral-pretender"));
        cands.push(home.join("Desktop").join("Projects").join("Peripheral Pretender"));
        cands.push(home.join("Desktop").join("Projects").join("peripheral-pretender"));
    }
    cands.push(PathBuf::from("/vault/Projects/Peripheral Pretender"));
    cands.push(PathBuf::from(r"E:\pp-wt\jac-renode"));
    cands
        .into_iter()
        .find(|p| p.join("tools").join("pp_web").join("server.py").is_file())
}

fn find_renode_exe() -> Option<PathBuf> {
    if let Ok(env_r) = std::env::var("PP_RENODE") {
        let p = PathBuf::from(env_r);
        if p.is_file() {
            return Some(p);
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = dirs::home_dir() {
            for cand in [
                home.join(".local/bin/renode"),
                home.join("Applications/renode/renode"),
            ] {
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        for sys_cand in ["/usr/local/bin/renode", "/usr/bin/renode", "/opt/renode/renode"] {
            let p = PathBuf::from(sys_cand);
            if p.is_file() {
                return Some(p);
            }
        }
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let p = dir.join("renode");
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    let root = PathBuf::from(r"C:\pp\renode");
    if let Ok(rd) = std::fs::read_dir(&root) {
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        dirs.reverse();
        for d in dirs {
            let exe = d.join("renode.exe");
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

fn parse_snapshot(
    bench: &Value,
    uart: Option<&Value>,
    timeline: Option<&Value>,
    ws: WsBundle,
    span_ms: u64,
) -> SimSnapshot {
    let selected_twin = bench.get("selected").and_then(|x| x.as_str()).map(|s| s.to_string());
    let mut boards = Vec::new();
    if let Some(arr) = bench.get("boards").and_then(|x| x.as_array()) {
        for b in arr {
            let key = b.get("key").and_then(|x| x.as_str()).unwrap_or("b1").to_string();
            let board_id = b
                .get("board")
                .and_then(|x| x.as_str())
                .or_else(|| b.get("board_id").and_then(|x| x.as_str()))
                .unwrap_or("none")
                .to_string();
            let machine = b
                .get("machine")
                .and_then(|x| x.as_str())
                .unwrap_or("pic32cm-mc00-cpro")
                .to_string();
            let firmware_raw = b
                .get("firmware")
                .and_then(|x| x.as_str())
                .or_else(|| b.get("elf").and_then(|x| x.as_str()))
                .unwrap_or("(no firmware)");
            let firmware = std::path::Path::new(firmware_raw)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(firmware_raw)
                .to_string();
            let running = b
                .get("running")
                .and_then(|x| x.as_bool())
                .or_else(|| b.get("status").and_then(|x| x.as_str()).map(|s| s == "running"))
                .unwrap_or(false);
            let engine = b
                .get("engine")
                .and_then(|x| x.as_str())
                .unwrap_or("renode")
                .to_string();
            let engines: Vec<String> = b
                .get("engines")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_else(|| vec![engine.clone()]);
            let mut leds = Vec::new();
            let mut leds_raw = HashMap::new();
            if let Some(larr) = b.get("leds").and_then(|x| x.as_array()) {
                for l in larr {
                    let id = l.get("id").and_then(|x| x.as_str()).unwrap_or("LED");
                    let pin = l.get("pin").and_then(|x| x.as_str()).unwrap_or("");
                    let label = if pin.is_empty() { id.to_string() } else { format!("{id} ({pin})") };
                    let on = l.get("on").and_then(|x| x.as_bool()).unwrap_or(false);
                    leds.push((label, on));
                    leds_raw.insert(id.to_string(), on);
                }
            } else if let Some(obj) = b.get("leds").and_then(|x| x.as_object()) {
                for (k, v) in obj {
                    let on = v.as_bool().unwrap_or_else(|| v.as_f64().unwrap_or(0.0) > 0.2);
                    leds.push((k.clone(), on));
                    leds_raw.insert(k.clone(), on);
                }
            }
            let mut clicks = Vec::new();
            if let Some(obj) = b.get("clicks").and_then(|x| x.as_object()) {
                for (slot, val) in obj {
                    let cname = val
                        .as_str()
                        .or_else(|| val.get("click").and_then(|x| x.as_str()))
                        .or_else(|| val.get("id").and_then(|x| x.as_str()))
                        .unwrap_or("empty");
                    clicks.push((slot.clone(), cname.to_string()));
                }
                clicks.sort_by(|a, b| a.0.cmp(&b.0));
            }
            let mut click_values: HashMap<String, HashMap<String, f64>> = HashMap::new();
            if let Some(cv_obj) = b.get("click_values").and_then(|x| x.as_object()) {
                for (slot, map_v) in cv_obj {
                    if let Some(kv) = map_v.as_object() {
                        let mut inner = HashMap::new();
                        for (k, v) in kv {
                            if let Some(num) = v.as_f64() {
                                inner.insert(k.clone(), num);
                            }
                        }
                        click_values.insert(slot.clone(), inner);
                    }
                }
            }
            let mut faults = Vec::new();
            if let Some(farr) = b.get("faults").and_then(|x| x.as_array()) {
                for f in farr {
                    let desc = if let Some(k) = f.get("kind").and_then(|x| x.as_str()) {
                        let pad = f.get("pad").and_then(|x| x.as_str()).unwrap_or("");
                        format!("{k} {pad}").trim().to_string()
                    } else {
                        f.to_string()
                    };
                    faults.push(desc);
                }
            }
            boards.push(SimBoardInfo {
                key,
                board_id,
                machine,
                firmware,
                _engine: engine,
                _engines: engines,
                running,
                leds,
                leds_raw,
                clicks,
                click_values,
                faults,
            });
        }
    }

    let str_vec = |k: &str| -> Vec<String> {
        bench
            .get(k)
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default()
    };

    let uart_text = uart
        .and_then(|u| u.get("text"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();

    let mut rows = Vec::new();
    let timeline_available = timeline
        .and_then(|t| t.get("available"))
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let mut actual_span_ms = span_ms as f64;
    if let Some(tl) = timeline {
        let t0 = tl.get("t0").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let t1 = tl.get("t1").and_then(|x| x.as_f64()).unwrap_or(1.0);
        let denom = (t1 - t0).max(1.0);
        if t1 > t0 {
            actual_span_ms = (t1 - t0) / 1_000_000.0;
        }
        if let Some(rarr) = tl.get("rows").and_then(|x| x.as_array()) {
            for r in rarr {
                let label = r
                    .get("label")
                    .or_else(|| r.get("name"))
                    .or_else(|| r.get("id"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("sig")
                    .to_string();
                let kind = r
                    .get("kind")
                    .and_then(|x| x.as_str())
                    .unwrap_or("pad")
                    .to_string();
                let mut spans: Vec<(f32, f32, u8, String)> = Vec::new();

                // Peripheral Pretender native `data` schema (tools/pp_web/timeline.py)
                if let Some(data) = r.get("data").and_then(|x| x.as_object()) {
                    if kind == "pad" {
                        let init_lv = data.get("level").and_then(|x| x.as_u64()).map(|v| if v > 0 { 1u8 } else { 0u8 });
                        let edges = data.get("edges").and_then(|x| x.as_array());
                        let mut cur_t = t0;
                        let mut cur_lv = init_lv;
                        if let Some(earr) = edges {
                            for e in earr {
                                if let (Some(et), Some(ev)) = (
                                    e.get(0).and_then(|x| x.as_f64()),
                                    e.get(1).and_then(|x| x.as_u64()),
                                ) {
                                    let next_lv = if ev > 0 { 1u8 } else { 0u8 };
                                    if let Some(lv) = cur_lv {
                                        if et > cur_t {
                                            spans.push((((cur_t - t0) / denom) as f32, ((et - t0) / denom) as f32, lv, String::new()));
                                        }
                                    }
                                    cur_t = et;
                                    cur_lv = Some(next_lv);
                                }
                            }
                        }
                        if let Some(lv) = cur_lv {
                            spans.push((((cur_t - t0) / denom) as f32, 1.0, lv, String::new()));
                        }
                        if let Some(barr) = data.get("busy").and_then(|x| x.as_array()) {
                            for b in barr {
                                if let (Some(b0), Some(b1)) = (
                                    b.get(0).and_then(|x| x.as_f64()),
                                    b.get(1).and_then(|x| x.as_f64()),
                                ) {
                                    spans.push((((b0 - t0) / denom) as f32, ((b1 - t0) / denom) as f32, 3, "PWM/TOG".into()));
                                }
                            }
                        }
                    } else if matches!(kind.as_str(), "uart" | "spi" | "i2c") {
                        if let Some(items) = data.get("items").and_then(|x| x.as_array()) {
                            for it in items {
                                let a = it.get("t").and_then(|x| x.as_f64()).unwrap_or(t0);
                                let b = it.get("end").and_then(|x| x.as_f64()).unwrap_or(a + denom * 0.01);
                                let txt = if let Some(t) = it.get("text").and_then(|x| x.as_str()) {
                                    t.trim().chars().take(22).collect::<String>()
                                } else if let Some(cnt) = it.get("count").and_then(|x| x.as_u64()) {
                                    format!("{cnt}x")
                                } else if let Some(mosi) = it.get("mosi").and_then(|x| x.as_array()) {
                                    format!("{}B", mosi.len())
                                } else {
                                    kind.to_uppercase()
                                };
                                spans.push((((a - t0) / denom) as f32, ((b - t0) / denom) as f32, 2, txt));
                            }
                        }
                    } else if kind == "irq" {
                        if let Some(sarr) = data.get("spans").and_then(|x| x.as_array()) {
                            for s in sarr {
                                let a = s.get(0).and_then(|x| x.as_f64()).unwrap_or(t0);
                                let b = s.get(1).and_then(|x| x.as_f64()).unwrap_or(t1);
                                spans.push((((a - t0) / denom) as f32, ((b - t0) / denom) as f32, 2, "IRQ".into()));
                            }
                        }
                    }
                } else if let Some(segs) = r.get("segments").or_else(|| r.get("spans")).and_then(|x| x.as_array()) {
                    for s in segs {
                        let a = s.get("t0").or_else(|| s.get(0)).and_then(|x| x.as_f64()).unwrap_or(t0);
                        let b = s.get("t1").or_else(|| s.get(1)).and_then(|x| x.as_f64()).unwrap_or(a);
                        let lv = s
                            .get("v")
                            .or_else(|| s.get("level"))
                            .or_else(|| s.get(2))
                            .and_then(|x| x.as_u64())
                            .unwrap_or(1) as u8;
                        let txt = s
                            .get("text")
                            .or_else(|| s.get("label"))
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string();
                        spans.push((((a - t0) / denom) as f32, ((b - t0) / denom) as f32, lv, txt));
                    }
                }
                rows.push(TimelineRow { label, kind, spans });
            }
        }
    }

    let status = if let Some(b) = boards.first() {
        format!(
            "Live :8080 · {} ({}{})",
            b.board_id,
            if b.running { "running" } else { "ready" },
            if timeline_available { " · trace" } else { "" }
        )
    } else {
        "Live :8080 · Pick a Template or Board".into()
    };

    SimSnapshot {
        connected: true,
        boards,
        selected_twin,
        board_types: str_vec("board_types"),
        clicks: str_vec("clicks"),
        templates: str_vec("templates"),
        uart_text,
        timeline_available,
        timeline_span_ms: actual_span_ms,
        rows,
        click_state: ws.click_state,
        workspace: ws.workspace,
        bench: ws.bench,
        benchstate: ws.benchstate,
        status,
    }
}

impl SimulatorPanel {
    pub fn trigger_refresh(&mut self, egui_ctx: egui::Context) {
        self.poll_once(egui_ctx);
    }

    pub fn open_code_studio(&mut self) {
        self.view_mode = SimViewMode::Code;
        self.bench_canvas.fitted = false;
    }

    pub fn set_view_mode(&mut self, mode: &str) {
        self.view_mode = match mode.trim().to_ascii_lowercase().as_str() {
            "bench" => SimViewMode::Bench,
            "code" | "studio" => SimViewMode::Code,
            "split" => SimViewMode::Split,
            "trace" | "wave" | "waveform" => SimViewMode::Trace,
            _ => self.view_mode,
        };
        self.bench_canvas.fitted = false;
    }

    pub fn set_studio_code(&mut self, code: String) {
        self.code_state.code = code;
        self.code_state.last_build = None;
        self.code_state.persist();
        self.view_mode = SimViewMode::Code;
    }

    pub fn select_sketch_by_id(&mut self, id: &str) {
        let q = id.trim().to_ascii_lowercase();
        if let Some(tpl) = crate::sim_code::SKETCHES
            .iter()
            .find(|s| s.id.eq_ignore_ascii_case(&q) || s.title.to_ascii_lowercase().contains(&q))
        {
            self.code_state.select_sketch(tpl);
            self.view_mode = SimViewMode::Code;
        }
    }

    /// Resolve a board by exact ID or fuzzy human name (e.g. `"SAM D21 Nano"`, `"ev15n46a"`, `"samd21"`)
    /// and switch the live simulator cleanly to it.
    pub fn select_board_fuzzy(&mut self, egui_ctx: egui::Context, query: &str) {
        self.ensure_board_catalog_async(Some(egui_ctx.clone()), false);
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return;
        }
        // If the query explicitly names a PIC32/SAM/AVR/dsPIC silicon part without a direct board ID hit,
        // prefer matching that silicon family first (e.g. "Curiosity Nano" while inspecting PIC32CM -> PIC32CM board
        // or synthesize bare chip) rather than falling back to the 8-bit ATmega4809 default.
        let active_sil_hint = self
            .silicon_device
            .as_ref()
            .map(|d| d.name.to_ascii_lowercase())
            .unwrap_or_default();
        let family_prefix = ["pic32cm", "pic32cz", "pic32mz", "pic32mx", "same5", "samd5", "samd21", "samc21", "dspic33"]
            .into_iter()
            .find(|p| q.contains(p))
            .or_else(|| {
                if q.contains("curiosity") && !q.contains("avr") && !q.contains("atmega") {
                    ["pic32cm", "pic32cz", "same5", "samd5", "samd21", "samc21"]
                        .into_iter()
                        .find(|p| active_sil_hint.contains(p))
                } else {
                    None
                }
            });

        let resolved = self
            .board_catalog
            .iter()
            .find(|e| e.id.eq_ignore_ascii_case(&q) || e.machine.eq_ignore_ascii_case(&q))
            .or_else(|| {
                family_prefix.and_then(|fp| {
                    self.board_catalog.iter().find(|e| {
                        let hay = format!("{} {} {} {} {}", e.name, e.id, e.machine, e.device, e.part)
                            .to_ascii_lowercase();
                        hay.contains(fp)
                    })
                })
            })
            .or_else(|| {
                let words: Vec<&str> = q.split_whitespace().collect();
                self.board_catalog.iter().find(|e| {
                    let hay = format!("{} {} {} {} {} {}", e.name, e.id, e.machine, e.device, e.part, e.vendor)
                        .to_ascii_lowercase();
                    words.iter().all(|w| hay.contains(w))
                })
            })
            .map(|e| e.id.clone());

        if let Some(id) = resolved {
            self.select_board(egui_ctx, &id);
        } else if family_prefix.is_some() && !active_sil_hint.is_empty() && q.contains("curiosity") {
            let synth_dev = active_sil_hint.clone();
            self.synthesize_and_select_chip(egui_ctx, &synth_dev);
        } else {
            self.select_board(egui_ctx, query.trim());
        }
    }

    pub fn open_board_picker(&mut self) {
        self.ensure_board_catalog_async(None, false);
        self.click_picker_open = false;
        self.board_picker_open = true;
        self.board_picker_focus_req = true;
    }

    pub fn open_click_picker(&mut self, slot: Option<&str>) {
        self.ensure_board_catalog_async(None, false);
        self.board_picker_open = false;
        if let Some(s) = slot {
            self.click_picker_slot = s.to_string();
        } else if let Some(first_slot) = self
            .snap
            .boards
            .first()
            .and_then(|b| b.clicks.first().map(|(s, _)| s.clone()))
        {
            self.click_picker_slot = first_slot;
        } else if self.click_picker_slot.is_empty() {
            self.click_picker_slot = "ext1".into();
        }
        self.click_picker_open = true;
        self.click_picker_focus_req = true;
    }

    pub fn synthesize_and_select_chip(&mut self, egui_ctx: egui::Context, device: &str) {
        let dev = device.trim();
        if dev.is_empty() {
            return;
        }
        self.board_picker_open = false;
        self.advisor_open = false;
        self.silicon_open = false;
        self.click_picker_open = false;
        self.board_catalog_loaded = false;
        self.board_catalog_from_api = false;
        self.workspace_geom.board = None;
        self.bench_canvas.fitted = false;
        self.oled_textures.clear();
        self.code_state.last_build = None;
        self.snap.uart_text.clear();
        self.snap.status = format!("Synthesizing {} from local Microchip DFP...", dev.to_ascii_uppercase());
        self.send_request(egui_ctx, json!({ "type": "synthesize-chip", "device": dev }));
    }

    pub fn select_board(&mut self, egui_ctx: egui::Context, board_id: &str) {
        self.ensure_board_catalog_async(Some(egui_ctx.clone()), false);
        self.board_picker_open = false;
        self.workspace_geom.board = None;
        self.bench_canvas.fitted = false;
        self.oled_textures.clear();
        self.code_state.last_build = None;
        self.snap.uart_text.clear();
        let entry_opt = self
            .board_catalog
            .iter()
            .find(|e| e.id.eq_ignore_ascii_case(board_id))
            .cloned();
        let pretty = entry_opt
            .as_ref()
            .map(|e| e.short_name.clone())
            .unwrap_or_else(|| board_id.to_string());
        // Auto-load architecture-native starter C sketch for AVR / PIC16 / PIC18 / PIC24 / PIC32M boards
        if let Some(repo) = find_pp_repo(self.repo_override.as_ref()) {
            let mach = entry_opt.as_ref().map(|e| e.machine.as_str()).unwrap_or(board_id);
            if let Some(bmk) = resolve_board_mk(&repo, mach).or_else(|| resolve_board_mk(&repo, board_id)) {
                if let Some((sid, title, code)) = load_arch_starter_sketch(&repo, &bmk) {
                    self.code_state.sketch_id = sid;
                    self.code_state.sketch_title = title;
                    self.code_state.code = code;
                }
            }
        }
        self.snap.status = format!("Switching board to {pretty}...");
        self.send_request(egui_ctx, json!({ "type": "select-board", "board": board_id }));
    }

    /// Load the 840+ board catalog + Click catalog off the UI thread on our shared runtime.
    /// Queries `GET /api/boards` + `GET /api/fleet/summary` when `:8080` is reachable,
    /// falling back seamlessly to local `tools/pp_web/boards/*/board.json` when offline.
    fn ensure_board_catalog_async(&mut self, egui_ctx: Option<egui::Context>, force_api: bool) {
        if self.board_catalog_loading {
            return;
        }
        if self.board_catalog_loaded && (!force_api || self.board_catalog_from_api) {
            return;
        }
        let Some(rt) = shared_rt() else {
            return;
        };
        self.board_catalog_loading = true;
        let tx = self.tx.clone();
        let repo_override = self.repo_override.clone();
        rt.spawn(async move {
            let repo = find_pp_repo(repo_override.as_ref());
            let mut api_boards: Option<Value> = None;
            let mut fleet: Option<FleetSummary> = None;

            if let Some(client) = shared_http() {
                if let Ok(r) = client
                    .get(format!("{SIM_URL}/api/boards"))
                    .timeout(Duration::from_millis(1800))
                    .send()
                    .await
                {
                    if r.status().is_success() {
                        api_boards = r.json::<Value>().await.ok();
                    }
                }
                if let Ok(fr) = client
                    .get(format!("{SIM_URL}/api/fleet/summary"))
                    .timeout(Duration::from_millis(1200))
                    .send()
                    .await
                {
                    if fr.status().is_success() {
                        if let Ok(fv) = fr.json::<Value>().await {
                            fleet = Some(FleetSummary {
                                boards: fv.get("boards").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                                vendors: fv.get("vendors").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                                architectures: fv.get("architectures").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                                verified_chips: fv.get("verified_chips").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                                _clicks_modeled: fv.get("clicks_modeled").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                                _carriers_and_wings: fv.get("carriers_and_wings").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                            });
                        }
                    }
                }
            }

            let from_api = api_boards.is_some();
            let repo_for_blocking = repo.clone();
            let (boards, clicks) = tokio::task::spawn_blocking(move || {
                let mut boards = if let Some(ref val) = api_boards {
                    load_board_catalog_from_api(val, repo_for_blocking.as_deref())
                } else {
                    Vec::new()
                };
                if boards.is_empty() {
                    if let Some(ref r) = repo_for_blocking {
                        boards = load_board_catalog(r);
                    }
                }
                let clicks = repo_for_blocking
                    .as_deref()
                    .map(load_click_catalog)
                    .unwrap_or_default();
                (boards, clicks)
            })
            .await
            .unwrap_or_default();

            let _ = tx.send(SimMsg::CatalogLoaded {
                boards,
                clicks,
                fleet,
                from_api,
            });
            if let Some(ctx) = egui_ctx {
                ctx.request_repaint();
            }
        });
    }

    fn active_board_display_name(&self) -> String {
        let cur_id = self
            .snap
            .boards
            .first()
            .map(|b| b.board_id.as_str())
            .unwrap_or("");
        if !cur_id.is_empty() {
            if let Some(e) = self.board_catalog.iter().find(|e| e.id.eq_ignore_ascii_case(cur_id)) {
                return e.short_name.clone();
            }
            return cur_id.to_string();
        }
        "Select Board".to_string()
    }

    fn active_board_device_name(&self) -> String {
        let cur_id = self
            .snap
            .boards
            .first()
            .map(|b| b.board_id.as_str())
            .unwrap_or("");
        if !cur_id.is_empty() {
            if let Some(e) = self.board_catalog.iter().find(|e| e.id.eq_ignore_ascii_case(cur_id)) {
                if !e.device.trim().is_empty() {
                    return e.device.clone();
                }
            }
            return cur_id.to_string();
        }
        "PIC32CM1216MC00048".to_string()
    }

    pub fn open_part_advisor(&mut self, compare_device: Option<String>) {
        self.silicon_open = false;
        self.advisor_open = true;
        self.advisor_power_tab = false;
        self.advisor_focus_req = true;
        if let Some(dev) = compare_device {
            if !dev.trim().is_empty() {
                self.advisor_compare_dev = Some(dev);
            }
        }
    }

    pub fn open_power_budget(&mut self, compare_device: Option<String>) {
        self.silicon_open = false;
        self.advisor_open = true;
        self.advisor_power_tab = true;
        let dev = compare_device
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.active_board_device_name());
        self.advisor_compare_dev = Some(dev);
    }

    pub fn open_silicon_inspector(
        &mut self,
        device: Option<String>,
        tab: Option<&str>,
        filter: Option<String>,
    ) {
        self.advisor_open = false;
        self.board_picker_open = false;
        self.click_picker_open = false;
        self.silicon_open = true;
        if let Some(t) = tab {
            self.silicon_tab = match t.trim().to_ascii_lowercase().as_str() {
                "pinout" | "pins" | "pinmux" => 1,
                "registers" | "regs" | "sfr" => 2,
                _ => 0,
            };
        }
        if let Some(f) = filter {
            self.silicon_filter = f;
        }
        let dev_name = device
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.active_board_device_name());
        self.load_silicon_for_modal(&dev_name);
    }

    fn load_silicon_for_modal(&mut self, dev_name: &str) {
        self.silicon_device_input = dev_name.to_string();
        match jac_core::dfp::load_silicon_device(dev_name) {
            Ok(dev) => {
                if self.silicon_selected_module.is_empty()
                    || !dev
                        .register_groups
                        .iter()
                        .any(|g| g.name == self.silicon_selected_module)
                {
                    // Prefer PM / SUPC / ADC / first module
                    self.silicon_selected_module = dev
                        .register_groups
                        .iter()
                        .find(|g| matches!(g.name.as_str(), "PM" | "SUPC" | "POWER_PMD" | "ADC" | "ADCON0"))
                        .or_else(|| dev.register_groups.first())
                        .map(|g| g.name.clone())
                        .unwrap_or_default();
                }
                self.silicon_device = Some(dev);
                self.silicon_err = None;
            }
            Err(e) => {
                self.silicon_device = None;
                self.silicon_err = Some(e.to_string());
            }
        }
    }

    fn open_datasheet_for_device(&mut self, egui_ctx: egui::Context, dev: String) {
        self.snap.status = format!("Resolving Microchip datasheet for {dev}...");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            match jac_core::pdf::resolve_or_download_datasheet(&dev) {
                Ok(path) => {
                    let _ = tx.send(SimMsg::DatasheetReady(path));
                }
                Err(e) => {
                    let _ = tx.send(SimMsg::Status(format!("Datasheet lookup failed for {dev}: {e}")));
                }
            }
            egui_ctx.request_repaint();
        });
    }

    fn open_active_board_datasheet(&mut self, egui_ctx: egui::Context) {
        let dev = self.active_board_device_name();
        self.open_datasheet_for_device(egui_ctx, dev);
    }

    pub fn export_bench_to_pcb(&mut self, egui_ctx: egui::Context) {
        self.snap.status = "Importing live bench system into KiCad 10 PCB & 2-layer autorouting...".into();
        let tx = self.tx.clone();
        let sim_url = SIM_URL.to_string();
        std::thread::spawn(move || {
            let res = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("{e}"))
                .and_then(|rt| {
                    rt.block_on(async {
                        let http = reqwest::Client::builder()
                            .timeout(Duration::from_secs(60))
                            .build()
                            .map_err(|e| format!("{e}"))?;
                        jac_core::agent::import_sim_bench_to_pcb(&http, &sim_url, true, true, true).await
                    })
                });
            match res {
                Ok(v) => {
                    let dev = v.get("device").and_then(|x| x.as_str()).unwrap_or("Bench");
                    let fp = v.get("mcu_footprint").and_then(|x| x.as_str()).unwrap_or("");
                    let comps = v.get("components").and_then(|x| x.as_u64()).unwrap_or(0);
                    let nets = v.get("wired_nets").and_then(|x| x.as_u64()).unwrap_or(0);
                    let tracks = v.get("tracks").and_then(|x| x.as_u64()).unwrap_or(0);
                    let vias = v.get("vias").and_then(|x| x.as_u64()).unwrap_or(0);
                    let summary = format!(
                        "⚡ Exported {dev} ({fp}) → KiCad 10 PCB: {comps} parts, {nets} nets, {tracks} segs, {vias} vias"
                    );
                    let _ = tx.send(SimMsg::PcbDropped(summary));
                }
                Err(e) => {
                    let _ = tx.send(SimMsg::Status(format!("Bench → PCB failed: {e}")));
                }
            }
            egui_ctx.request_repaint();
        });
    }

    fn drop_device_to_pcb(&mut self, egui_ctx: egui::Context, dev: String) {
        self.snap.status = format!("Dropping {dev} starter circuit to KiCad PCB...");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| anyhow::anyhow!("{e}"))
                .and_then(|rt| {
                    rt.block_on(async {
                        let http = reqwest::Client::builder()
                            .timeout(Duration::from_secs(30))
                            .build()?;
                        jac_core::agent::drop_microchip_mcu_to_pcb(&http, &dev, true, true).await
                    })
                });
            match res {
                Ok(summary) => {
                    let _ = tx.send(SimMsg::PcbDropped(summary));
                }
                Err(e) => {
                    let _ = tx.send(SimMsg::Status(format!("Drop to PCB failed: {e}")));
                }
            }
            egui_ctx.request_repaint();
        });
    }

    fn request_board_thumb(&mut self, egui_ctx: egui::Context, id: String, path: PathBuf) {
        if self.board_thumbs.contains_key(&id) || self.board_thumbs_requested.contains(&id) {
            return;
        }
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        {
            self.board_thumbs_requested.insert(id);
            return;
        }
        if THUMB_INFLIGHT.load(Ordering::Relaxed) >= MAX_CONCURRENT_THUMBS {
            return;
        }
        let Some(rt) = shared_rt() else { return };
        self.board_thumbs_requested.insert(id.clone());
        THUMB_INFLIGHT.fetch_add(1, Ordering::Relaxed);
        let tx = self.tx.clone();
        rt.spawn_blocking(move || {
            let decoded = image::open(&path).ok().map(|dyn_img| {
                let thumb = dyn_img.thumbnail(240, 140);
                let rgba = thumb.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
            });
            THUMB_INFLIGHT.fetch_sub(1, Ordering::Relaxed);
            if let Some(color_img) = decoded {
                let _ = tx.send(SimMsg::BoardThumbLoaded(id, color_img));
            }
            egui_ctx.request_repaint();
        });
    }

    fn request_click_thumb(&mut self, egui_ctx: egui::Context, id: String, path: PathBuf) {
        if self.click_thumbs.contains_key(&id) || self.click_thumbs_requested.contains(&id) {
            return;
        }
        if path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
        {
            self.click_thumbs_requested.insert(id);
            return;
        }
        if THUMB_INFLIGHT.load(Ordering::Relaxed) >= MAX_CONCURRENT_THUMBS {
            return;
        }
        let Some(rt) = shared_rt() else { return };
        self.click_thumbs_requested.insert(id.clone());
        THUMB_INFLIGHT.fetch_add(1, Ordering::Relaxed);
        let tx = self.tx.clone();
        rt.spawn_blocking(move || {
            let decoded = image::open(&path).ok().map(|dyn_img| {
                let thumb = dyn_img.thumbnail(220, 130);
                let rgba = thumb.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
            });
            THUMB_INFLIGHT.fetch_sub(1, Ordering::Relaxed);
            if let Some(color_img) = decoded {
                let _ = tx.send(SimMsg::ClickThumbLoaded(id, color_img));
            }
            egui_ctx.request_repaint();
        });
    }

    pub fn trigger_build_and_flash(&mut self, egui_ctx: egui::Context) {
        let id = self.code_state.sketch_id.clone();
        let code = self.code_state.code.clone();
        self.build_and_flash(egui_ctx, id, code);
    }

    fn build_and_flash(&mut self, egui_ctx: egui::Context, sketch_id: String, code: String) {
        if self.code_state.building {
            return;
        }
        let Some(repo) = find_pp_repo(self.repo_override.as_ref()) else {
            self.code_state.last_build = Some(BuildOutcome {
                ok: false,
                elapsed_ms: 0,
                elf_path: None,
                mem: None,
                log: "Peripheral Pretender repo not found (set PERIPHERAL_PRETENDER_DIR)".into(),
                summary: "Repo not found".into(),
            });
            return;
        };
        let machine = self
            .snap
            .boards
            .first()
            .map(|b| {
                if resolve_board_mk(&repo, &b.machine).is_some() {
                    b.machine.clone()
                } else if resolve_board_mk(&repo, &b.board_id).is_some() {
                    b.board_id.clone()
                } else if !b.machine.is_empty() {
                    b.machine.clone()
                } else {
                    b.board_id.clone()
                }
            })
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "pic32cm-mc00-cpro".into());
        let target = self.flash_target;
        let hw_inv = self.hw_inv.clone();
        if matches!(target, FlashTarget::Usb | FlashTarget::Both) {
            // Release COM port briefly while programmer flashes the real chip
            self.hw_serial = None;
        }
        self.code_state.building = true;
        self.snap.status = format!("Compiling {sketch_id}.c...");
        let tx = self.tx.clone();
        let span_ms = self.span_ms;
        std::thread::spawn(move || {
            let mut outcome = compile_sketch(&repo, &machine, &sketch_id, &code);
            if outcome.ok {
                if let Some(ref elf_path) = outcome.elf_path {
                    let mut notes: Vec<String> = Vec::new();
                    let mut all_ok = true;

                    // 1. Flash to Simulator (:8080) if Sim or Both
                    if matches!(target, FlashTarget::Sim | FlashTarget::Both) {
                        match std::fs::read(elf_path) {
                            Ok(bytes) => {
                                if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
                                    rt.block_on(async {
                                        if let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(8)).build() {
                                            let url = format!("{SIM_URL}/api/firmware?name={sketch_id}.elf");
                                            match client.post(&url).body(bytes).send().await {
                                                Ok(r) if r.status().is_success() => {
                                                    notes.push(format!(
                                                        "Sim ({:.1}s)",
                                                        outcome.elapsed_ms as f64 / 1000.0
                                                    ));
                                                    tokio::time::sleep(Duration::from_millis(350)).await;
                                                    if let Ok(br) = client.get(format!("{SIM_URL}/api/bench")).send().await {
                                                        if let Ok(bench) = br.json::<Value>().await {
                                                            let uart = match client.get(format!("{SIM_URL}/api/uart?tail=4000")).send().await {
                                                                Ok(ur) => ur.json::<Value>().await.ok(),
                                                                Err(_) => None,
                                                            };
                                                            let ws = fetch_ws_bundle(false).await;
                                                            let snap = parse_snapshot(&bench, uart.as_ref(), None, ws, span_ms);
                                                            let _ = tx.send(SimMsg::Snapshot(snap));
                                                        }
                                                    }
                                                }
                                                Ok(r) => {
                                                    let txt = r.text().await.unwrap_or_default();
                                                    all_ok = false;
                                                    outcome.log = format!("{}\n\nSim flash error: {txt}", outcome.log);
                                                }
                                                Err(e) => {
                                                    all_ok = false;
                                                    outcome.log = format!("{}\n\nSim :8080 unreachable: {e}", outcome.log);
                                                }
                                            }
                                        }
                                    });
                                }
                            }
                            Err(e) => {
                                all_ok = false;
                                outcome.log = format!("Read ELF error: {e}");
                            }
                        }
                    }

                    // 2. Flash to real plugged-in USB hardware if Usb or Both
                    if matches!(target, FlashTarget::Usb | FlashTarget::Both) {
                        let device = resolve_board_mk(&repo, &machine)
                            .map(|b| b.device)
                            .unwrap_or_else(|| "pic32cm1216mc00048".into());
                        match flash_elf_to_hardware(elf_path, &device, &hw_inv) {
                            Ok(msg) => notes.push(format!("🔌 {msg}")),
                            Err(err) => {
                                all_ok = false;
                                outcome.log = format!("{}\n\nUSB Flash error: {err}", outcome.log);
                            }
                        }
                    }

                    outcome.ok = all_ok;
                    outcome.summary = if all_ok {
                        format!("Flashed {sketch_id}.elf → {}", notes.join(" + "))
                    } else if notes.is_empty() {
                        "Flash failed (see details below)".into()
                    } else {
                        format!("Partial flash: {} (see error)", notes.join(", "))
                    };
                }
            }
            let _ = tx.send(SimMsg::BuildFinished(outcome));
            egui_ctx.request_repaint();
        });
    }

    fn flash_elf_from_disk(&mut self, egui_ctx: egui::Context) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Firmware ELF", &["elf"])
            .pick_file()
        else {
            return;
        };
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("firmware.elf")
            .to_string();
        let Ok(bytes) = std::fs::read(&path) else {
            self.snap.status = format!("Could not read {}", path.display());
            return;
        };
        self.snap.status = format!("Flashing {fname}...");
        let tx = self.tx.clone();
        let span_ms = self.span_ms;
        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            rt.block_on(async move {
                let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(8)).build() else { return };
                let url = format!("{SIM_URL}/api/firmware?name={fname}");
                match client.post(&url).body(bytes).send().await {
                    Ok(r) if r.status().is_success() => {
                        tokio::time::sleep(Duration::from_millis(350)).await;
                        if let Ok(br) = client.get(format!("{SIM_URL}/api/bench")).send().await {
                            if let Ok(bench) = br.json::<Value>().await {
                                let uart = match client.get(format!("{SIM_URL}/api/uart?tail=4000")).send().await {
                                    Ok(ur) => ur.json::<Value>().await.ok(),
                                    Err(_) => None,
                                };
                                let ws = fetch_ws_bundle(false).await;
                                let snap = parse_snapshot(&bench, uart.as_ref(), None, ws, span_ms);
                                let _ = tx.send(SimMsg::Snapshot(snap));
                            }
                        }
                        let _ = tx.send(SimMsg::BuildFinished(BuildOutcome {
                            ok: true,
                            elapsed_ms: 0,
                            elf_path: Some(path),
                            mem: None,
                            log: String::new(),
                            summary: format!("Flashed {fname}"),
                        }));
                    }
                    Ok(r) => {
                        let txt = r.text().await.unwrap_or_default();
                        let _ = tx.send(SimMsg::Status(format!("Flash error: {txt}")));
                    }
                    Err(e) => {
                        let _ = tx.send(SimMsg::Status(format!("Flash failed: {e}")));
                    }
                }
                egui_ctx.request_repaint();
            });
        });
    }

    pub fn owns_engine(&self) -> bool {
        self.owned_job.is_some()
    }

    /// Gracefully shut down the JAC-owned Peripheral Pretender process tree
    /// (`pp_web` + `renode.exe` + `ngspice`) via its Windows Job Object.
    /// Does NOT touch externally launched `:8080` servers.
    pub fn stop_engine(&mut self) {
        self.hw_serial = None;
        if let Some(job) = self.owned_job.take() {
            job.terminate_all();
        }
        self.owned_pid = None;
        self.busy = false;
        self.snap.connected = false;
        self.snap.status = "Stopped — click ▶ Boot Engine to restart".into();
        self.workspace_geom.board = None;
        self.oled_textures.clear();
    }

    /// Called by `JacApp` when the user closes the Simulator tab.
    pub fn on_tab_closed(&mut self) {
        self.hw_serial = None;
        if self.stop_on_tab_close && self.owned_job.is_some() {
            self.stop_engine();
        }
        // Reset auto-boot so reopening the Simulator tab starts cleanly.
        self.auto_boot_attempted = false;
    }

    fn scan_usb_async(&mut self, egui_ctx: egui::Context) {
        self.last_hw_scan = Instant::now();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let inv = scan_hardware();
            let _ = tx.send(SimMsg::HardwareScanned(inv));
            egui_ctx.request_repaint();
        });
    }

    fn connect_hw_uart(&mut self, egui_ctx: egui::Context) {
        let port = self
            .hw_selected_port
            .clone()
            .or_else(|| self.hw_inv.preferred_port());
        let Some(port_name) = port else {
            self.snap.status = "No USB COM port detected — plug in board & click Scan USB".into();
            return;
        };
        self.hw_serial = None;
        match HwSerialBridge::open(&port_name, 115_200, egui_ctx) {
            Ok(bridge) => {
                self.hw_selected_port = Some(port_name.clone());
                self.hw_serial = Some(bridge);
                self.snap.status = format!("🔌 Connected USB UART on {port_name} (115200 8N1)");
            }
            Err(e) => {
                self.snap.status = e;
            }
        }
    }

    pub fn boot_engine(&mut self, egui_ctx: egui::Context) {
        if self.busy {
            return;
        }
        let Some(repo) = find_pp_repo(self.repo_override.as_ref()) else {
            self.snap.status = "Peripheral Pretender repo not found (set PERIPHERAL_PRETENDER_DIR or simRepoPath)".into();
            return;
        };
        // Clean up any prior JAC-owned engine tree before spawning a fresh one.
        if let Some(old_job) = self.owned_job.take() {
            old_job.terminate_all();
        }
        self.owned_pid = None;
        let job = jac_core::job::ProcessJob::new().map(std::sync::Arc::new);
        self.owned_job = job.clone();

        self.busy = true;
        self.auto_boot_attempted = true;
        self.snap.status = "Booting Peripheral Pretender on :8080...".into();
        let tx = self.tx.clone();
        let span_ms = self.span_ms;
        std::thread::spawn(move || {
            let py_cmd = find_pp_python();
            let mut cmd = std::process::Command::new(&py_cmd);
            cmd.args(["-m", "tools.pp_web", "--port", "8080"])
                .current_dir(&repo)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            // Enforce Renode-only execution (MIT/BSD-3 permissive license — never spawn GPL backends)
            cmd.env_remove("PP_QEMU")
                .env("PP_TWIN_ENGINE", "renode");
            if std::env::var_os("PP_RENODE").is_none() {
                if let Some(renode_exe) = find_renode_exe() {
                    cmd.env("PP_RENODE", renode_exe);
                }
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }
            match cmd.spawn() {
                Ok(child) => {
                    let pid = child.id();
                    if let Some(ref j) = job {
                        j.assign_pid(pid);
                    }
                    let _ = tx.send(SimMsg::EngineSpawned(pid));
                }
                Err(e) => {
                    let _ = tx.send(SimMsg::Status(format!("Failed to start pp_web ({py_cmd}): {e}")));
                    egui_ctx.request_repaint();
                    return;
                }
            }
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            rt.block_on(async move {
                let Ok(client) = reqwest::Client::builder().timeout(Duration::from_secs(2)).build() else { return };
                for _ in 0..35 {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if let Ok(r) = client.get(format!("{SIM_URL}/api/bench")).send().await {
                        if let Ok(bench) = r.json::<Value>().await {
                            let uart = match client.get(format!("{SIM_URL}/api/uart?tail=4000")).send().await {
                                Ok(ur) => ur.json::<Value>().await.ok(),
                                Err(_) => None,
                            };
                            let ws = fetch_ws_bundle(true).await;
                            let snap = parse_snapshot(&bench, uart.as_ref(), None, ws, span_ms);
                            let _ = tx.send(SimMsg::Snapshot(snap));
                            egui_ctx.request_repaint();
                            return;
                        }
                    }
                }
                let _ = tx.send(SimMsg::Status("pp_web started — waiting for :8080...".into()));
                egui_ctx.request_repaint();
            });
        });
    }

    fn fetch_image(&self, egui_ctx: egui::Context, url_path: String) {
        if url_path.to_ascii_lowercase().ends_with(".svg") {
            return;
        }
        let Some(rt) = shared_rt() else { return };
        let tx = self.tx.clone();
        rt.spawn(async move {
            let Some(client) = shared_http() else { return };
            let full_url = format!("{SIM_URL}{url_path}");
            let Ok(resp) = client
                .get(&full_url)
                .timeout(Duration::from_secs(4))
                .send()
                .await
            else {
                return;
            };
            if !resp.status().is_success() {
                return;
            }
            let Ok(bytes) = resp.bytes().await else { return };
            let decoded = tokio::task::spawn_blocking(move || {
                image::load_from_memory(&bytes).ok().map(|dyn_img| {
                    let rgba = dyn_img.to_rgba8();
                    let size = [rgba.width() as usize, rgba.height() as usize];
                    ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
                })
            })
            .await
            .ok()
            .flatten();
            if let Some(color_img) = decoded {
                let _ = tx.send(SimMsg::ImageLoaded(url_path, color_img));
                egui_ctx.request_repaint();
            }
        });
    }

    fn sync_oled_textures(&mut self, egui_ctx: &egui::Context) {
        let Some(b) = self.snap.boards.first() else { return };
        let clicks = b.clicks.clone();
        for (slot, cid) in clicks {
            if let Some((pw, ph)) = click_panel_dims(&cid) {
                let frame_key = format!("{slot}.frame");
                if let Some(b64) = self.snap.click_state.get(&frame_key).and_then(|v| v.as_str()) {
                    let h = fnv1a_hash(b64.as_bytes());
                    let need_upload = self
                        .oled_textures
                        .get(&slot)
                        .map(|(old_h, _)| *old_h != h)
                        .unwrap_or(true);
                    if need_upload {
                        if let Some(img) = decode_rgb565_frame(b64, pw, ph) {
                            let tex = egui_ctx.load_texture(
                                format!("sim_oled_{slot}"),
                                img,
                                TextureOptions::NEAREST,
                            );
                            self.oled_textures.insert(slot, (h, tex));
                        }
                    }
                }
            }
        }
    }

    fn poll_once(&mut self, egui_ctx: egui::Context) {
        if self.poll_inflight {
            return;
        }
        let Some(rt) = shared_rt() else {
            return;
        };
        self.last_poll = Instant::now();
        self.poll_inflight = true;
        let tx = self.tx.clone();
        let span_ms = self.span_ms;
        let need_ws = self.workspace_geom.board.is_none();
        rt.spawn(async move {
            let Some(client) = shared_http() else {
                let _ = tx.send(SimMsg::PollDone);
                egui_ctx.request_repaint();
                return;
            };
            let resp = match client
                .get(format!("{SIM_URL}/api/bench"))
                .timeout(Duration::from_millis(1200))
                .send()
                .await
            {
                Ok(r) => r,
                Err(_) => {
                    let _ = tx.send(SimMsg::Offline);
                    egui_ctx.request_repaint();
                    return;
                }
            };
            let Ok(bench) = resp.json::<Value>().await else {
                let _ = tx.send(SimMsg::PollDone);
                egui_ctx.request_repaint();
                return;
            };
            let uart = match client
                .get(format!("{SIM_URL}/api/uart?tail=4000"))
                .timeout(Duration::from_millis(1200))
                .send()
                .await
            {
                Ok(ur) => ur.json::<Value>().await.ok(),
                Err(_) => None,
            };
            let tl_req = json!({ "span": (span_ms as u64) * 1_000_000, "width": 900, "suggest": true });
            let timeline = match client
                .post(format!("{SIM_URL}/api/timeline"))
                .timeout(Duration::from_millis(1200))
                .json(&tl_req)
                .send()
                .await
            {
                Ok(tr) => tr.json::<Value>().await.ok(),
                Err(_) => None,
            };
            let ws = fetch_ws_bundle(need_ws).await;
            let snap = parse_snapshot(&bench, uart.as_ref(), timeline.as_ref(), ws, span_ms);
            let _ = tx.send(SimMsg::Snapshot(snap));
            egui_ctx.request_repaint();
        });
    }

    /// Press and release a board button sequentially inside a single async task (120ms hold),
    /// preventing the 0ms two-thread race where `pressed: false` could arrive before `pressed: true`.
    fn pulse_button(&mut self, egui_ctx: egui::Context, button_id: &'static str) {
        let Some(rt) = shared_rt() else { return };
        let tx = self.tx.clone();
        let span_ms = self.span_ms;
        rt.spawn(async move {
            let Some(client) = shared_http() else { return };
            let press = json!({ "type": "button", "id": button_id, "pressed": true });
            let _ = client
                .post(format!("{SIM_URL}/api/request"))
                .timeout(Duration::from_secs(4))
                .json(&press)
                .send()
                .await;
            tokio::time::sleep(Duration::from_millis(120)).await;
            let release = json!({ "type": "button", "id": button_id, "pressed": false });
            match client
                .post(format!("{SIM_URL}/api/request"))
                .timeout(Duration::from_secs(4))
                .json(&release)
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    if let Ok(bench) = r.json::<Value>().await {
                        let uart = match client
                            .get(format!("{SIM_URL}/api/uart?tail=4000"))
                            .timeout(Duration::from_millis(1200))
                            .send()
                            .await
                        {
                            Ok(ur) => ur.json::<Value>().await.ok(),
                            Err(_) => None,
                        };
                        let ws = fetch_ws_bundle(false).await;
                        let snap = parse_snapshot(&bench, uart.as_ref(), None, ws, span_ms);
                        let _ = tx.send(SimMsg::Snapshot(snap));
                    }
                }
                Ok(r) => {
                    let txt = r.text().await.unwrap_or_default();
                    let _ = tx.send(SimMsg::Status(format!("Button {button_id} error: {txt}")));
                }
                Err(e) => {
                    let _ = tx.send(SimMsg::Status(format!("Sim :8080 unreachable: {e}")));
                }
            }
            egui_ctx.request_repaint();
        });
    }

    fn send_request(&mut self, egui_ctx: egui::Context, payload: Value) {
        let Some(rt) = shared_rt() else { return };
        let tx = self.tx.clone();
        let span_ms = self.span_ms;
        let is_synth = payload.get("type").and_then(|v| v.as_str()) == Some("synthesize-chip");
        let synth_dev = payload
            .get("device")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let timeout_secs = if is_synth { 45 } else { 6 };
        rt.spawn(async move {
            let Some(client) = shared_http() else { return };
            match client
                .post(format!("{SIM_URL}/api/request"))
                .timeout(Duration::from_secs(timeout_secs))
                .json(&payload)
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    if let Ok(bench) = r.json::<Value>().await {
                        let uart = match client
                            .get(format!("{SIM_URL}/api/uart?tail=4000"))
                            .timeout(Duration::from_millis(1200))
                            .send()
                            .await
                        {
                            Ok(ur) => ur.json::<Value>().await.ok(),
                            Err(_) => None,
                        };
                        let ws = fetch_ws_bundle(true).await;
                        let snap = parse_snapshot(&bench, uart.as_ref(), None, ws, span_ms);
                        let _ = tx.send(SimMsg::Snapshot(snap));
                    }
                }
                Ok(r) if is_synth && r.status() == reqwest::StatusCode::BAD_REQUEST => {
                    // Fallback when `:8080` doesn't support `synthesize-chip`: try selecting an existing board for this device via `/api/boards`.
                    let mut fallback_board: Option<String> = None;
                    if !synth_dev.is_empty() {
                        if let Ok(br) = client
                            .get(format!("{SIM_URL}/api/boards"))
                            .query(&[("q", synth_dev.as_str()), ("limit", "5")])
                            .timeout(Duration::from_secs(3))
                            .send()
                            .await
                        {
                            if let Ok(bv) = br.json::<Value>().await {
                                fallback_board = bv
                                    .get("boards")
                                    .and_then(|x| x.as_array())
                                    .and_then(|arr| arr.first())
                                    .and_then(|b| b.get("id"))
                                    .and_then(|x| x.as_str())
                                    .map(|s| s.to_string());
                            }
                        }
                    }
                    if let Some(bid) = fallback_board {
                        let sel_payload = json!({ "type": "select-board", "board": bid });
                        if let Ok(sr) = client
                            .post(format!("{SIM_URL}/api/request"))
                            .timeout(Duration::from_secs(6))
                            .json(&sel_payload)
                            .send()
                            .await
                        {
                            if sr.status().is_success() {
                                if let Ok(bench) = sr.json::<Value>().await {
                                    let ws = fetch_ws_bundle(true).await;
                                    let snap = parse_snapshot(&bench, None, None, ws, span_ms);
                                    let _ = tx.send(SimMsg::Snapshot(snap));
                                    egui_ctx.request_repaint();
                                    return;
                                }
                            }
                        }
                    }
                    let txt = r.text().await.unwrap_or_default();
                    let _ = tx.send(SimMsg::Status(format!(
                        "On-demand chip synthesis unavailable for {} ({}). Pick a matching board from the 840-board catalog.",
                        synth_dev.to_ascii_uppercase(),
                        txt.trim()
                    )));
                }
                Ok(r) => {
                    let txt = r.text().await.unwrap_or_default();
                    let _ = tx.send(SimMsg::Status(format!("Sim error: {txt}")));
                }
                Err(e) => {
                    let _ = tx.send(SimMsg::Status(format!("Sim :8080 unreachable: {e}")));
                }
            }
            egui_ctx.request_repaint();
        });
    }

    fn bench_spawn_x(&self) -> f32 {
        self.workspace_geom
            .board
            .as_ref()
            .map(|b| (b.view_size_mm[0] + 6.0).max(138.0))
            .unwrap_or(140.0)
    }

    fn add_bench_part(&mut self, egui_ctx: egui::Context, ptype: &str) {
        let idx = self.bench_data.parts.len() as f32;
        let base_x = self.bench_spawn_x();
        let x = base_x + (idx % 3.0) * 22.0;
        let y = 20.0 + (idx / 3.0).floor() * 20.0;
        let part = make_new_part(ptype, &self.bench_data.parts, x, y);
        let pid = part.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
        self.bench_data.parts.push(part);
        self.bench_canvas.selected_part = pid;
        let payload = json!({ "type": "bench", "bench": bench_to_json(&self.bench_data) });
        self.send_request(egui_ctx, payload);
    }

    fn add_bench_anchor(&mut self, egui_ctx: egui::Context, end_key: &str) {
        let n = self.bench_data.anchors.len() as f32;
        let base_x = self.bench_spawn_x() - 16.0;
        self.bench_data
            .anchors
            .insert(end_key.to_string(), [base_x + (n % 3.0) * 20.0, 74.0 + (n / 3.0).floor() * 10.0]);
        self.bench_canvas.selected_anchor = Some(end_key.to_string());
        let payload = json!({ "type": "bench", "bench": bench_to_json(&self.bench_data) });
        self.send_request(egui_ctx, payload);
    }

    fn add_preset_led_circuit(&mut self, egui_ctx: egui::Context) {
        let bx = self.bench_spawn_x();
        let r = make_new_part("resistor", &self.bench_data.parts, bx + 4.0, 24.0);
        let rid = r["id"].as_str().unwrap_or("r1").to_string();
        self.bench_data.parts.push(r);
        let mut l = make_new_part("led", &self.bench_data.parts, bx + 28.0, 24.0);
        l["color"] = json!("green");
        let lid = l["id"].as_str().unwrap_or("led1").to_string();
        self.bench_data.parts.push(l);
        self.bench_data.anchors.insert("rail:3V3".into(), [bx - 16.0, 24.0]);
        self.bench_data.anchors.insert("rail:GND".into(), [bx + 46.0, 24.0]);
        self.bench_data.wires.push(["rail:3V3".into(), format!("{rid}.a")]);
        self.bench_data.wires.push([format!("{rid}.b"), format!("{lid}.a")]);
        self.bench_data.wires.push([format!("{lid}.k"), "rail:GND".into()]);
        self.bench_canvas.selected_part = Some(lid);
        let payload = json!({ "type": "bench", "bench": bench_to_json(&self.bench_data) });
        self.send_request(egui_ctx, payload);
    }

    fn add_preset_rc_filter(&mut self, egui_ctx: egui::Context) {
        let bx = self.bench_spawn_x();
        let mut r = make_new_part("resistor", &self.bench_data.parts, bx + 4.0, 52.0);
        r["ohms"] = json!(1000.0);
        let rid = r["id"].as_str().unwrap_or("r1").to_string();
        self.bench_data.parts.push(r);
        let c = make_new_part("capacitor", &self.bench_data.parts, bx + 28.0, 52.0);
        let cid = c["id"].as_str().unwrap_or("c1").to_string();
        self.bench_data.parts.push(c);
        let vm = make_new_part("voltmeter", &self.bench_data.parts, bx + 28.0, 72.0);
        let vmid = vm["id"].as_str().unwrap_or("vm1").to_string();
        self.bench_data.parts.push(vm);
        self.bench_data.anchors.insert("rail:3V3".into(), [bx - 16.0, 52.0]);
        self.bench_data.anchors.insert("rail:GND".into(), [bx + 46.0, 52.0]);
        self.bench_data.wires.push(["rail:3V3".into(), format!("{rid}.a")]);
        self.bench_data.wires.push([format!("{rid}.b"), format!("{cid}.a")]);
        self.bench_data.wires.push([format!("{cid}.b"), "rail:GND".into()]);
        self.bench_data.wires.push([format!("{cid}.a"), format!("{vmid}.p")]);
        self.bench_data.wires.push(["rail:GND".into(), format!("{vmid}.n")]);
        self.bench_canvas.selected_part = Some(cid);
        let payload = json!({ "type": "bench", "bench": bench_to_json(&self.bench_data) });
        self.send_request(egui_ctx, payload);
    }

    fn handle_bench_actions(&mut self, egui_ctx: &egui::Context, actions: Vec<BenchAction>) {
        for a in actions {
            match a {
                BenchAction::PressBoardButton { action, pressed } => {
                    self.send_request(
                        egui_ctx.clone(),
                        json!({ "type": "button", "id": action, "pressed": pressed }),
                    );
                }
                BenchAction::CommitBench(data) => {
                    self.bench_data = data.clone();
                    self.send_request(
                        egui_ctx.clone(),
                        json!({ "type": "bench", "bench": bench_to_json(&data) }),
                    );
                }
                BenchAction::SetBenchProp { id, prop, value } => {
                    self.send_request(
                        egui_ctx.clone(),
                        json!({ "type": "bench-prop", "id": id, "prop": prop, "value": value }),
                    );
                }
                BenchAction::SetClickControl { slot, id, value } => {
                    self.send_request(
                        egui_ctx.clone(),
                        json!({ "type": "control", "slot": slot, "id": id, "value": value }),
                    );
                }
                BenchAction::RequestImage { url_path } => {
                    self.fetch_image(egui_ctx.clone(), url_path);
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;

        let mut trigger_auto_boot = false;
        let mut refresh_api_catalog = false;
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                SimMsg::Snapshot(mut s) => {
                    self.busy = false;
                    self.poll_inflight = false;
                    if s.connected && !self.board_catalog_from_api && !self.board_catalog_loading {
                        refresh_api_catalog = true;
                    }
                    let cur_board = s.boards.first().map(|b| b.board_id.clone()).unwrap_or_default();
                    if !cur_board.is_empty() && cur_board != self.last_board_id {
                        self.last_board_id = cur_board;
                        self.bench_canvas.fitted = false;
                        self.workspace_geom.board = None;
                        self.oled_textures.clear();
                    }
                    if let Some(ws) = s.workspace.take() {
                        self.workspace_geom = ws;
                    }
                    if let Some(bdata) = s.bench.take() {
                        if self.bench_canvas.dragging_part.is_none()
                            && self.bench_canvas.dragging_anchor.is_none()
                        {
                            self.bench_data = bdata;
                        }
                    }
                    if let Some(bst) = s.benchstate.take() {
                        self.bench_state = bst;
                    }
                    self.snap = s;
                }
                SimMsg::CatalogLoaded {
                    boards,
                    clicks,
                    fleet,
                    from_api,
                } => {
                    self.board_catalog_loading = false;
                    self.board_catalog_loaded = true;
                    if from_api {
                        self.board_catalog_from_api = true;
                    }
                    if !boards.is_empty() {
                        self.board_catalog = boards;
                    }
                    if !clicks.is_empty() {
                        self.click_catalog = clicks;
                    }
                    if fleet.is_some() {
                        self.fleet_summary = fleet;
                    }
                }
                SimMsg::PollDone => {
                    self.poll_inflight = false;
                }
                SimMsg::ImageLoaded(url_path, img) => {
                    let tex = ui.ctx().load_texture(
                        format!("sim_art_{url_path}"),
                        img,
                        TextureOptions::LINEAR,
                    );
                    self.bench_canvas.textures.insert(url_path, tex);
                }
                SimMsg::BoardThumbLoaded(board_id, img) => {
                    let tex = ui.ctx().load_texture(
                        format!("sim_board_thumb_{board_id}"),
                        img,
                        TextureOptions::LINEAR,
                    );
                    self.board_thumbs.insert(board_id, tex);
                }
                SimMsg::ClickThumbLoaded(click_id, img) => {
                    let tex = ui.ctx().load_texture(
                        format!("sim_click_thumb_{click_id}"),
                        img,
                        TextureOptions::LINEAR,
                    );
                    self.click_thumbs.insert(click_id, tex);
                }
                SimMsg::BuildFinished(outcome) => {
                    self.code_state.building = false;
                    self.snap.status = outcome.summary.clone();
                    let ok = outcome.ok;
                    self.code_state.last_build = Some(outcome);
                    if ok && matches!(self.flash_target, FlashTarget::Usb | FlashTarget::Both) && self.hw_inv.preferred_port().is_some() {
                        self.connect_hw_uart(ui.ctx().clone());
                    }
                }
                SimMsg::HardwareScanned(inv) => {
                    if self.hw_selected_port.is_none() {
                        self.hw_selected_port = inv.preferred_port();
                    }
                    self.hw_inv = inv;
                }
                SimMsg::DatasheetReady(pdf_path) => {
                    let fname = pdf_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("datasheet.pdf");
                    self.snap.status = format!("Opened datasheet: {fname}");
                    ctx.open_file = Some(pdf_path);
                }
                SimMsg::PcbDropped(summary) => {
                    self.snap.status = summary;
                    ctx.open_panel = Some(jac_core::types::PanelId::Pcb);
                }
                SimMsg::EngineSpawned(pid) => {
                    self.owned_pid = Some(pid);
                }
                SimMsg::Offline => {
                    self.poll_inflight = false;
                    self.snap.connected = false;
                    if !self.auto_boot_attempted && !self.busy {
                        self.auto_boot_attempted = true;
                        trigger_auto_boot = true;
                    }
                }
                SimMsg::Status(st) => {
                    self.busy = false;
                    self.snap.status = st;
                }
            }
        }
        if trigger_auto_boot {
            self.boot_engine(ui.ctx().clone());
        }
        if refresh_api_catalog {
            self.ensure_board_catalog_async(Some(ui.ctx().clone()), true);
        }

        // Drain incoming live USB hardware UART chunks (UTF-8 char-boundary safe truncation)
        if let Some(ref bridge) = self.hw_serial {
            while let Ok(chunk) = bridge.rx.try_recv() {
                self.hw_uart_text.push_str(&chunk);
                if self.hw_uart_text.len() > 16_000 {
                    let mut drop_n = self.hw_uart_text.len() - 12_000;
                    while drop_n < self.hw_uart_text.len()
                        && !self.hw_uart_text.is_char_boundary(drop_n)
                    {
                        drop_n += 1;
                    }
                    self.hw_uart_text.drain(..drop_n);
                }
            }
        }

        // Periodically scan USB ports & Curiosity Nano drives (every 5s)
        if !self.hw_inv.scanned || self.last_hw_scan.elapsed().as_secs() >= 5 {
            self.scan_usb_async(ui.ctx().clone());
        }

        if self.repo_override.is_none() {
            let cfg_repo = ctx.cfg.read().sim_repo_path.clone();
            if !cfg_repo.trim().is_empty() {
                self.repo_override = Some(PathBuf::from(cfg_repo));
                self.board_catalog_loaded = false;
                self.board_catalog_from_api = false;
            }
        }
        self.ensure_board_catalog_async(Some(ui.ctx().clone()), false);
        self.sync_oled_textures(ui.ctx());

        if self.live_poll && !self.busy && !self.poll_inflight && self.last_poll.elapsed().as_millis() >= 900 {
            self.poll_once(ui.ctx().clone());
        }
        if self.live_poll {
            ui.ctx().request_repaint_after(Duration::from_millis(900));
        }

        // Calm Top Toolbar (wraps cleanly in split view so right-hand controls never collide over Advisor/Silicon)
        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);

                    if !self.snap.connected {
                        if ui
                            .add_enabled(
                                !self.busy,
                                egui::Button::new(RichText::new("▶ Boot Engine").size(11.5).color(Color32::WHITE))
                                    .fill(pal.accent)
                                    .corner_radius(CornerRadius::same(5)),
                            )
                            .on_hover_text("Launch Peripheral Pretender (Renode + ngspice) on :8080")
                            .clicked()
                        {
                            self.boot_engine(ui.ctx().clone());
                        }
                    } else {
                        // View mode switcher: Bench | Code | Split | Trace
                        for (mode, lbl) in [
                            (SimViewMode::Bench, "Bench"),
                            (SimViewMode::Code, "Code"),
                            (SimViewMode::Split, "Split"),
                            (SimViewMode::Trace, "Trace"),
                        ] {
                            let sel = self.view_mode == mode;
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(lbl)
                                            .size(11.0)
                                            .color(if sel { Color32::WHITE } else { pal.dim }),
                                    )
                                    .fill(if sel { pal.accent } else { pal.surface })
                                    .corner_radius(CornerRadius::same(5)),
                                )
                                .clicked()
                            {
                                if self.view_mode != mode {
                                    self.view_mode = mode;
                                    self.bench_canvas.fitted = false;
                                }
                            }
                        }

                        ui.separator();

                        // Interactive Parts & Starter Circuits Palette
                        ui.menu_button(RichText::new("+ Add Part ▾").size(11.5).color(pal.fg), |ui| {
                            ui.label(RichText::new("PASSIVES & POWER").size(9.5).strong().color(pal.dim));
                            for (ptype, lbl) in [
                                ("resistor", "Resistor (330 Ω)"),
                                ("capacitor", "Capacitor (1 µF · ngspice)"),
                                ("inductor", "Inductor (1 mH · ngspice)"),
                                ("diode", "Diode"),
                            ] {
                                if ui.button(lbl).clicked() {
                                    self.add_bench_part(ui.ctx().clone(), ptype);
                                    ui.close_menu();
                                }
                            }
                            ui.horizontal(|ui| {
                                for (ak, lbl) in [("rail:3V3", "+3V3"), ("rail:5V", "+5V"), ("rail:GND", "GND")] {
                                    if ui.small_button(lbl).clicked() {
                                        self.add_bench_anchor(ui.ctx().clone(), ak);
                                        ui.close_menu();
                                    }
                                }
                            });
                            ui.separator();
                            ui.label(RichText::new("OUTPUTS & METERS").size(9.5).strong().color(pal.dim));
                            for (ptype, lbl) in [
                                ("led", "LED"),
                                ("rgb_led", "RGB LED"),
                                ("voltmeter", "Voltmeter (Live LCD)"),
                                ("motor", "DC Motor"),
                                ("servo", "Servo"),
                            ] {
                                if ui.button(lbl).clicked() {
                                    self.add_bench_part(ui.ctx().clone(), ptype);
                                    ui.close_menu();
                                }
                            }
                            ui.separator();
                            ui.label(RichText::new("INPUTS & ACTIVE").size(9.5).strong().color(pal.dim));
                            for (ptype, lbl) in [
                                ("button", "Push Button"),
                                ("switch", "Toggle Switch"),
                                ("pot", "Potentiometer (10 kΩ)"),
                                ("nmos", "N-MOSFET"),
                            ] {
                                if ui.button(lbl).clicked() {
                                    self.add_bench_part(ui.ctx().clone(), ptype);
                                    ui.close_menu();
                                }
                            }
                            ui.separator();
                            ui.label(RichText::new("1-CLICK CIRCUITS").size(9.5).strong().color(pal.accent));
                            if ui.button("⚡ LED + 330Ω + 3V3/GND").clicked() {
                                self.add_preset_led_circuit(ui.ctx().clone());
                                ui.close_menu();
                            }
                            if ui.button("⚡ RC Filter + Voltmeter (ngspice)").clicked() {
                                self.add_preset_rc_filter(ui.ctx().clone());
                                ui.close_menu();
                            }
                            if !self.bench_data.parts.is_empty() || !self.bench_data.wires.is_empty() {
                                ui.separator();
                                if ui.button(RichText::new("Clear Bench Parts").color(pal.error)).clicked() {
                                    self.bench_data = BenchData::default();
                                    self.bench_canvas.selected_part = None;
                                    self.bench_canvas.selected_anchor = None;
                                    self.send_request(
                                        ui.ctx().clone(),
                                        json!({ "type": "bench", "bench": bench_to_json(&self.bench_data) }),
                                    );
                                    ui.close_menu();
                                }
                            }
                        });

                        let w_on = self.bench_canvas.wire_mode;
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(if w_on { "⚡ Wiring..." } else { "Wire" })
                                        .size(11.5)
                                        .color(if w_on { Color32::WHITE } else { pal.fg }),
                                )
                                .fill(if w_on { pal.accent } else { pal.surface })
                                .corner_radius(CornerRadius::same(5)),
                            )
                            .on_hover_text("Click any board header hole, part terminal, or rail to connect a jumper wire")
                            .clicked()
                        {
                            self.bench_canvas.wire_mode = !self.bench_canvas.wire_mode;
                            self.bench_canvas.wire_start = None;
                        }

                        if ui
                            .add(
                                egui::Button::new(RichText::new("Fit").size(11.0).color(pal.dim))
                                    .fill(pal.surface)
                                    .corner_radius(CornerRadius::same(5)),
                            )
                            .on_hover_text("Fit board & bench to viewport")
                            .clicked()
                        {
                            self.bench_canvas.fitted = false;
                        }

                        ui.separator();

                        // Clean Target Switcher: Sim | USB (Real Board) | Both
                        let has_hw = self.hw_inv.has_board();
                        let target_lbl = match self.flash_target {
                            FlashTarget::Sim => {
                                if has_hw {
                                    format!("Target: Sim (🔌 {}) ▾", self.hw_inv.primary_label())
                                } else {
                                    "Target: Sim ▾".into()
                                }
                            }
                            FlashTarget::Usb => format!("🔌 USB: {} ▾", self.hw_inv.primary_label()),
                            FlashTarget::Both => format!("⚡ Sim+USB ({}) ▾", self.hw_inv.primary_label()),
                        };
                        let target_col = match self.flash_target {
                            FlashTarget::Sim if has_hw => pal.fg,
                            FlashTarget::Sim => pal.dim,
                            FlashTarget::Usb => if has_hw { pal.success } else { pal.amber },
                            FlashTarget::Both => pal.accent,
                        };
                        ui.menu_button(RichText::new(target_lbl).size(11.0).color(target_col), |ui| {
                            ui.label(RichText::new("FLASH & UART TARGET").size(9.5).strong().color(pal.dim));
                            if ui.selectable_label(self.flash_target == FlashTarget::Sim, "🖥 Simulator (Virtual Silicon)").clicked() {
                                self.flash_target = FlashTarget::Sim;
                                self.hw_serial = None;
                                ui.close_menu();
                            }
                            if ui.selectable_label(self.flash_target == FlashTarget::Usb, "🔌 Real Board over USB").clicked() {
                                self.flash_target = FlashTarget::Usb;
                                if self.hw_inv.preferred_port().is_some() {
                                    self.connect_hw_uart(ui.ctx().clone());
                                }
                                ui.close_menu();
                            }
                            if ui.selectable_label(self.flash_target == FlashTarget::Both, "⚡ Both (Sim + Real Hardware)").clicked() {
                                self.flash_target = FlashTarget::Both;
                                if self.hw_inv.preferred_port().is_some() {
                                    self.connect_hw_uart(ui.ctx().clone());
                                }
                                ui.close_menu();
                            }
                            ui.separator();
                            ui.label(RichText::new("DETECTED USB HARDWARE").size(9.5).strong().color(pal.dim));
                            if self.hw_inv.nano_drives.is_empty() && self.hw_inv.ports.is_empty() {
                                ui.label(
                                    RichText::new("No USB board detected — plug in a Curiosity Pro (EDBG) or Nano (nEDBG)")
                                        .size(10.0)
                                        .color(pal.dim),
                                );
                            } else {
                                for d in &self.hw_inv.nano_drives {
                                    ui.label(
                                        RichText::new(format!("● {} ({})", d.device, d.drive.display()))
                                            .monospace()
                                            .size(10.0)
                                            .color(pal.success),
                                    );
                                }
                                let ports = self.hw_inv.ports.clone();
                                for prt in ports {
                                    let sel = self.hw_selected_port.as_deref() == Some(prt.port.as_str());
                                    let lbl = format!("{} · {} ({})", prt.port, prt.kind, prt.description);
                                    if ui.selectable_label(sel, RichText::new(lbl).monospace().size(10.0)).clicked() {
                                        self.hw_selected_port = Some(prt.port.clone());
                                        if self.flash_target != FlashTarget::Sim {
                                            self.connect_hw_uart(ui.ctx().clone());
                                        }
                                    }
                                }
                            }
                            ui.separator();
                            let ipe_ok = self.hw_inv.ipecmd_path.is_some();
                            let obj_ok = self.hw_inv.objcopy_path.is_some();
                            ui.label(
                                RichText::new(format!(
                                    "{} MPLAB IPECMD   {} objcopy",
                                    if ipe_ok { "✓" } else { "○" },
                                    if obj_ok { "✓" } else { "○" }
                                ))
                                .monospace()
                                .size(9.5)
                                .color(if ipe_ok && obj_ok { pal.success } else { pal.dim }),
                            );
                            if ui.button("↻ Scan USB Now").clicked() {
                                self.scan_usb_async(ui.ctx().clone());
                                ui.close_menu();
                            }
                        });
                    }

                    ui.separator();

                    // Prominent Active Board Switcher Pill (opens 90-board visual searchable catalog)
                    let active_board_lbl = self.active_board_display_name();
                    let board_btn = egui::Button::new(
                        RichText::new(format!("▣ {active_board_lbl} ▾"))
                            .strong()
                            .size(11.5)
                            .color(pal.fg),
                    )
                    .fill(pal.surface)
                    .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.55)))
                    .corner_radius(CornerRadius::same(5));
                    if ui
                        .add(board_btn)
                        .on_hover_text(format!(
                            "Click to browse & switch simulated board ({} Microchip boards & bare chips available)",
                            self.board_catalog.len().max(self.snap.board_types.len())
                        ))
                        .clicked()
                    {
                        self.open_board_picker();
                    }

                    // Visual 38-Click Picker Pill
                    let click_btn = egui::Button::new(
                        RichText::new(format!("⊞ Clicks ({}) ▾", self.click_catalog.len().max(self.snap.clicks.len())))
                            .size(11.5)
                            .color(pal.fg),
                    )
                    .fill(pal.surface)
                    .corner_radius(CornerRadius::same(5));
                    if ui
                        .add(click_btn)
                        .on_hover_text("Browse & plug MikroE Click boards into mikroBUS / EXT slots")
                        .clicked()
                    {
                        self.open_click_picker(None);
                    }

                    // Active Board Microchip Datasheet Button (auto-resolves cached or fetches from Microchip)
                    let active_dev = self.active_board_device_name();
                    let ds_btn = egui::Button::new(
                        RichText::new("📖 Datasheet")
                            .size(11.5)
                            .color(pal.accent),
                    )
                    .fill(pal.accent.gamma_multiply(0.12))
                    .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.40)))
                    .corner_radius(CornerRadius::same(5));
                    if ui
                        .add(ds_btn)
                        .on_hover_text(format!(
                            "Open native PDF datasheet for {active_dev} inside JAC (uses C:\\pp\\datasheets or auto-fetches from Microchip)"
                        ))
                        .clicked()
                    {
                        self.open_active_board_datasheet(ui.ctx().clone());
                    }

                    // Microchip 3,790-Part Lowest-Power Advisor Button
                    let adv_btn = egui::Button::new(
                        RichText::new("⚡ Advisor")
                            .size(11.5)
                            .color(pal.success),
                    )
                    .fill(pal.success.gamma_multiply(0.12))
                    .stroke(Stroke::new(1.0_f32, pal.success.gamma_multiply(0.40)))
                    .corner_radius(CornerRadius::same(5));
                    if ui
                        .add(adv_btn)
                        .on_hover_text("Browse 3,790 Microchip MCUs, compare lowest-power variants, and jump straight to datasheets or Renode boards")
                        .clicked()
                    {
                        let dev = self.active_board_device_name();
                        self.open_part_advisor(Some(dev));
                    }

                    // Microchip DFP .atdf/.PIC Pinout & Register Map Inspector Button
                    let sil_btn = egui::Button::new(
                        RichText::new("🔬 Silicon")
                            .size(11.5)
                            .color(pal.violet),
                    )
                    .fill(pal.violet.gamma_multiply(0.12))
                    .stroke(Stroke::new(1.0_f32, pal.violet.gamma_multiply(0.40)))
                    .corner_radius(CornerRadius::same(5));
                    if ui
                        .add(sil_btn)
                        .on_hover_text("Inspect exact Microchip DFP (.atdf / .PIC) memory map, pinmux, and register bitfields")
                        .clicked()
                    {
                        self.open_silicon_inspector(None, None, None);
                    }

                    // Phase 1 HIL Bridge: 1-Click Live Bench -> Real KiCad 10 Schematic & Routed PCB
                    let to_pcb_btn = egui::Button::new(
                        RichText::new("⚡ To PCB")
                            .size(11.5)
                            .strong()
                            .color(Color32::from_rgb(110, 255, 195)),
                    )
                    .fill(Color32::from_rgb(14, 72, 52))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(48, 220, 150)))
                    .corner_radius(CornerRadius::same(5));
                    if ui
                        .add_enabled(self.snap.connected, to_pcb_btn)
                        .on_hover_text(
                            "Convert this exact live Renode bare-chip bench into a real KiCad 10 schematic & 2-layer auto-routed PCB with live Sim-on-PCB voltage & LED overlay",
                        )
                        .clicked()
                    {
                        self.export_bench_to_pcb(ui.ctx().clone());
                    }

                    ui.menu_button(RichText::new("Template ▾").size(11.5).color(pal.dim), |ui| {
                        if self.snap.templates.is_empty() {
                            ui.label(RichText::new("Connect :8080 to load templates").size(11.0).color(pal.dim));
                        } else {
                            let list = self.snap.templates.clone();
                            for tpl in list {
                                if ui.button(&tpl).clicked() {
                                    self.workspace_geom.board = None;
                                    self.bench_canvas.fitted = false;
                                    self.oled_textures.clear();
                                    self.code_state.last_build = None;
                                    self.send_request(ui.ctx().clone(), json!({ "type": "template", "id": tpl }));
                                    ui.close_menu();
                                }
                            }
                        }
                    });

                    ui.menu_button(RichText::new("⚡ Faults ▾").size(11.5).color(pal.amber), |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Pad:");
                            ui.add(egui::TextEdit::singleline(&mut self.fault_pad).desired_width(64.0));
                        });
                        if ui.button("Short Pad → GND").clicked() {
                            let pad = self.fault_pad.clone();
                            self.send_request(ui.ctx().clone(), json!({ "type": "faults", "faults": [{ "kind": "short", "pad": pad, "level": 0 }] }));
                            ui.close_menu();
                        }
                        if ui.button("Short Pad → VDD").clicked() {
                            let pad = self.fault_pad.clone();
                            self.send_request(ui.ctx().clone(), json!({ "type": "faults", "faults": [{ "kind": "short", "pad": pad, "level": 1 }] }));
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Clear All Faults").clicked() {
                            self.send_request(ui.ctx().clone(), json!({ "type": "faults", "faults": [] }));
                            ui.close_menu();
                        }
                    });

                    let right_layout = if ui.available_width() >= 220.0 {
                        egui::Layout::right_to_left(egui::Align::Center)
                    } else {
                        egui::Layout::left_to_right(egui::Align::Center)
                    };
                    ui.with_layout(right_layout, |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        if ui.selectable_label(self.show_inspector, RichText::new("Inspector").size(11.5)).clicked() {
                            self.show_inspector = !self.show_inspector;
                        }

                        let live_lbl = if self.snap.connected {
                            let tag = if self.owned_job.is_some() {
                                "● Renode :8080"
                            } else {
                                "● Renode :8080 (ext)"
                            };
                            RichText::new(tag).size(11.0).color(pal.success)
                        } else {
                            RichText::new("○ :8080").size(11.0).color(pal.dim)
                        };
                        ui.menu_button(live_lbl, |ui| {
                            ui.checkbox(&mut self.live_poll, "Auto-poll");
                            ui.checkbox(&mut self.stop_on_tab_close, "Stop engine on tab close");
                            if ui.button("↻ Refresh Now").clicked() {
                                self.poll_once(ui.ctx().clone());
                                ui.close_menu();
                            }
                            if self.owned_job.is_some() {
                                let pid_txt = self.owned_pid.map(|p| format!(" (PID {p})")).unwrap_or_default();
                                if ui.button(RichText::new(format!("■ Stop Engine{pid_txt}")).color(pal.error)).clicked() {
                                    self.stop_engine();
                                    ui.close_menu();
                                }
                            } else if !self.snap.connected {
                                if ui.button("▶ Boot Engine").clicked() {
                                    self.boot_engine(ui.ctx().clone());
                                    ui.close_menu();
                                }
                            }
                            ui.separator();
                            if ui.button("Press SW0").clicked() {
                                self.pulse_button(ui.ctx().clone(), "sw0");
                                ui.close_menu();
                            }
                            if ui.button("↻ Reset MCU").clicked() {
                                self.pulse_button(ui.ctx().clone(), "reset");
                                ui.close_menu();
                            }
                            ui.separator();
                            ui.label(RichText::new("Timebase").size(10.5).color(pal.dim));
                            for ms in [100_u64, 500, 2000, 5000] {
                                ui.selectable_value(&mut self.span_ms, ms, format!("{ms} ms"));
                            }
                        });

                        if !self.snap.status.is_empty() && ui.available_width() > 64.0 {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.snap.status).size(10.5).color(pal.dim),
                                )
                                .truncate(),
                            );
                        }
                    });
                });
            });

        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0_f32, pal.border),
        );

        let avail = ui.available_rect_before_wrap();
        let max_insp_w = (avail.width() * 0.45).clamp(180.0, 560.0);
        let side_w = if self.show_inspector {
            self.inspector_w.clamp(180.0, max_insp_w)
        } else {
            0.0
        };
        let main_rect = Rect::from_min_max(avail.min, Pos2::new(avail.max.x - side_w, avail.max.y));

        // Gather active board LEDs & clicks for the live Board Canvas
        let (leds_raw, plugged_clicks, click_values) = self
            .snap
            .boards
            .first()
            .map(|b| (b.leds_raw.clone(), b.clicks.clone(), b.click_values.clone()))
            .unwrap_or_default();

        match self.view_mode {
            SimViewMode::Bench => {
                let max_uart_h = (main_rect.height() - 160.0).max(96.0);
                let uart_h = self.uart_h.clamp(84.0, max_uart_h);
                let bench_rect = Rect::from_min_max(main_rect.min, Pos2::new(main_rect.max.x, main_rect.max.y - uart_h));
                let uart_rect = Rect::from_min_max(Pos2::new(main_rect.min.x, bench_rect.max.y), main_rect.max);

                if !self.snap.connected {
                    self.paint_waveform_area(ui, bench_rect, pal);
                } else {
                    let acts = paint_full_bench(
                        ui,
                        bench_rect,
                        pal,
                        &self.workspace_geom,
                        &mut self.bench_data,
                        &self.bench_state,
                        &leds_raw,
                        &plugged_clicks,
                        &self.snap.click_state,
                        &self.oled_textures,
                        &click_values,
                        &mut self.bench_canvas,
                    );
                    self.handle_bench_actions(ui.ctx(), acts);
                }
                self.paint_uart_area(ui, uart_rect, pal);
                h_splitter(
                    ui,
                    "sim_bench_uart_split",
                    uart_rect.min.y,
                    uart_rect.x_range(),
                    &mut self.uart_h,
                    195.0,
                    84.0,
                    max_uart_h,
                    true,
                    pal,
                );
            }
            SimViewMode::Code => {
                // Resizable side-by-side Studio: C Firmware Editor (left) + Live Board & UART (right)
                let max_code_w = (main_rect.width() - 280.0).max(280.0);
                let default_code_w = (main_rect.width() * 0.44).clamp(320.0, 760.0);
                let code_w = self.code_w.clamp(280.0, max_code_w);
                let code_rect = Rect::from_min_max(main_rect.min, Pos2::new(main_rect.min.x + code_w, main_rect.max.y));
                let right_rect = Rect::from_min_max(Pos2::new(code_rect.max.x, main_rect.min.y), main_rect.max);

                let board_lbl = self
                    .snap
                    .boards
                    .first()
                    .map(|b| format!("{} ({})", b.board_id, b.machine))
                    .unwrap_or_else(|| "ev15n46a".into());
                let code_acts = paint_firmware_studio(ui, code_rect, pal, &board_lbl, &mut self.code_state);
                for ca in code_acts {
                    match ca {
                        CodeAction::BuildAndFlash { sketch_id, code } => {
                            self.build_and_flash(ui.ctx().clone(), sketch_id, code);
                        }
                        CodeAction::LoadElfFile => {
                            self.flash_elf_from_disk(ui.ctx().clone());
                        }
                        CodeAction::OpenInEditor(p) => {
                            ctx.open_file = Some(p);
                        }
                        CodeAction::AskPlato(prompt) => {
                            ctx.seed_chat = Some(prompt);
                        }
                    }
                }

                let max_uart_h = (right_rect.height() - 160.0).max(96.0);
                let uart_h = self.uart_h.clamp(84.0, max_uart_h);
                let bench_rect = Rect::from_min_max(right_rect.min, Pos2::new(right_rect.max.x, right_rect.max.y - uart_h));
                let uart_rect = Rect::from_min_max(Pos2::new(right_rect.min.x, bench_rect.max.y), right_rect.max);

                if !self.snap.connected {
                    self.paint_waveform_area(ui, bench_rect, pal);
                } else {
                    let acts = paint_full_bench(
                        ui,
                        bench_rect,
                        pal,
                        &self.workspace_geom,
                        &mut self.bench_data,
                        &self.bench_state,
                        &leds_raw,
                        &plugged_clicks,
                        &self.snap.click_state,
                        &self.oled_textures,
                        &click_values,
                        &mut self.bench_canvas,
                    );
                    self.handle_bench_actions(ui.ctx(), acts);
                }
                self.paint_uart_area(ui, uart_rect, pal);

                // VS Code drag handles painted on top of seams
                h_splitter(
                    ui,
                    "sim_code_uart_split",
                    uart_rect.min.y,
                    uart_rect.x_range(),
                    &mut self.uart_h,
                    195.0,
                    84.0,
                    max_uart_h,
                    true,
                    pal,
                );
                v_splitter(
                    ui,
                    "sim_code_studio_split",
                    code_rect.max.x,
                    main_rect.y_range(),
                    &mut self.code_w,
                    default_code_w,
                    280.0,
                    max_code_w,
                    false,
                    pal,
                );
            }
            SimViewMode::Split => {
                let max_uart_h = (main_rect.height() * 0.45).max(96.0);
                let uart_h = self.uart_h.clamp(84.0, max_uart_h);
                let max_bench_h = (main_rect.height() - uart_h - 110.0).max(150.0);
                let default_bench_h = (main_rect.height() * 0.52).clamp(150.0, max_bench_h);
                let bench_h = self.split_bench_h.clamp(150.0, max_bench_h);
                let bench_rect = Rect::from_min_max(main_rect.min, Pos2::new(main_rect.max.x, main_rect.min.y + bench_h));
                let wave_rect = Rect::from_min_max(Pos2::new(main_rect.min.x, bench_rect.max.y), Pos2::new(main_rect.max.x, main_rect.max.y - uart_h));
                let uart_rect = Rect::from_min_max(Pos2::new(main_rect.min.x, wave_rect.max.y), main_rect.max);

                if !self.snap.connected {
                    self.paint_waveform_area(ui, bench_rect, pal);
                } else {
                    let acts = paint_full_bench(
                        ui,
                        bench_rect,
                        pal,
                        &self.workspace_geom,
                        &mut self.bench_data,
                        &self.bench_state,
                        &leds_raw,
                        &plugged_clicks,
                        &self.snap.click_state,
                        &self.oled_textures,
                        &click_values,
                        &mut self.bench_canvas,
                    );
                    self.handle_bench_actions(ui.ctx(), acts);
                }
                self.paint_waveform_area(ui, wave_rect, pal);
                self.paint_uart_area(ui, uart_rect, pal);

                h_splitter(
                    ui,
                    "sim_split_bench_wave",
                    wave_rect.min.y,
                    wave_rect.x_range(),
                    &mut self.split_bench_h,
                    default_bench_h,
                    150.0,
                    max_bench_h,
                    false,
                    pal,
                );
                h_splitter(
                    ui,
                    "sim_split_uart",
                    uart_rect.min.y,
                    uart_rect.x_range(),
                    &mut self.uart_h,
                    195.0,
                    84.0,
                    max_uart_h,
                    true,
                    pal,
                );
            }
            SimViewMode::Trace => {
                let max_uart_h = (main_rect.height() - 140.0).max(96.0);
                let uart_h = self.uart_h.clamp(84.0, max_uart_h);
                let wave_rect = Rect::from_min_max(main_rect.min, Pos2::new(main_rect.max.x, main_rect.max.y - uart_h));
                let uart_rect = Rect::from_min_max(Pos2::new(main_rect.min.x, wave_rect.max.y), main_rect.max);

                self.paint_waveform_area(ui, wave_rect, pal);
                self.paint_uart_area(ui, uart_rect, pal);
                h_splitter(
                    ui,
                    "sim_trace_uart",
                    uart_rect.min.y,
                    uart_rect.x_range(),
                    &mut self.uart_h,
                    220.0,
                    84.0,
                    max_uart_h,
                    true,
                    pal,
                );
            }
        }

        if self.show_inspector && side_w > 120.0 {
            let side_rect = Rect::from_min_max(Pos2::new(main_rect.max.x, avail.min.y), avail.max);
            ui.painter().rect_filled(side_rect, CornerRadius::ZERO, pal.chrome);
            let mut side_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(side_rect.shrink2(Vec2::new(10.0, 8.0)))
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            self.paint_inspector(&mut side_ui, ctx);
            v_splitter(
                ui,
                "sim_inspector_split",
                side_rect.min.x,
                side_rect.y_range(),
                &mut self.inspector_w,
                276.0,
                180.0,
                max_insp_w,
                true,
                pal,
            );
        }

        if self.board_picker_open {
            self.paint_board_picker(ui.ctx(), pal);
        }
        if self.click_picker_open {
            self.paint_click_picker(ui.ctx(), pal);
        }
        if self.advisor_open {
            self.paint_part_advisor(ui.ctx(), ctx);
        }
        if self.silicon_open {
            self.paint_silicon_inspector(ui.ctx(), ctx);
        }
    }

    fn paint_silicon_inspector(&mut self, egui_ctx: &egui::Context, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;
        let mut close_me = false;
        let mut reload_dev: Option<String> = None;
        let mut open_pdf_dev: Option<String> = None;
        let mut sim_synth_dev: Option<String> = None;
        let mut ask_plato_prompt: Option<String> = None;

        if egui_ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_me = true;
        }

        let screen = egui_ctx.screen_rect();
        egui::Area::new(egui::Id::new("sim_silicon_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(egui_ctx, |ui| {
                let r = ui.allocate_response(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha(if pal.is_light { 50 } else { 145 }),
                );
                if r.clicked() {
                    close_me = true;
                }
            });

        let modal_w = (screen.width() - 68.0).clamp(640.0, 1080.0);
        let modal_h = (screen.height() - 84.0).clamp(460.0, 780.0);
        let active_bench_dev = self.active_board_device_name();
        let installed_cnt = jac_core::dfp::installed_dfp_count();
        let dev_arc = self.silicon_device.clone();

        egui::Area::new(egui::Id::new("sim_silicon_modal"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(egui_ctx, |ui| {
                egui::Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(egui::Shadow {
                        offset: [0, 16],
                        blur: 36,
                        spread: 0,
                        color: Color32::from_black_alpha(185),
                    })
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_min_width(modal_w);
                        ui.set_max_width(modal_w);
                        ui.set_min_height(modal_h);
                        ui.set_max_height(modal_h);

                        // Header
                        ui.horizontal(|ui| {
                            ui.set_width(modal_w);
                            ui.label(
                                RichText::new("🔬 Microchip DFP Silicon Inspector")
                                    .strong()
                                    .size(16.0)
                                    .color(pal.fg),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{installed_cnt} local .atdf / .PIC silicon files"
                                ))
                                .monospace()
                                .size(10.5)
                                .color(pal.dim),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("✕").clicked() {
                                    close_me = true;
                                }
                                if let Some(d) = &dev_arc {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("▶ Sim IC")
                                                    .size(10.5)
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(pal.accent)
                                            .corner_radius(CornerRadius::same(4)),
                                        )
                                        .on_hover_text("Synthesize & simulate this exact MCU live in Renode from local DFP")
                                        .clicked()
                                    {
                                        sim_synth_dev = Some(d.name.clone());
                                        close_me = true;
                                    }
                                    if ui.small_button("📖 PDF").clicked() {
                                        open_pdf_dev = Some(d.name.clone());
                                        close_me = true;
                                    }
                                }
                                if ui.small_button(format!("Active ({active_bench_dev})")).clicked() {
                                    reload_dev = Some(active_bench_dev.clone());
                                }
                            });
                        });

                        ui.add_space(6.0);

                        // Device Switcher + Tabs
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let te = ui.add(
                                egui::TextEdit::singleline(&mut self.silicon_device_input)
                                    .hint_text("Device (e.g. ATSAML21E18B, PIC32CM1216MC00048, PIC16LF18446, AVR128DB48)")
                                    .desired_width(270.0),
                            );
                            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if enter || ui.small_button("Load").clicked() {
                                reload_dev = Some(self.silicon_device_input.clone());
                            }
                            ui.separator();
                            for (idx, lbl) in [
                                (0u8, "Overview & Peripherals"),
                                (1u8, "Pinout & Pinmux"),
                                (2u8, "Registers & Bitfields"),
                            ] {
                                let sel = self.silicon_tab == idx;
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(lbl)
                                                .size(11.5)
                                                .color(if sel { Color32::WHITE } else { pal.fg }),
                                        )
                                        .fill(if sel { pal.violet } else { pal.surface })
                                        .corner_radius(CornerRadius::same(5)),
                                    )
                                    .clicked()
                                {
                                    self.silicon_tab = idx;
                                }
                            }
                            if self.silicon_tab >= 1 {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.silicon_filter)
                                        .hint_text(if self.silicon_tab == 1 {
                                            "Filter pad/signal (ADC, SERCOM, PA04)..."
                                        } else {
                                            "Filter register or bitfield..."
                                        })
                                        .desired_width(210.0),
                                );
                            }
                        });

                        ui.add_space(8.0);

                        if let Some(err) = &self.silicon_err {
                            ui.label(RichText::new(err).size(12.0).color(pal.error));
                        } else if let Some(dev) = &dev_arc {
                            let body_h = (modal_h - 104.0).max(220.0);
                            match self.silicon_tab {
                                0 => {
                                    // Overview: Memory Map + Peripheral Counts + Base Addresses
                                    ScrollArea::vertical()
                                        .id_salt("silicon_overview_scroll")
                                        .max_height(body_h)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} · {} · {} · {}",
                                                    dev.name,
                                                    dev.format,
                                                    dev.architecture,
                                                    dev.source_file
                                                        .file_name()
                                                        .and_then(|s| s.to_str())
                                                        .unwrap_or("")
                                                ))
                                                .monospace()
                                                .size(11.5)
                                                .color(pal.accent),
                                            );
                                            ui.add_space(6.0);

                                            ui.label(RichText::new("MEMORY MAP").size(10.5).strong().color(pal.dim));
                                            ui.add_space(3.0);
                                            ui.horizontal_wrapped(|ui| {
                                                for m in dev.memories.iter().take(12) {
                                                    let sz = if m.size_bytes >= 1024 {
                                                        format!("{} KB", m.size_bytes / 1024)
                                                    } else {
                                                        format!("{} B", m.size_bytes)
                                                    };
                                                    egui::Frame::NONE
                                                        .fill(pal.surface)
                                                        .stroke(Stroke::new(1.0_f32, pal.border))
                                                        .corner_radius(CornerRadius::same(6))
                                                        .inner_margin(Margin::symmetric(8, 5))
                                                        .show(ui, |ui| {
                                                            ui.vertical(|ui| {
                                                                ui.label(RichText::new(&m.name).monospace().strong().size(11.0).color(pal.fg));
                                                                ui.label(
                                                                    RichText::new(format!("{sz} @ 0x{:08X}", m.start))
                                                                        .monospace()
                                                                        .size(10.0)
                                                                        .color(pal.success),
                                                                );
                                                            });
                                                        });
                                                }
                                            });

                                            ui.add_space(10.0);
                                            ui.label(
                                                RichText::new(format!(
                                                    "ON-CHIP PERIPHERALS ({} MODULES · {} INSTANCES — CLICK TO INSPECT REGISTERS)",
                                                    dev.peripheral_counts.len(),
                                                    dev.peripherals.len()
                                                ))
                                                .size(10.5)
                                                .strong()
                                                .color(pal.dim),
                                            );
                                            ui.add_space(4.0);
                                            ui.horizontal_wrapped(|ui| {
                                                for (mod_name, cnt) in &dev.peripheral_counts {
                                                    let lbl = if *cnt > 1 {
                                                        format!("{mod_name} ×{cnt}")
                                                    } else {
                                                        mod_name.clone()
                                                    };
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new(lbl).monospace().size(11.0).color(pal.fg),
                                                            )
                                                            .fill(pal.surface)
                                                            .stroke(Stroke::new(1.0_f32, pal.border))
                                                            .corner_radius(CornerRadius::same(5)),
                                                        )
                                                        .clicked()
                                                    {
                                                        self.silicon_selected_module = mod_name.clone();
                                                        self.silicon_tab = 2;
                                                    }
                                                }
                                            });

                                            ui.add_space(10.0);
                                            ui.label(RichText::new("PERIPHERAL BASE ADDRESSES").size(10.5).strong().color(pal.dim));
                                            ui.add_space(4.0);
                                            for p in dev.peripherals.iter().filter(|p| p.base_addr.is_some()) {
                                                ui.horizontal(|ui| {
                                                    ui.label(RichText::new(&p.instance).monospace().strong().size(11.0).color(pal.fg));
                                                    ui.label(
                                                        RichText::new(format!("0x{:08X}", p.base_addr.unwrap_or(0)))
                                                            .monospace()
                                                            .size(11.0)
                                                            .color(pal.accent),
                                                    );
                                                    ui.label(
                                                        RichText::new(format!("{} · {} mux signals", p.module, p.signals_count))
                                                            .size(10.5)
                                                            .color(pal.dim),
                                                    );
                                                });
                                            }
                                        });
                                }
                                1 => {
                                    // Pinout & Pinmux Table
                                    let f_lc = self.silicon_filter.trim().to_ascii_lowercase();
                                    ScrollArea::vertical()
                                        .id_salt("silicon_pinout_scroll")
                                        .max_height(body_h)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            if let Some(po) = dev.pinouts.first() {
                                                ui.label(
                                                    RichText::new(format!(
                                                        "PACKAGE: {} ({} PINS)",
                                                        po.package_name,
                                                        po.pins.len()
                                                    ))
                                                    .size(10.5)
                                                    .strong()
                                                    .color(pal.accent),
                                                );
                                                ui.add_space(4.0);
                                                for pin in &po.pins {
                                                    if !f_lc.is_empty()
                                                        && !pin.pad.to_ascii_lowercase().contains(&f_lc)
                                                        && pin.position.to_ascii_lowercase() != f_lc
                                                        && !pin.functions.iter().any(|fn_s| fn_s.to_ascii_lowercase().contains(&f_lc))
                                                    {
                                                        continue;
                                                    }
                                                    egui::Frame::NONE
                                                        .fill(pal.surface)
                                                        .stroke(Stroke::new(1.0_f32, pal.border))
                                                        .corner_radius(CornerRadius::same(5))
                                                        .inner_margin(Margin::symmetric(8, 4))
                                                        .show(ui, |ui| {
                                                            ui.set_width((modal_w - 32.0).max(300.0));
                                                            ui.horizontal_wrapped(|ui| {
                                                                ui.label(
                                                                    RichText::new(format!("#{}", pin.position))
                                                                        .monospace()
                                                                        .size(11.0)
                                                                        .color(pal.dim),
                                                                );
                                                                ui.label(
                                                                    RichText::new(&pin.pad)
                                                                        .monospace()
                                                                        .strong()
                                                                        .size(11.5)
                                                                        .color(pal.fg),
                                                                );
                                                                let fns = if pin.functions.is_empty() {
                                                                    "—".to_string()
                                                                } else {
                                                                    pin.functions.join("  ·  ")
                                                                };
                                                                ui.label(
                                                                    RichText::new(fns)
                                                                        .monospace()
                                                                        .size(10.5)
                                                                        .color(pal.accent),
                                                                );
                                                            });
                                                        });
                                                    ui.add_space(3.0);
                                                }
                                            } else {
                                                ui.label(RichText::new("No pinout data in this DFP.").color(pal.dim));
                                            }
                                        });
                                }
                                _ => {
                                    // Registers & Bitfields: Left module list + Right register detail cards
                                    let f_lc = self.silicon_filter.trim().to_ascii_lowercase();
                                    let left_w = 185.0_f32;
                                    let right_w = (modal_w - left_w - 42.0).max(260.0);
                                    ui.horizontal_top(|ui| {
                                        // Module Selector (explicit vertical container so items stack cleanly!)
                                        ui.vertical(|ui| {
                                            ui.set_width(left_w);
                                            ui.set_max_width(left_w);
                                            ScrollArea::vertical()
                                                .id_salt("silicon_reg_mod_list")
                                                .max_height(body_h)
                                                .auto_shrink([false, false])
                                                .show(ui, |ui| {
                                                    ui.set_width(left_w - 8.0);
                                                    for g in &dev.register_groups {
                                                        let sel = self.silicon_selected_module == g.name
                                                            || self.silicon_selected_module == g.module;
                                                        if ui
                                                            .selectable_label(
                                                                sel,
                                                                RichText::new(format!("{} ({})", g.name, g.registers.len()))
                                                                    .monospace()
                                                                    .size(11.0),
                                                            )
                                                            .clicked()
                                                        {
                                                            self.silicon_selected_module = g.name.clone();
                                                        }
                                                    }
                                                });
                                        });

                                        ui.separator();

                                        // Selected Register Group Detail (explicit vertical container!)
                                        ui.vertical(|ui| {
                                            ui.set_width(right_w);
                                            ui.set_max_width(right_w);
                                            ScrollArea::vertical()
                                                .id_salt("silicon_reg_detail_list")
                                                .max_height(body_h)
                                                .auto_shrink([false, false])
                                                .show(ui, |ui| {
                                                    ui.set_width(right_w - 10.0);
                                                    let active_grp = dev
                                                        .register_groups
                                                        .iter()
                                                        .find(|g| g.name == self.silicon_selected_module)
                                                        .or_else(|| {
                                                            dev.register_groups
                                                                .iter()
                                                                .find(|g| g.module == self.silicon_selected_module)
                                                        })
                                                        .or_else(|| dev.register_groups.first());

                                                    if let Some(grp) = active_grp {
                                                        ui.horizontal(|ui| {
                                                            ui.set_width((right_w - 16.0).max(200.0));
                                                            let base_s = grp
                                                                .base_addr
                                                                .map(|a| format!(" @ 0x{a:08X}"))
                                                                .unwrap_or_default();
                                                            ui.label(
                                                                RichText::new(format!("{}{} — {}", grp.name, base_s, grp.caption))
                                                                    .strong()
                                                                    .size(12.5)
                                                                    .color(pal.accent),
                                                            );
                                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                                if ui.small_button("✨ Ask Plato to Write C Init").clicked() {
                                                                    ask_plato_prompt = Some(format!(
                                                                        "Use `jac__inspect_silicon` on `{}` (section `registers`, filter `{}`) and write clean, zero-hallucination bare-metal C initialization code using the exact register names and bitfield masks.",
                                                                        dev.name, grp.name
                                                                    ));
                                                                    close_me = true;
                                                                }
                                                            });
                                                        });
                                                        ui.add_space(5.0);

                                                        for reg in &grp.registers {
                                                            if !f_lc.is_empty()
                                                                && !reg.name.to_ascii_lowercase().contains(&f_lc)
                                                                && !reg.caption.to_ascii_lowercase().contains(&f_lc)
                                                                && !reg.bitfields.iter().any(|b| b.name.to_ascii_lowercase().contains(&f_lc))
                                                            {
                                                                continue;
                                                            }
                                                            egui::Frame::NONE
                                                                .fill(pal.surface)
                                                                .stroke(Stroke::new(1.0_f32, pal.border))
                                                                .corner_radius(CornerRadius::same(6))
                                                                .inner_margin(Margin::symmetric(9, 6))
                                                                .show(ui, |ui| {
                                                                    ui.set_width((right_w - 30.0).max(200.0));
                                                                    ui.vertical(|ui| {
                                                                        ui.horizontal_wrapped(|ui| {
                                                                            ui.label(
                                                                                RichText::new(&reg.name)
                                                                                    .monospace()
                                                                                    .strong()
                                                                                    .size(12.0)
                                                                                    .color(pal.fg),
                                                                            );
                                                                            let addr_lbl = if let Some(b) = grp.base_addr {
                                                                                if dev.format == "PIC-EDC" {
                                                                                    format!("0x{:X}", reg.offset)
                                                                                } else {
                                                                                    format!("+0x{:02X} (0x{:08X})", reg.offset, b + reg.offset)
                                                                                }
                                                                            } else {
                                                                                format!("0x{:02X}", reg.offset)
                                                                            };
                                                                            ui.label(
                                                                                RichText::new(addr_lbl)
                                                                                    .monospace()
                                                                                    .size(10.5)
                                                                                    .color(pal.accent),
                                                                            );
                                                                            ui.label(
                                                                                RichText::new(format!(
                                                                                    "{}B · {} · rst {}",
                                                                                    reg.size_bytes,
                                                                                    reg.rw,
                                                                                    reg.reset_val
                                                                                        .map(|v| format!("0x{v:X}"))
                                                                                        .unwrap_or_else(|| "—".into())
                                                                                ))
                                                                                .monospace()
                                                                                .size(10.0)
                                                                                .color(pal.dim),
                                                                            );
                                                                            if !reg.caption.is_empty() {
                                                                                ui.label(
                                                                                    RichText::new(&reg.caption)
                                                                                        .size(10.5)
                                                                                        .color(pal.dim),
                                                                                );
                                                                            }
                                                                        });
                                                                        if !reg.bitfields.is_empty() {
                                                                            ui.add_space(3.0);
                                                                            ui.horizontal_wrapped(|ui| {
                                                                                for bf in &reg.bitfields {
                                                                                    egui::Frame::NONE
                                                                                        .fill(pal.tool_bg)
                                                                                        .corner_radius(CornerRadius::same(4))
                                                                                        .inner_margin(Margin::symmetric(5, 2))
                                                                                        .show(ui, |ui| {
                                                                                            ui.label(
                                                                                                RichText::new(format!(
                                                                                                    "{} {} (0x{:X})",
                                                                                                    bf.name, bf.bit_range, bf.mask
                                                                                                ))
                                                                                                .monospace()
                                                                                                .size(10.0)
                                                                                                .color(pal.success),
                                                                                            )
                                                                                            .on_hover_text(&bf.caption);
                                                                                        });
                                                                                }
                                                                            });
                                                                        }
                                                                    });
                                                                });
                                                            ui.add_space(4.0);
                                                        }
                                                    }
                                                });
                                        });
                                    });
                                }
                            }
                        }
                    });
            });

        if let Some(d) = reload_dev {
            self.load_silicon_for_modal(&d);
        }
        if let Some(d) = open_pdf_dev {
            self.open_datasheet_for_device(egui_ctx.clone(), d);
        }
        if let Some(d) = sim_synth_dev {
            self.synthesize_and_select_chip(egui_ctx.clone(), &d);
        }
        if let Some(prompt) = ask_plato_prompt {
            ctx.seed_chat = Some(prompt);
        }
        if close_me {
            self.silicon_open = false;
        }
    }

    fn paint_part_advisor(&mut self, egui_ctx: &egui::Context, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;
        let mut close_me = false;
        let mut open_pdf_for: Option<String> = None;
        let mut open_silicon_for: Option<String> = None;
        let mut drop_pcb_for: Option<String> = None;
        let mut sim_board_pick: Option<String> = None;
        let mut sim_synth_pick: Option<String> = None;
        let mut ask_plato_prompt: Option<String> = None;
        let mut set_compare_dev: Option<Option<String>> = None;

        if egui_ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_me = true;
        }

        let screen = egui_ctx.screen_rect();
        egui::Area::new(egui::Id::new("sim_part_advisor_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(egui_ctx, |ui| {
                let r = ui.allocate_response(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha(if pal.is_light { 50 } else { 140 }),
                );
                if r.clicked() {
                    close_me = true;
                }
            });

        let catalog = jac_core::microchip::load_catalog();
        let total_parts = catalog.len();
        let pq = jac_core::microchip::PartQuery {
            query: self.advisor_query.clone(),
            arch_group: if self.advisor_arch == "All" {
                None
            } else {
                Some(self.advisor_arch.clone())
            },
            only_ultra_low_power: self.advisor_ultra_low,
            only_sim_ready: self.advisor_sim_only,
            sort_by: "lowest_power".into(),
            limit: 45,
            ..Default::default()
        };
        let results = jac_core::microchip::search_parts(catalog, &pq);

        let compare_pair = self.advisor_compare_dev.as_deref().and_then(|name| {
            let base = jac_core::microchip::find_device_by_name(catalog, name)?;
            let alts = jac_core::microchip::find_lower_power_alternatives(catalog, base, 5);
            Some((base, alts))
        });

        let modal_w = (screen.width() - 72.0).clamp(620.0, 1020.0);
        let modal_h = (screen.height() - 88.0).clamp(440.0, 740.0);
        let active_bench_dev = self.active_board_device_name();

        egui::Area::new(egui::Id::new("sim_part_advisor_modal"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(egui_ctx, |ui| {
                egui::Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(egui::Shadow {
                        offset: [0, 16],
                        blur: 36,
                        spread: 0,
                        color: Color32::from_black_alpha(180),
                    })
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_min_width(modal_w);
                        ui.set_max_width(modal_w);
                        ui.set_min_height(modal_h);
                        ui.set_max_height(modal_h);

                        // Header
                        ui.horizontal(|ui| {
                            ui.set_width(modal_w);
                            ui.label(
                                RichText::new("⚡ Microchip Lowest-Power & Parametric Advisor")
                                    .strong()
                                    .size(16.0)
                                    .color(pal.fg),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{total_parts} DFP devices · ranked lowest power first"
                                ))
                                .monospace()
                                .size(10.5)
                                .color(pal.dim),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("✕").clicked() {
                                    close_me = true;
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(format!("Compare Active ({active_bench_dev})"))
                                                .size(10.5)
                                                .color(pal.accent),
                                        )
                                        .fill(pal.accent.gamma_multiply(0.14))
                                        .corner_radius(CornerRadius::same(5)),
                                    )
                                    .clicked()
                                {
                                    set_compare_dev = Some(Some(active_bench_dev.clone()));
                                }
                            });
                        });

                        ui.add_space(6.0);

                        // Mode Switcher: Part Catalog vs Interactive Battery & Power Budget Calculator
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (is_pwr, lbl) in [
                                (false, "📋 Part Catalog & Migration"),
                                (true, "🔋 Battery-Life & Power Budget"),
                            ] {
                                let sel = self.advisor_power_tab == is_pwr;
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(lbl)
                                                .size(11.5)
                                                .strong()
                                                .color(if sel { Color32::WHITE } else { pal.fg }),
                                        )
                                        .fill(if sel {
                                            if is_pwr { pal.success } else { pal.accent }
                                        } else {
                                            pal.surface
                                        })
                                        .corner_radius(CornerRadius::same(5)),
                                    )
                                    .clicked()
                                {
                                    self.advisor_power_tab = is_pwr;
                                    if is_pwr && self.advisor_compare_dev.is_none() {
                                        self.advisor_compare_dev = Some(active_bench_dev.clone());
                                    }
                                }
                            }
                        });

                        ui.add_space(8.0);

                        if self.advisor_power_tab {
                            // Interactive Battery-Life & Power-Budget Calculator UI
                            let presets = jac_core::microchip::BATTERY_PRESETS;
                            let preset = presets[self.power_battery_idx.min(presets.len() - 1)];
                            let workload = jac_core::microchip::PowerWorkload {
                                battery_label: preset.label.into(),
                                battery_mah: preset.mah,
                                usable_factor: preset.usable_factor,
                                self_discharge_ua: preset.self_discharge_ua,
                                active_mhz: self.power_active_mhz,
                                active_ms: self.power_active_ms,
                                period_s: self.power_period_s,
                                deep_sleep: self.power_deep_sleep,
                                external_active_ma: self.power_ext_active_ma,
                                external_sleep_ua: self.power_ext_sleep_ua,
                            };

                            // Battery Presets Row
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("BATTERY:").size(10.5).strong().color(pal.dim));
                                for (i, b) in presets.iter().enumerate() {
                                    let sel = self.power_battery_idx == i;
                                    if ui
                                        .selectable_label(sel, RichText::new(b.id.to_uppercase()).monospace().size(11.0))
                                        .on_hover_text(b.label)
                                        .clicked()
                                    {
                                        self.power_battery_idx = i;
                                    }
                                }
                                ui.separator();
                                ui.label(RichText::new(preset.label).size(11.0).color(pal.accent));
                            });

                            ui.add_space(6.0);

                            // Interactive Workload Sliders
                            egui::Frame::NONE
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(7))
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_width((modal_w - 28.0).max(320.0));
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 12.0;
                                        ui.add(
                                            egui::Slider::new(&mut self.power_active_mhz, 1.0..=64.0)
                                                .text("Active MHz")
                                                .fixed_decimals(1),
                                        );
                                        ui.add(
                                            egui::Slider::new(&mut self.power_active_ms, 0.5..=250.0)
                                                .logarithmic(true)
                                                .text("Wake (ms)")
                                                .fixed_decimals(1),
                                        );
                                        ui.add(
                                            egui::Slider::new(&mut self.power_period_s, 0.1..=3600.0)
                                                .logarithmic(true)
                                                .text("Period (s)")
                                                .fixed_decimals(1),
                                        );
                                    });
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 12.0;
                                        ui.add(
                                            egui::Slider::new(&mut self.power_ext_active_ma, 0.0..=50.0)
                                                .text("Sensor/RF Burst (+mA)")
                                                .fixed_decimals(1),
                                        );
                                        ui.add(
                                            egui::Slider::new(&mut self.power_ext_sleep_ua, 0.0..=20.0)
                                                .text("Ext Sleep (+µA)")
                                                .fixed_decimals(1),
                                        );
                                        ui.checkbox(
                                            &mut self.power_deep_sleep,
                                            RichText::new("Deep Sleep / Backup Mode").size(11.0).color(pal.success),
                                        );
                                    });
                                });

                            ui.add_space(8.0);

                            // Live Comparison Bars across Baseline MCU + Top Lower-Power Alternatives
                            let base_name = self
                                .advisor_compare_dev
                                .clone()
                                .unwrap_or_else(|| active_bench_dev.clone());
                            let mut compare_devs: Vec<&jac_core::microchip::MicrochipDevice> = Vec::new();
                            if let Some(b) = jac_core::microchip::find_device_by_name(catalog, &base_name) {
                                compare_devs.push(b);
                                for alt in jac_core::microchip::find_lower_power_alternatives(catalog, b, 6) {
                                    if !compare_devs.iter().any(|x| x.name == alt.name) {
                                        compare_devs.push(alt);
                                    }
                                }
                            }
                            let rows: Vec<jac_core::microchip::PowerBudgetRow> = compare_devs
                                .iter()
                                .map(|d| jac_core::microchip::estimate_power_budget(d, &workload))
                                .collect();
                            let max_days = rows
                                .iter()
                                .map(|r| r.battery_days)
                                .fold(1.0_f64, f64::max);
                            let base_days = rows
                                .first()
                                .map(|r| r.battery_days)
                                .unwrap_or(1.0)
                                .max(0.0001);

                            ui.horizontal(|ui| {
                                let duty = (self.power_active_ms / (self.power_period_s * 1000.0) * 100.0).clamp(0.0, 100.0);
                                ui.label(
                                    RichText::new(format!(
                                        "ESTIMATED BATTERY LIFE ({duty:.3}% DUTY CYCLE · BASELINE: {base_name})"
                                    ))
                                    .size(10.5)
                                    .strong()
                                    .color(pal.accent),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui.small_button("✨ Ask Plato Full Report").clicked() {
                                        ask_plato_prompt = Some(format!(
                                            "Use `jac__power_budget` on `[\"{base_name}\"]` with battery `{}` (wake {:.1} ms @ {:.1} MHz every {:.1} s, sleep_mode `{}`, external_active_ma {:.1}, external_sleep_ua {:.1}) and explain which Microchip MCU maximizes battery life.",
                                            preset.id,
                                            self.power_active_ms,
                                            self.power_active_mhz,
                                            self.power_period_s,
                                            if self.power_deep_sleep { "deep_sleep" } else { "standby" },
                                            self.power_ext_active_ma,
                                            self.power_ext_sleep_ua
                                        ));
                                        close_me = true;
                                    }
                                });
                            });
                            ui.add_space(4.0);

                            ScrollArea::vertical()
                                .id_salt("sim_power_budget_rows")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    for (idx, r) in rows.iter().enumerate() {
                                        let is_base = idx == 0;
                                        let mult = r.battery_days / base_days;
                                        let bar_frac = (r.battery_days / max_days).clamp(0.04, 1.0) as f32;
                                        egui::Frame::NONE
                                            .fill(if is_base {
                                                pal.accent.gamma_multiply(0.10)
                                            } else {
                                                pal.surface
                                            })
                                            .stroke(Stroke::new(
                                                1.0_f32,
                                                if is_base { pal.accent } else { pal.border },
                                            ))
                                            .corner_radius(CornerRadius::same(6))
                                            .inner_margin(Margin::symmetric(10, 7))
                                            .show(ui, |ui| {
                                                ui.set_width((modal_w - 30.0).max(320.0));
                                                ui.vertical(|ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{}{}",
                                                                r.device_name,
                                                                if is_base { " (ref)" } else { "" }
                                                            ))
                                                            .monospace()
                                                            .strong()
                                                            .size(12.0)
                                                            .color(pal.fg),
                                                        );
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{} · Avg {:.2} µA (Active {:.0}% / Sleep {:.0}%)",
                                                                r.family,
                                                                r.avg_ua,
                                                                r.active_share_pct,
                                                                r.sleep_share_pct
                                                            ))
                                                            .size(10.5)
                                                            .color(pal.dim),
                                                        );
                                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                            let dur = jac_core::microchip::format_duration_human(r.battery_days);
                                                            ui.label(
                                                                RichText::new(if is_base {
                                                                    dur
                                                                } else {
                                                                    format!("{dur}  ({mult:.2}×)")
                                                                })
                                                                .monospace()
                                                                .strong()
                                                                .size(12.0)
                                                                .color(if is_base { pal.accent } else { pal.success }),
                                                            );
                                                        });
                                                    });
                                                    ui.add_space(4.0);
                                                    let bar_w = (modal_w - 54.0).max(200.0);
                                                    let (brect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 8.0), egui::Sense::hover());
                                                    ui.painter().rect_filled(brect, CornerRadius::same(4), pal.tool_bg);
                                                    ui.painter().rect_filled(
                                                        Rect::from_min_size(brect.min, Vec2::new(bar_w * bar_frac, 8.0)),
                                                        CornerRadius::same(4),
                                                        if is_base { pal.accent } else { pal.success },
                                                    );
                                                });
                                            });
                                        ui.add_space(5.0);
                                    }
                                });
                        } else {
                        // Search & Filter Bar
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let te = ui.add(
                                egui::TextEdit::singleline(&mut self.advisor_query)
                                    .hint_text("Search part, core, peripheral (e.g. SAMD21, PIC16LF, Cortex-M23, LoRa, CAN)...")
                                    .desired_width(340.0),
                            );
                            if self.advisor_focus_req {
                                te.request_focus();
                                self.advisor_focus_req = false;
                            }
                            for arch in ["All", "ARM", "AVR", "PIC8", "PIC16", "dsPIC", "PIC32 MIPS", "Wireless"] {
                                let sel = self.advisor_arch == arch;
                                if ui
                                    .selectable_label(sel, RichText::new(arch).size(11.0))
                                    .clicked()
                                {
                                    self.advisor_arch = arch.to_string();
                                }
                            }
                            ui.checkbox(
                                &mut self.advisor_ultra_low,
                                RichText::new("Ultra-Low-Power (≤1.25µA)").size(11.0).color(pal.success),
                            );
                            ui.checkbox(
                                &mut self.advisor_sim_only,
                                RichText::new("JAC Sim Ready").size(11.0).color(pal.accent),
                            );
                        });

                        ui.add_space(8.0);

                        // Highlighted Lowest-Power Migration Card when a reference device is selected
                        if let Some((base, alts)) = compare_pair {
                            egui::Frame::NONE
                                .fill(pal.accent.gamma_multiply(0.08))
                                .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.45)))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_width((modal_w - 22.0).max(320.0));
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(format!(
                                                    "LOWEST-POWER MIGRATION FOR {} ({} · {:.0} µA/MHz · {:.2} µA sleep)",
                                                    base.name, base.family, base.active_ua_mhz, base.sleep_ua
                                                ))
                                                .strong()
                                                .size(11.5)
                                                .color(pal.accent),
                                            );
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                if ui.small_button("Clear").clicked() {
                                                    set_compare_dev = Some(None);
                                                }
                                                if ui.small_button("✨ Ask Plato").clicked() {
                                                    ask_plato_prompt = Some(format!(
                                                        "Use `jac__compare_microchip_power` on `{}` to compare its lowest-power Microchip alternatives, explain the migration tradeoffs, recommend the best Microchip Curiosity/Xplained dev board, and open its datasheet.",
                                                        base.name
                                                    ));
                                                    close_me = true;
                                                }
                                            });
                                        });
                                        ui.add_space(4.0);
                                        if alts.is_empty() {
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} is already in Microchip's lowest-power tier ({})!",
                                                    base.name, base.low_power_tech
                                                ))
                                                .size(11.0)
                                                .color(pal.success),
                                            );
                                        } else {
                                            for alt in alts {
                                                let pct = if base.sleep_ua > 0.001 {
                                                    ((base.sleep_ua - alt.sleep_ua) / base.sleep_ua * 100.0).max(0.0)
                                                } else {
                                                    0.0
                                                };
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(&alt.name)
                                                            .monospace()
                                                            .strong()
                                                            .size(11.5)
                                                            .color(pal.fg),
                                                    );
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{} · {:.0} µA/MHz · {:.2} µA sleep · {:.0} nA deep",
                                                            alt.family, alt.active_ua_mhz, alt.sleep_ua, alt.deep_sleep_na
                                                        ))
                                                        .size(10.5)
                                                        .color(pal.dim),
                                                    );
                                                    ui.label(
                                                        RichText::new(format!("-{pct:.0}% sleep"))
                                                            .strong()
                                                            .size(10.5)
                                                            .color(pal.success),
                                                    );
                                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                        if ui.small_button("📖 PDF").clicked() {
                                                            open_pdf_for = Some(alt.name.clone());
                                                            close_me = true;
                                                        }
                                                        if let Some(slug) = jac_core::microchip::extract_sim_board_id(alt) {
                                                            if ui.small_button("▶ Sim").clicked() {
                                                                sim_board_pick = Some(slug);
                                                                close_me = true;
                                                            }
                                                        }
                                                    });
                                                });
                                            }
                                        }
                                    });
                                });
                            ui.add_space(8.0);
                        }

                        // Scrollable Results List
                        ScrollArea::vertical()
                            .id_salt("sim_part_advisor_list")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if results.is_empty() {
                                    ui.label(
                                        RichText::new("No matching Microchip devices. Try clearing a filter.")
                                            .size(12.0)
                                            .color(pal.dim),
                                    );
                                }
                                for dev in results {
                                    egui::Frame::NONE
                                        .fill(pal.surface)
                                        .stroke(Stroke::new(1.0_f32, pal.border))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(10, 7))
                                        .show(ui, |ui| {
                                            ui.set_width((modal_w - 30.0).max(320.0));
                                            ui.vertical(|ui| {
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(&dev.name)
                                                            .monospace()
                                                            .strong()
                                                            .size(12.5)
                                                            .color(pal.fg),
                                                    );
                                                    ui.label(
                                                        RichText::new(format!("{} · {}", dev.family, dev.core))
                                                            .size(11.0)
                                                            .color(pal.accent),
                                                    );
                                                    let flash_s = dev
                                                        .flash_kb
                                                        .map(|k| format!("{k}KB Flash"))
                                                        .unwrap_or_default();
                                                    let pin_s = dev
                                                        .pins
                                                        .map(|p| format!("{p}p"))
                                                        .unwrap_or_default();
                                                    if !flash_s.is_empty() || !pin_s.is_empty() {
                                                        ui.label(
                                                            RichText::new(format!("{flash_s} {pin_s}").trim())
                                                                .monospace()
                                                                .size(10.5)
                                                                .color(pal.dim),
                                                        );
                                                    }
                                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                        if ui.small_button("✨ Ask").clicked() {
                                                            ask_plato_prompt = Some(format!(
                                                                "Show me the lowest-power Microchip alternatives to `{}` and compare their sleep/active power, peripherals, and Microchip dev tools.",
                                                                dev.name
                                                            ));
                                                            close_me = true;
                                                        }
                                                        if ui.small_button("📖 PDF").clicked() {
                                                            open_pdf_for = Some(dev.name.clone());
                                                            close_me = true;
                                                        }
                                                        if ui.small_button("🔬 Silicon").clicked() {
                                                            open_silicon_for = Some(dev.name.clone());
                                                            close_me = true;
                                                        }
                                                        if ui.small_button("⚡ PCB").on_hover_text("Drop starter MCU schematic & PCB into KiCad workspace").clicked() {
                                                            drop_pcb_for = Some(dev.name.clone());
                                                            close_me = true;
                                                        }
                                                        if ui.small_button("⚡ Lower Power").clicked() {
                                                            set_compare_dev = Some(Some(dev.name.clone()));
                                                        }
                                                        if let Some(slug) = jac_core::microchip::extract_sim_board_id(dev) {
                                                            if ui
                                                                .add(
                                                                    egui::Button::new(
                                                                        RichText::new("▶ Sim")
                                                                            .size(10.5)
                                                                            .color(Color32::WHITE),
                                                                    )
                                                                    .fill(pal.accent)
                                                                    .corner_radius(CornerRadius::same(4)),
                                                                )
                                                                .clicked()
                                                            {
                                                                sim_board_pick = Some(slug);
                                                                close_me = true;
                                                            }
                                                        } else if ui
                                                            .add(
                                                                egui::Button::new(
                                                                    RichText::new("⚡ Sim IC")
                                                                        .size(10.5)
                                                                        .color(Color32::WHITE),
                                                                )
                                                                .fill(Color32::from_rgb(76, 52, 128))
                                                                .corner_radius(CornerRadius::same(4)),
                                                            )
                                                            .on_hover_text("On-demand synthesize & simulate this bare MCU live in Renode from your local Microchip DFP")
                                                            .clicked()
                                                        {
                                                            sim_synth_pick = Some(dev.name.clone());
                                                            close_me = true;
                                                        }
                                                    });
                                                });
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "Active: {:.0} µA/MHz  ·  Sleep: {:.2} µA  ·  Deep Sleep: {:.0} nA  ·  {}",
                                                            dev.active_ua_mhz,
                                                            dev.sleep_ua,
                                                            dev.deep_sleep_na,
                                                            dev.vdd_range
                                                        ))
                                                        .monospace()
                                                        .size(10.5)
                                                        .color(pal.success),
                                                    );
                                                    ui.label(
                                                        RichText::new(format!("· {}", dev.low_power_tech))
                                                            .size(10.5)
                                                            .color(pal.dim),
                                                    );
                                                });
                                                if !dev.sim_boards.is_empty() {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "JAC Renode Board: {}",
                                                            dev.sim_boards.join(", ")
                                                        ))
                                                        .size(10.0)
                                                        .color(pal.accent),
                                                    );
                                                }
                                            });
                                        });
                                    ui.add_space(5.0);
                                }
                            });
                        }
                    });
            });

        if let Some(next_cmp) = set_compare_dev {
            self.advisor_compare_dev = next_cmp;
        }
        if let Some(dev_name) = open_pdf_for {
            self.open_datasheet_for_device(egui_ctx.clone(), dev_name);
        }
        if let Some(dev_name) = open_silicon_for {
            self.open_silicon_inspector(Some(dev_name), Some("overview"), None);
        }
        if let Some(dev_name) = drop_pcb_for {
            self.drop_device_to_pcb(egui_ctx.clone(), dev_name);
        }
        if let Some(slug) = sim_board_pick {
            self.select_board(egui_ctx.clone(), &slug);
        }
        if let Some(dev_name) = sim_synth_pick {
            self.synthesize_and_select_chip(egui_ctx.clone(), &dev_name);
        }
        if let Some(prompt) = ask_plato_prompt {
            ctx.seed_chat = Some(prompt);
        }
        if close_me {
            self.advisor_open = false;
        }
    }

    fn paint_board_picker(&mut self, egui_ctx: &egui::Context, pal: &jac_ui::theme::JacPalette) {
        let mut close_me = false;
        let mut pick_id: Option<String> = None;
        let mut synth_dev: Option<String> = None;
        if egui_ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_me = true;
        }

        let screen = egui_ctx.screen_rect();
        egui::Area::new(egui::Id::new("sim_board_picker_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(egui_ctx, |ui| {
                let r = ui.allocate_response(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha(if pal.is_light { 50 } else { 135 }),
                );
                if r.clicked() {
                    close_me = true;
                }
            });

        let cur_id = self
            .snap
            .boards
            .first()
            .map(|b| b.board_id.clone())
            .unwrap_or_default();
        let total_boards = self.board_catalog.len();
        let arm_count = self.board_catalog.iter().filter(|e| e.c_studio_ready).count();
        let other_count = total_boards.saturating_sub(arm_count);

        // Collect sorted vendor list for instant vendor filtering
        let mut vendors: Vec<String> = self
            .board_catalog
            .iter()
            .map(|e| e.vendor.clone())
            .filter(|v| !v.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        vendors.insert(0, "All".into());
        if !vendors.iter().any(|v| v == &self.board_picker_vendor) {
            self.board_picker_vendor = "All".into();
        }

        let q = self.board_picker_query.trim().to_ascii_lowercase();
        let filter = self.board_picker_filter;
        let vendor_filter = self.board_picker_vendor.clone();
        let filtered: Vec<BoardCatalogEntry> = self
            .board_catalog
            .iter()
            .filter(|e| {
                if !filter.matches(e) {
                    return false;
                }
                if vendor_filter != "All" && !e.vendor.eq_ignore_ascii_case(&vendor_filter) {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                e.name.to_ascii_lowercase().contains(&q)
                    || e.id.to_ascii_lowercase().contains(&q)
                    || e.device.to_ascii_lowercase().contains(&q)
                    || e.part.to_ascii_lowercase().contains(&q)
                    || e.vendor.to_ascii_lowercase().contains(&q)
                    || e.category.to_ascii_lowercase().contains(&q)
                    || e.machine.to_ascii_lowercase().contains(&q)
                    || e.family.to_ascii_lowercase().contains(&q)
                    || e.form_factor.to_ascii_lowercase().contains(&q)
            })
            .cloned()
            .collect();

        let modal_w = (screen.width() - 80.0).clamp(560.0, 920.0);
        let modal_h = (screen.height() - 96.0).clamp(420.0, 680.0);
        let mut thumb_reqs: Vec<(String, PathBuf)> = Vec::new();

        egui::Area::new(egui::Id::new("sim_board_picker_modal"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(egui_ctx, |ui| {
                egui::Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(egui::Shadow {
                        offset: [0, 16],
                        blur: 36,
                        spread: 0,
                        color: Color32::from_black_alpha(175),
                    })
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_min_width(modal_w);
                        ui.set_max_width(modal_w);
                        ui.set_min_height(modal_h);
                        ui.set_max_height(modal_h);

                        // 1. Modal Header
                        ui.horizontal(|ui| {
                            ui.set_width(modal_w);
                            ui.label(
                                RichText::new("Select Hardware Board")
                                    .strong()
                                    .size(16.0)
                                    .color(pal.fg),
                            );
                            let header_meta = if self.board_catalog_loading && total_boards == 0 {
                                "Loading board catalog...".to_string()
                            } else if let Some(ref fs) = self.fleet_summary {
                                format!(
                                    "{} boards · {} verified chips · {} archs · {} vendors · {} C-Studio",
                                    total_boards.max(fs.boards),
                                    fs.verified_chips,
                                    fs.architectures.max(1),
                                    fs.vendors.max(vendors.len().saturating_sub(1)),
                                    arm_count
                                )
                            } else {
                                format!(
                                    "{total_boards} boards · {arm_count} C-Studio · {other_count} Multi-Arch / Bare"
                                )
                            };
                            ui.label(
                                RichText::new(header_meta)
                                    .monospace()
                                    .size(10.5)
                                    .color(pal.dim),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("✕").size(12.0).color(pal.dim))
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE),
                                    )
                                    .on_hover_text("Close (Esc)")
                                    .clicked()
                                {
                                    close_me = true;
                                }
                            });
                        });

                        ui.add_space(8.0);

                        // 2. Search Input Bar + Vendor Filter
                        ui.horizontal(|ui| {
                            let search_w = (modal_w - 188.0).max(260.0);
                            egui::Frame::NONE
                                .fill(pal.bg)
                                .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.55)))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.set_width(search_w);
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("❯").monospace().strong().size(12.0).color(pal.accent));
                                        let te = ui.add(
                                            egui::TextEdit::singleline(&mut self.board_picker_query)
                                                .hint_text("Search 840 boards by name, MCU, vendor, or part ID (e.g. SAM D21, AVR, PIC32, Adafruit)...")
                                                .font(FontId::monospace(12.0))
                                                .frame(false)
                                                .desired_width((search_w - 72.0).max(120.0)),
                                        );
                                        if self.board_picker_focus_req {
                                            te.request_focus();
                                            self.board_picker_focus_req = false;
                                        }
                                        if !self.board_picker_query.is_empty() && ui.small_button("Clear").clicked() {
                                            self.board_picker_query.clear();
                                        }
                                    });
                                });

                            egui::ComboBox::from_id_salt("sim_board_vendor_combo")
                                .width(156.0)
                                .selected_text(format!("Vendor: {}", self.board_picker_vendor))
                                .show_ui(ui, |ui| {
                                    for v in &vendors {
                                        ui.selectable_value(&mut self.board_picker_vendor, v.clone(), v);
                                    }
                                });
                        });

                        ui.add_space(8.0);

                        // 3. Family & Form-Factor Filter Pills
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                            for &f in BoardFilter::ALL {
                                let on = self.board_picker_filter == f;
                                let btn = egui::Button::new(
                                    RichText::new(f.label())
                                        .size(10.5)
                                        .color(if on { Color32::WHITE } else { pal.dim }),
                                )
                                .fill(if on { pal.accent } else { pal.surface })
                                .corner_radius(CornerRadius::same(12));
                                if ui.add(btn).clicked() {
                                    self.board_picker_filter = f;
                                }
                            }
                            ui.label(
                                RichText::new(format!("Showing {} / {}", filtered.len(), total_boards))
                                    .monospace()
                                    .size(10.0)
                                    .color(pal.dim),
                            );
                        });

                        ui.add_space(8.0);

                        // 4. Optional On-Demand Any-Chip Synthesizer banner (above virtualized grid)
                        if q.len() >= 3 {
                            let q_up = q.to_ascii_uppercase();
                            let existing_devs: std::collections::HashSet<String> = filtered
                                .iter()
                                .map(|e| e.device.to_ascii_uppercase())
                                .collect();
                            let mut dfp_hits: Vec<String> = jac_core::dfp::dfp_file_index()
                                .keys()
                                .filter(|k| {
                                    k.contains(&q_up) && !existing_devs.contains(k.as_str())
                                })
                                .cloned()
                                .collect();
                            dfp_hits.sort_by(|a, b| {
                                let ae = a == &q_up;
                                let be = b == &q_up;
                                be.cmp(&ae)
                                    .then_with(|| a.starts_with(&q_up).cmp(&b.starts_with(&q_up)).reverse())
                                    .then_with(|| a.len().cmp(&b.len()))
                                    .then_with(|| a.cmp(b))
                            });
                            dfp_hits.truncate(8);
                            if !dfp_hits.is_empty() {
                                egui::Frame::NONE
                                    .fill(Color32::from_rgb(26, 20, 42))
                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(104, 72, 168)))
                                    .corner_radius(CornerRadius::same(7))
                                    .inner_margin(Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
                                            ui.label(
                                                RichText::new("⚡ Synthesize Any Chip from Local DFP:")
                                                    .strong()
                                                    .size(11.0)
                                                    .color(Color32::from_rgb(214, 184, 255)),
                                            );
                                            for dname in &dfp_hits {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(format!("▶ {dname}"))
                                                                .monospace()
                                                                .size(10.5)
                                                                .color(Color32::WHITE),
                                                        )
                                                        .fill(Color32::from_rgb(76, 52, 128))
                                                        .corner_radius(CornerRadius::same(4)),
                                                    )
                                                    .on_hover_text(format!(
                                                        "Generate descriptor + bare-IC package + boot {dname} live in Renode"
                                                    ))
                                                    .clicked()
                                                {
                                                    synth_dev = Some(dname.clone());
                                                }
                                            }
                                        });
                                    });
                                ui.add_space(6.0);
                            }
                        }

                        // 5. Virtualized 3-Column Board Card Grid (`show_rows` renders only visible rows!)
                        let cols = if modal_w >= 760.0 { 3 } else { 2 };
                        let gap = 10.0_f32;
                        let card_w = ((ui.available_width() - gap * (cols as f32 - 1.0) - 16.0) / cols as f32).max(200.0);
                        let row_h = 188.0_f32;

                        if filtered.is_empty() {
                            ui.add_space(16.0);
                            let empty_txt = if self.board_catalog_loading {
                                "Loading board catalog in background..."
                            } else {
                                "No boards match — click any ⚡ Synthesize chip above, or clear search/filters."
                            };
                            ui.label(RichText::new(empty_txt).size(12.0).color(pal.dim));
                        } else {
                            let total_rows = filtered.len().div_ceil(cols);
                            ScrollArea::vertical()
                                .id_salt("sim_board_picker_grid")
                                .auto_shrink([false, false])
                                .show_rows(ui, row_h + gap, total_rows, |ui, row_range| {
                                    for row_idx in row_range {
                                        let start = row_idx * cols;
                                        let end = (start + cols).min(filtered.len());
                                        let row = &filtered[start..end];
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = gap;
                                            for entry in row {
                                                let is_active = !cur_id.is_empty()
                                                    && entry.id.eq_ignore_ascii_case(&cur_id);
                                                if let Some(ref tp) = entry.thumb_path {
                                                    if !self.board_thumbs.contains_key(&entry.id) {
                                                        thumb_reqs.push((entry.id.clone(), tp.clone()));
                                                    }
                                                }
                                                let border_col = if is_active {
                                                    pal.accent
                                                } else {
                                                    pal.border
                                                };
                                                let card_fill = if is_active {
                                                    Color32::from_rgb(20, 30, 46)
                                                } else {
                                                    pal.bg
                                                };
                                                let card = egui::Frame::NONE
                                                    .fill(card_fill)
                                                    .stroke(Stroke::new(if is_active { 1.6_f32 } else { 1.0_f32 }, border_col))
                                                    .corner_radius(CornerRadius::same(8))
                                                    .inner_margin(Margin::same(8))
                                                    .show(ui, |ui| {
                                                        let inner_w = (card_w - 18.0).max(180.0);
                                                        ui.vertical(|ui| {
                                                            ui.set_width(inner_w);
                                                            ui.set_min_height(166.0);
                                                            ui.set_max_height(170.0);

                                                            // Top PCB photo / procedural vector stage
                                                            let img_h = 92.0_f32;
                                                            let (stage_rect, _) = ui.allocate_exact_size(
                                                                Vec2::new(inner_w, img_h),
                                                                egui::Sense::hover(),
                                                            );
                                                            let sp = ui.painter_at(stage_rect);
                                                            sp.rect_filled(
                                                                stage_rect,
                                                                CornerRadius::same(5),
                                                                Color32::from_rgb(10, 13, 18),
                                                            );
                                                            if let Some(tex) = self.board_thumbs.get(&entry.id) {
                                                                let sz = tex.size_vec2();
                                                                let avail = stage_rect.shrink(6.0);
                                                                let sc = (avail.width() / sz.x.max(1.0))
                                                                    .min(avail.height() / sz.y.max(1.0));
                                                                let draw_sz = sz * sc;
                                                                let dst = Rect::from_center_size(avail.center(), draw_sz);
                                                                sp.image(
                                                                    tex.id(),
                                                                    dst,
                                                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                                                    Color32::WHITE,
                                                                );
                                                            } else if entry.family == "Bare Chip" {
                                                                // Miniature crisp silicon IC package icon
                                                                let c = stage_rect.center();
                                                                let nm_up = entry.name.to_ascii_uppercase();
                                                                let is_dip = nm_up.contains("DIP")
                                                                    || nm_up.contains("SOIC")
                                                                    || nm_up.contains("SSOP")
                                                                    || nm_up.contains("MSOP");
                                                                let is_lga = nm_up.contains("LGA");
                                                                let (bw, bh) = if is_dip { (34.0_f32, 60.0_f32) } else { (54.0_f32, 54.0_f32) };
                                                                let ic = Rect::from_center_size(c, Vec2::new(bw, bh));
                                                                let pin_col = Color32::from_rgb(185, 194, 206);
                                                                let pin_s = Stroke::new(1.8_f32, pin_col);
                                                                let lead = 6.0_f32;
                                                                if is_dip {
                                                                    for k in 0..7 {
                                                                        let y = ic.top() + 7.0 + k as f32 * ((bh - 14.0) / 6.0);
                                                                        sp.line_segment([Pos2::new(ic.left() - lead, y), Pos2::new(ic.left(), y)], pin_s);
                                                                        sp.line_segment([Pos2::new(ic.right(), y), Pos2::new(ic.right() + lead, y)], pin_s);
                                                                    }
                                                                } else {
                                                                    for k in 0..6 {
                                                                        let t = 7.0 + k as f32 * ((bw - 14.0) / 5.0);
                                                                        sp.line_segment([Pos2::new(ic.left() - lead, ic.top() + t), Pos2::new(ic.left(), ic.top() + t)], pin_s);
                                                                        sp.line_segment([Pos2::new(ic.right(), ic.top() + t), Pos2::new(ic.right() + lead, ic.top() + t)], pin_s);
                                                                        sp.line_segment([Pos2::new(ic.left() + t, ic.bottom()), Pos2::new(ic.left() + t, ic.bottom() + lead)], pin_s);
                                                                        if !is_lga {
                                                                            sp.line_segment([Pos2::new(ic.left() + t, ic.top() - lead), Pos2::new(ic.left() + t, ic.top())], pin_s);
                                                                        }
                                                                    }
                                                                }
                                                                sp.rect_filled(ic, CornerRadius::same(3), Color32::from_rgb(36, 42, 52));
                                                                sp.rect_stroke(ic, CornerRadius::same(3), Stroke::new(1.2_f32, Color32::from_rgb(122, 134, 152)), StrokeKind::Inside);
                                                                if is_lga {
                                                                    let ant = Rect::from_min_size(ic.min + Vec2::new(3.0, 3.0), Vec2::new(bw - 6.0, 9.0));
                                                                    sp.rect_filled(ant, CornerRadius::same(1), Color32::from_rgb(34, 60, 92));
                                                                } else if is_dip {
                                                                    sp.circle_filled(Pos2::new(ic.center().x, ic.top()), 4.5, Color32::from_rgb(10, 13, 18));
                                                                }
                                                                sp.circle_filled(ic.min + Vec2::new(6.0, if is_lga { 16.0 } else { 6.0 }), 2.2, Color32::from_rgb(218, 224, 232));
                                                                let pkg_txt = entry.name.split('·').nth(1).map(|s| s.trim()).unwrap_or("IC");
                                                                sp.text(ic.center() + Vec2::new(0.0, if is_lga { 4.0 } else { 0.0 }), Align2::CENTER_CENTER, pkg_txt, FontId::monospace(9.0), Color32::from_rgb(210, 218, 230));
                                                            } else {
                                                                // Crisp color-coded procedural PCB card for all 753 `top.svg` dev boards!
                                                                paint_mini_pcb_thumb(
                                                                    &sp,
                                                                    stage_rect,
                                                                    &entry.category,
                                                                    &entry.vendor,
                                                                    &entry.device,
                                                                    &entry.id,
                                                                    entry.size_mm,
                                                                );
                                                            }

                                                            // Corner status badge (ACTIVE / C Studio / Family)
                                                            let (badge_txt, badge_bg, badge_fg) = if is_active {
                                                                ("● ACTIVE", pal.accent, Color32::WHITE)
                                                            } else if entry.c_studio_ready && entry.dfp_installed {
                                                                ("C Studio", Color32::from_rgb(24, 96, 60), Color32::from_rgb(168, 245, 200))
                                                            } else if entry.c_studio_ready {
                                                                ("C Build", Color32::from_rgb(28, 56, 84), Color32::from_rgb(148, 205, 255))
                                                            } else if entry.family == "Bare Chip" {
                                                                ("Bare IC", Color32::from_rgb(56, 36, 78), Color32::from_rgb(214, 180, 255))
                                                            } else {
                                                                (entry.family, Color32::from_rgb(44, 48, 58), pal.amber)
                                                            };
                                                            let g = sp.layout_no_wrap(
                                                                badge_txt.into(),
                                                                FontId::monospace(9.0),
                                                                badge_fg,
                                                            );
                                                            let br = Rect::from_min_size(
                                                                Pos2::new(
                                                                    stage_rect.right() - g.size().x - 14.0,
                                                                    stage_rect.top() + 5.0,
                                                                ),
                                                                Vec2::new(g.size().x + 10.0, g.size().y + 4.0),
                                                            );
                                                            sp.rect_filled(br, CornerRadius::same(4), badge_bg);
                                                            sp.galley(br.min + Vec2::new(5.0, 2.0), g, badge_fg);

                                                            ui.add_space(6.0);
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(&entry.short_name)
                                                                        .strong()
                                                                        .size(12.0)
                                                                        .color(if is_active { Color32::WHITE } else { pal.fg }),
                                                                )
                                                                .truncate(),
                                                            );
                                                            ui.add_space(2.0);
                                                            let id_dev = if entry.device.is_empty() {
                                                                entry.id.to_uppercase()
                                                            } else {
                                                                format!("{} · {}", entry.id.to_uppercase(), entry.device.to_uppercase())
                                                            };
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(id_dev)
                                                                        .monospace()
                                                                        .size(9.5)
                                                                        .color(pal.accent),
                                                                )
                                                                .truncate(),
                                                            );
                                                            let mut specs = Vec::new();
                                                            specs.push(entry.family.to_string());
                                                            if !entry.vendor.is_empty() && entry.vendor != "Microchip" {
                                                                specs.push(entry.vendor.clone());
                                                            } else if !entry.category.is_empty() {
                                                                specs.push(entry.category.to_ascii_uppercase());
                                                            }
                                                            if entry.mikrobus_slots > 0 {
                                                                specs.push(format!("{} EXT", entry.mikrobus_slots));
                                                            }
                                                            if entry.led_count > 0 {
                                                                specs.push(format!("{} LED", entry.led_count));
                                                            }
                                                            if entry.button_count > 0 {
                                                                specs.push(format!("{} BTN", entry.button_count));
                                                            }
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(specs.join(" · "))
                                                                        .monospace()
                                                                        .size(9.0)
                                                                        .color(pal.dim),
                                                                )
                                                                .truncate(),
                                                            );
                                                        });
                                                    })
                                                    .response
                                                    .interact(egui::Sense::click())
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand);

                                                if card.hovered() && !is_active {
                                                    ui.painter().rect_stroke(
                                                        card.rect,
                                                        CornerRadius::same(8),
                                                        Stroke::new(1.2_f32, pal.accent.gamma_multiply(0.75)),
                                                        StrokeKind::Inside,
                                                    );
                                                }
                                                if card.clicked() {
                                                    pick_id = Some(entry.id.clone());
                                                }
                                            }
                                        });
                                        ui.add_space(gap);
                                    }
                                });
                        }
                    });
            });

        for (id, tp) in thumb_reqs {
            self.request_board_thumb(egui_ctx.clone(), id, tp);
        }
        if let Some(dev) = synth_dev {
            self.synthesize_and_select_chip(egui_ctx.clone(), &dev);
        } else if let Some(id) = pick_id {
            self.select_board(egui_ctx.clone(), &id);
        } else if close_me {
            self.board_picker_open = false;
        }
    }

    fn paint_click_picker(&mut self, egui_ctx: &egui::Context, pal: &jac_ui::theme::JacPalette) {
        let mut close_me = false;
        let mut pick_click: Option<Option<String>> = None;
        if egui_ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_me = true;
        }

        let screen = egui_ctx.screen_rect();
        egui::Area::new(egui::Id::new("sim_click_picker_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(egui_ctx, |ui| {
                let r = ui.allocate_response(screen.size(), egui::Sense::click());
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha(if pal.is_light { 50 } else { 135 }),
                );
                if r.clicked() {
                    close_me = true;
                }
            });

        // Gather available slots on the active board
        let slots: Vec<(String, String)> = self
            .snap
            .boards
            .first()
            .map(|b| b.clicks.clone())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| vec![("ext1".into(), "(empty)".into()), ("ext2".into(), "(empty)".into())]);
        if !slots.iter().any(|(s, _)| s == &self.click_picker_slot) {
            self.click_picker_slot = slots[0].0.clone();
        }
        let active_slot = self.click_picker_slot.clone();
        let cur_plugged = slots
            .iter()
            .find(|(s, _)| s == &active_slot)
            .map(|(_, c)| c.clone())
            .unwrap_or_default();

        let q = self.click_picker_query.trim().to_ascii_lowercase();
        let filter = self.click_picker_filter;
        let filtered: Vec<ClickCatalogEntry> = self
            .click_catalog
            .iter()
            .filter(|e| {
                if !filter.matches(e) {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                e.name.to_ascii_lowercase().contains(&q)
                    || e.id.to_ascii_lowercase().contains(&q)
                    || e.chip.to_ascii_lowercase().contains(&q)
                    || e.bus.to_ascii_lowercase().contains(&q)
                    || e.description.to_ascii_lowercase().contains(&q)
                    || e.group.to_ascii_lowercase().contains(&q)
            })
            .cloned()
            .collect();

        let modal_w = (screen.width() - 80.0).clamp(560.0, 920.0);
        let modal_h = (screen.height() - 96.0).clamp(420.0, 680.0);
        let mut thumb_reqs: Vec<(String, PathBuf)> = Vec::new();

        egui::Area::new(egui::Id::new("sim_click_picker_modal"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(egui_ctx, |ui| {
                egui::Frame::NONE
                    .fill(pal.chrome)
                    .stroke(Stroke::new(1.0_f32, pal.border_strong))
                    .corner_radius(CornerRadius::same(10))
                    .shadow(egui::Shadow {
                        offset: [0, 16],
                        blur: 36,
                        spread: 0,
                        color: Color32::from_black_alpha(175),
                    })
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_min_width(modal_w);
                        ui.set_max_width(modal_w);
                        ui.set_min_height(modal_h);
                        ui.set_max_height(modal_h);

                        // 1. Header + Slot Tabs + Unplug
                        ui.horizontal(|ui| {
                            ui.set_width(modal_w);
                            ui.label(
                                RichText::new("MikroE Click Boards")
                                    .strong()
                                    .size(16.0)
                                    .color(pal.fg),
                            );
                            ui.label(
                                RichText::new(format!("{} Clicks", self.click_catalog.len()))
                                    .monospace()
                                    .size(10.5)
                                    .color(pal.dim),
                            );
                            ui.add_space(10.0);
                            ui.label(RichText::new("SLOT:").monospace().size(9.5).color(pal.dim));
                            for (slot_name, plugged) in &slots {
                                let is_cur = slot_name == &self.click_picker_slot;
                                let lbl = format!("{} ({})", slot_name.to_uppercase(), plugged);
                                let btn = egui::Button::new(
                                    RichText::new(lbl)
                                        .monospace()
                                        .size(10.0)
                                        .color(if is_cur { Color32::WHITE } else { pal.dim }),
                                )
                                .fill(if is_cur { pal.accent } else { pal.surface })
                                .corner_radius(CornerRadius::same(5));
                                if ui.add(btn).clicked() {
                                    self.click_picker_slot = slot_name.clone();
                                }
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("✕").size(12.0).color(pal.dim))
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::NONE),
                                    )
                                    .on_hover_text("Close (Esc)")
                                    .clicked()
                                {
                                    close_me = true;
                                }
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("Unplug Slot").size(10.5).color(pal.error))
                                            .fill(pal.surface)
                                            .corner_radius(CornerRadius::same(5)),
                                    )
                                    .on_hover_text("Remove Click board from selected slot")
                                    .clicked()
                                {
                                    pick_click = Some(None);
                                }
                            });
                        });

                        ui.add_space(8.0);

                        // 2. Search Bar
                        egui::Frame::NONE
                            .fill(pal.bg)
                            .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.55)))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("❯").monospace().strong().size(12.0).color(pal.accent));
                                    let te = ui.add(
                                        egui::TextEdit::singleline(&mut self.click_picker_query)
                                            .hint_text("Search 38 MikroE Clicks by name, chip, or bus (e.g. OLED, SPI, I2C, accel, rotary, relay)...")
                                            .font(FontId::monospace(12.0))
                                            .frame(false)
                                            .desired_width(ui.available_width() - 60.0),
                                    );
                                    if self.click_picker_focus_req {
                                        te.request_focus();
                                        self.click_picker_focus_req = false;
                                    }
                                    if !self.click_picker_query.is_empty() && ui.small_button("Clear").clicked() {
                                        self.click_picker_query.clear();
                                    }
                                });
                            });

                        ui.add_space(8.0);

                        // 3. Category Filter Pills
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                            for &f in ClickFilter::ALL {
                                let on = self.click_picker_filter == f;
                                let btn = egui::Button::new(
                                    RichText::new(f.label())
                                        .size(10.5)
                                        .color(if on { Color32::WHITE } else { pal.dim }),
                                )
                                .fill(if on { pal.accent } else { pal.surface })
                                .corner_radius(CornerRadius::same(12));
                                if ui.add(btn).clicked() {
                                    self.click_picker_filter = f;
                                }
                            }
                            ui.label(
                                RichText::new(format!("Showing {}", filtered.len()))
                                    .monospace()
                                    .size(10.0)
                                    .color(pal.dim),
                            );
                        });

                        ui.add_space(8.0);

                        // 4. 3-Column Visual Click Card Grid
                        let cols = if modal_w >= 760.0 { 3 } else { 2 };
                        let gap = 10.0_f32;
                        let card_w = ((ui.available_width() - gap * (cols as f32 - 1.0) - 12.0) / cols as f32).max(200.0);

                        ScrollArea::vertical()
                            .id_salt("sim_click_picker_grid")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for row in filtered.chunks(cols) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for entry in row {
                                            let is_plugged = cur_plugged.eq_ignore_ascii_case(&entry.id);
                                            if let Some(ref tp) = entry.thumb_path {
                                                if !self.click_thumbs.contains_key(&entry.id) {
                                                    thumb_reqs.push((entry.id.clone(), tp.clone()));
                                                }
                                            }
                                            let border_col = if is_plugged { pal.success } else { pal.border };
                                            let card_fill = if is_plugged {
                                                Color32::from_rgb(16, 32, 26)
                                            } else {
                                                pal.bg
                                            };
                                            let card = egui::Frame::NONE
                                                .fill(card_fill)
                                                .stroke(Stroke::new(if is_plugged { 1.6_f32 } else { 1.0_f32 }, border_col))
                                                .corner_radius(CornerRadius::same(8))
                                                .inner_margin(Margin::same(8))
                                                .show(ui, |ui| {
                                                    let inner_w = (card_w - 18.0).max(180.0);
                                                    ui.vertical(|ui| {
                                                        ui.set_width(inner_w);
                                                        ui.set_min_height(166.0);

                                                        let img_h = 88.0_f32;
                                                        let (stage_rect, _) = ui.allocate_exact_size(
                                                            Vec2::new(inner_w, img_h),
                                                            egui::Sense::hover(),
                                                        );
                                                        let sp = ui.painter_at(stage_rect);
                                                        sp.rect_filled(
                                                            stage_rect,
                                                            CornerRadius::same(5),
                                                            Color32::from_rgb(10, 13, 18),
                                                        );
                                                        if let Some(tex) = self.click_thumbs.get(&entry.id) {
                                                            let sz = tex.size_vec2();
                                                            let avail = stage_rect.shrink(6.0);
                                                            let sc = (avail.width() / sz.x.max(1.0))
                                                                .min(avail.height() / sz.y.max(1.0));
                                                            let draw_sz = sz * sc;
                                                            let dst = Rect::from_center_size(avail.center(), draw_sz);
                                                            sp.image(
                                                                tex.id(),
                                                                dst,
                                                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                                                Color32::WHITE,
                                                            );
                                                        } else {
                                                            sp.text(
                                                                stage_rect.center(),
                                                                Align2::CENTER_CENTER,
                                                                entry.id.to_uppercase(),
                                                                FontId::monospace(10.5),
                                                                pal.dim,
                                                            );
                                                        }

                                                        // Bus / Plugged badge
                                                        let (btxt, bbg, bfg) = if is_plugged {
                                                            ("● PLUGGED", Color32::from_rgb(24, 110, 68), Color32::WHITE)
                                                        } else {
                                                            let bus_short = entry.bus.split_whitespace().next().unwrap_or("GPIO");
                                                            (bus_short, Color32::from_rgb(28, 44, 68), Color32::from_rgb(148, 205, 255))
                                                        };
                                                        let g = sp.layout_no_wrap(btxt.into(), FontId::monospace(9.0), bfg);
                                                        let br = Rect::from_min_size(
                                                            Pos2::new(
                                                                stage_rect.right() - g.size().x - 14.0,
                                                                stage_rect.top() + 5.0,
                                                            ),
                                                            Vec2::new(g.size().x + 10.0, g.size().y + 4.0),
                                                        );
                                                        sp.rect_filled(br, CornerRadius::same(4), bbg);
                                                        sp.galley(br.min + Vec2::new(5.0, 2.0), g, bfg);

                                                        ui.add_space(6.0);
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&entry.name)
                                                                    .strong()
                                                                    .size(12.0)
                                                                    .color(if is_plugged { Color32::WHITE } else { pal.fg }),
                                                            )
                                                            .truncate(),
                                                        );
                                                        ui.add_space(2.0);
                                                        let sub = if entry.chip.is_empty() {
                                                            format!("{} · {}", entry.id, entry.bus)
                                                        } else {
                                                            format!("{} · {}", entry.chip, entry.bus)
                                                        };
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(sub)
                                                                    .monospace()
                                                                    .size(9.5)
                                                                    .color(pal.accent),
                                                            )
                                                            .truncate(),
                                                        );
                                                        if !entry.description.is_empty() {
                                                            ui.add(
                                                                egui::Label::new(
                                                                    RichText::new(&entry.description)
                                                                        .size(9.5)
                                                                        .color(pal.dim),
                                                                )
                                                                .truncate(),
                                                            );
                                                        }
                                                    });
                                                })
                                                .response
                                                .interact(egui::Sense::click())
                                                .on_hover_cursor(egui::CursorIcon::PointingHand);

                                            if card.hovered() && !is_plugged {
                                                ui.painter().rect_stroke(
                                                    card.rect,
                                                    CornerRadius::same(8),
                                                    Stroke::new(1.2_f32, pal.accent.gamma_multiply(0.75)),
                                                    StrokeKind::Inside,
                                                );
                                            }
                                            if card.clicked() {
                                                pick_click = Some(Some(entry.id.clone()));
                                            }
                                        }
                                    });
                                    ui.add_space(gap);
                                }
                            });
                    });
            });

        for (id, tp) in thumb_reqs {
            self.request_click_thumb(egui_ctx.clone(), id, tp);
        }
        if let Some(choice) = pick_click {
            self.click_picker_open = false;
            self.oled_textures.clear();
            let click_val = choice.map(Value::String).unwrap_or(Value::Null);
            self.send_request(
                egui_ctx.clone(),
                json!({ "type": "click", "slot": active_slot, "click": click_val }),
            );
        } else if close_me {
            self.click_picker_open = false;
        }
    }

    fn paint_waveform_area(&mut self, ui: &mut Ui, rect: Rect, pal: &jac_ui::theme::JacPalette) {
        let p = ui.painter_at(rect);
        let bg = Color32::from_rgb(11, 14, 19);
        p.rect_filled(rect, CornerRadius::ZERO, bg);

        if !self.snap.connected {
            // Clean Obsidian hero prompt when Peripheral Pretender isn't booted yet
            let center = rect.center();
            p.text(
                center - Vec2::new(0.0, 36.0),
                Align2::CENTER_CENTER,
                "PERIPHERAL PRETENDER · SILICON + SPICE SIMULATOR",
                FontId::monospace(12.5),
                pal.accent,
            );
            p.text(
                center - Vec2::new(0.0, 14.0),
                Align2::CENTER_CENTER,
                "Renode digital twin + ngspice analog co-sim + logic analyzer + fault injection",
                FontId::proportional(12.5),
                pal.dim,
            );
            let btn_rect = Rect::from_center_size(center + Vec2::new(0.0, 24.0), Vec2::new(220.0, 34.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(btn_rect));
            if child
                .add_sized(
                    btn_rect.size(),
                    egui::Button::new(RichText::new("▶ Boot Simulator Engine (:8080)").strong().color(Color32::WHITE))
                        .fill(pal.accent)
                        .corner_radius(CornerRadius::same(6)),
                )
                .clicked()
            {
                self.boot_engine(ui.ctx().clone());
            }
            return;
        }

        // Timebase ruler
        let gutter_w = 166.0_f32;
        let ruler_h = 24.0_f32;
        let plot_left = rect.min.x + gutter_w;
        let plot_w = (rect.max.x - plot_left - 12.0).max(80.0);

        p.rect_filled(
            Rect::from_min_max(rect.min, Pos2::new(rect.max.x, rect.min.y + ruler_h)),
            CornerRadius::ZERO,
            pal.chrome,
        );
        p.hline(rect.x_range(), rect.min.y + ruler_h, Stroke::new(1.0_f32, pal.border));
        p.vline(plot_left, rect.y_range(), Stroke::new(1.0_f32, pal.border));
        p.text(
            Pos2::new(rect.min.x + 10.0, rect.min.y + 12.0),
            Align2::LEFT_CENTER,
            if self.snap.timeline_available { "SIGNALS · LIVE" } else { "SIGNALS" },
            FontId::monospace(9.5),
            if self.snap.timeline_available { pal.success } else { pal.dim },
        );

        for i in 0..=8 {
            let frac = i as f32 / 8.0;
            let x = plot_left + frac * plot_w;
            p.vline(
                x,
                (rect.min.y + ruler_h)..=rect.max.y,
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(120, 140, 170, 22)),
            );
            let t_ms = (frac as f64) * self.snap.timeline_span_ms;
            p.text(
                Pos2::new(x + 3.0, rect.min.y + 12.0),
                Align2::LEFT_CENTER,
                format!("-{:.0}ms", (self.snap.timeline_span_ms - t_ms).max(0.0)),
                FontId::monospace(9.5),
                pal.dim,
            );
        }

        if self.snap.rows.is_empty() {
            p.text(
                Pos2::new(plot_left + plot_w * 0.5, rect.center().y),
                Align2::CENTER_CENTER,
                "Engine live on :8080 — pick a Template or run firmware ELF to capture pin & bus traces",
                FontId::proportional(12.5),
                pal.dim,
            );
            return;
        }

        let row_h = 26.0_f32;
        for (idx, row) in self.snap.rows.iter().enumerate() {
            let y0 = rect.min.y + ruler_h + 4.0 + idx as f32 * row_h;
            let y1 = y0 + row_h - 3.0;
            if y0 > rect.max.y - 4.0 {
                break;
            }
            let col = match row.kind.as_str() {
                "uart" => Color32::from_rgb(88, 166, 255),
                "spi" => Color32::from_rgb(245, 185, 66),
                "i2c" => Color32::from_rgb(167, 139, 250),
                "irq" => Color32::from_rgb(242, 108, 124),
                _ => Color32::from_rgb(76, 212, 118),
            };
            p.text(
                Pos2::new(rect.min.x + 10.0, (y0 + y1) * 0.5),
                Align2::LEFT_CENTER,
                &row.label,
                FontId::monospace(10.5),
                if row.kind == "pad" { pal.fg } else { col },
            );
            p.hline(
                plot_left..=rect.max.x,
                y1 + 1.5,
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(120, 140, 170, 16)),
            );

            let y_hi = y0 + 4.5;
            let y_lo = y1 - 4.5;
            if row.spans.is_empty() {
                p.line_segment(
                    [Pos2::new(plot_left, (y_hi + y_lo) * 0.5), Pos2::new(plot_left + plot_w, (y_hi + y_lo) * 0.5)],
                    Stroke::new(1.0_f32, col.gamma_multiply(0.28)),
                );
            } else {
                let mut prev_y: Option<f32> = None;
                for (f0, f1, lv, txt) in &row.spans {
                    let x0 = plot_left + f0.clamp(0.0, 1.0) * plot_w;
                    let x1 = plot_left + f1.clamp(0.0, 1.0) * plot_w;
                    if *lv >= 2 || !txt.is_empty() {
                        // Bus packet pill (I2C/SPI/UART/IRQ) or dense toggle busy band
                        let pill = Rect::from_min_max(
                            Pos2::new(x0, y0 + 2.5),
                            Pos2::new(x1.max(x0 + 26.0).min(plot_left + plot_w), y1 - 2.5),
                        );
                        p.rect_filled(pill, CornerRadius::same(3), col.gamma_multiply(if *lv == 3 { 0.35 } else { 0.22 }));
                        p.rect_stroke(pill, CornerRadius::same(3), Stroke::new(1.0_f32, col), StrokeKind::Inside);
                        if !txt.is_empty() && pill.width() > 22.0 {
                            p.text(
                                pill.center(),
                                Align2::CENTER_CENTER,
                                txt,
                                FontId::monospace(9.0),
                                pal.fg,
                            );
                        }
                    } else {
                        let y = if *lv > 0 { y_hi } else { y_lo };
                        if let Some(py) = prev_y {
                            if (py - y).abs() > 0.5 {
                                p.line_segment([Pos2::new(x0, py), Pos2::new(x0, y)], Stroke::new(1.7_f32, col));
                            }
                        }
                        if *lv > 0 {
                            let fill = Rect::from_min_max(Pos2::new(x0, y_hi), Pos2::new(x1.max(x0 + 1.0), y_lo));
                            p.rect_filled(fill, CornerRadius::ZERO, col.gamma_multiply(0.09));
                        }
                        p.line_segment([Pos2::new(x0, y), Pos2::new(x1.max(x0 + 1.0), y)], Stroke::new(1.7_f32, col));
                        prev_y = Some(y);
                    }
                }
            }
        }
    }

    fn paint_uart_area(&mut self, ui: &mut Ui, rect: Rect, pal: &jac_ui::theme::JacPalette) {
        let p = ui.painter_at(rect);
        let term_bg = Color32::from_rgb(10, 13, 18);
        let hdr_bg = Color32::from_rgb(16, 20, 28);
        let bar_bg = Color32::from_rgb(14, 18, 25);

        let hdr_h = 28.0_f32;
        let input_h = 34.0_f32;
        let hdr_rect = Rect::from_min_max(rect.min, Pos2::new(rect.max.x, (rect.min.y + hdr_h).min(rect.max.y)));
        let input_rect = Rect::from_min_max(
            Pos2::new(rect.min.x, (rect.max.y - input_h).max(hdr_rect.max.y)),
            rect.max,
        );
        let log_rect = Rect::from_min_max(
            Pos2::new(rect.min.x, hdr_rect.max.y),
            Pos2::new(rect.max.x, input_rect.min.y),
        );

        // Docked 3-zone terminal surfaces (header / viewport / pinned bottom input)
        p.rect_filled(rect, CornerRadius::ZERO, term_bg);
        p.rect_filled(hdr_rect, CornerRadius::ZERO, hdr_bg);
        p.rect_filled(input_rect, CornerRadius::ZERO, bar_bg);

        // Crisp 1px borders anchoring the panel to the canvas above and edges around it
        p.hline(rect.x_range(), rect.min.y + 0.5, Stroke::new(1.0_f32, pal.border_strong));
        p.hline(rect.x_range(), hdr_rect.max.y, Stroke::new(1.0_f32, pal.border));
        p.hline(rect.x_range(), input_rect.min.y, Stroke::new(1.0_f32, pal.border));
        // Subtle VS Code-style active tab accent underline under the console title
        p.hline(
            (rect.min.x + 10.0)..=(rect.min.x + 108.0).min(rect.max.x),
            hdr_rect.max.y - 1.0,
            Stroke::new(2.0_f32, pal.accent),
        );

        let use_usb = self.flash_target == FlashTarget::Usb
            || (self.flash_target == FlashTarget::Both && self.hw_serial.is_some());

        // 1. Terminal Header Bar
        let mut hdr_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(hdr_rect.shrink2(Vec2::new(10.0, 2.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        hdr_ui.spacing_mut().item_spacing.x = 8.0;
        hdr_ui.label(
            RichText::new("UART CONSOLE")
                .strong()
                .size(10.5)
                .color(pal.fg),
        );
        if use_usb {
            let connected = self.hw_serial.is_some();
            let port_lbl = self
                .hw_serial
                .as_ref()
                .map(|s| format!("● USB {} · 115200 8N1", s.port_name))
                .unwrap_or_else(|| "○ USB not connected".into());
            hdr_ui.label(
                RichText::new(port_lbl)
                    .monospace()
                    .size(10.0)
                    .color(if connected { pal.success } else { pal.amber }),
            );
            if connected {
                if hdr_ui.small_button("Disconnect").clicked() {
                    self.hw_serial = None;
                }
            } else if hdr_ui.small_button("Connect COM").clicked() {
                self.connect_hw_uart(ui.ctx().clone());
            }
        } else {
            hdr_ui.label(
                RichText::new("● SIM VCOM :8080")
                    .monospace()
                    .size(10.0)
                    .color(if self.snap.connected { pal.success } else { pal.dim }),
            );
        }
        hdr_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if ui
                .add(
                    egui::Button::new(RichText::new("Clear").size(10.0).color(pal.dim))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE),
                )
                .on_hover_text("Clear console view")
                .clicked()
            {
                if use_usb {
                    self.hw_uart_text.clear();
                } else {
                    self.snap.uart_text.clear();
                }
            }
            if ui
                .add(
                    egui::Button::new(RichText::new("Copy").size(10.0).color(pal.dim))
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE),
                )
                .on_hover_text("Copy UART output to clipboard")
                .clicked()
            {
                let clip = if use_usb {
                    self.hw_uart_text.clone()
                } else {
                    self.snap.uart_text.clone()
                };
                ui.ctx().copy_text(clip);
            }
        });

        // 2. Full-Height Scrollable Terminal Log Viewport
        let active_text = if use_usb {
            &self.hw_uart_text
        } else {
            &self.snap.uart_text
        };
        if log_rect.height() > 12.0 {
            let mut log_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(log_rect.shrink2(Vec2::new(12.0, 6.0)))
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            ScrollArea::vertical()
                .id_salt("sim_uart_scroll")
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(&mut log_ui, |ui| {
                    let text = if active_text.is_empty() {
                        if use_usb {
                            "(waiting for real USB board UART output — connect COM port or flash firmware...)"
                        } else {
                            "(waiting for firmware UART output...)"
                        }
                    } else {
                        active_text.as_str()
                    };
                    ui.label(
                        RichText::new(text)
                            .monospace()
                            .size(11.5)
                            .color(if active_text.is_empty() {
                                pal.dim
                            } else {
                                Color32::from_rgb(206, 220, 238)
                            }),
                    );
                });
        }

        // 3. Flush Bottom-Anchored Prompt Input Bar
        let mut in_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(input_rect.shrink2(Vec2::new(10.0, 4.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        in_ui.spacing_mut().item_spacing.x = 6.0;
        in_ui.label(RichText::new("❯").monospace().strong().size(12.0).color(pal.accent));
        let hint = if use_usb {
            "Send to real USB COM port (Enter)..."
        } else {
            "Send to VCOM UART (Enter)..."
        };
        let resp = in_ui.add(
            egui::TextEdit::singleline(&mut self.uart_input)
                .font(FontId::monospace(11.5))
                .hint_text(hint)
                .frame(false)
                .desired_width((in_ui.available_width() - 56.0).max(120.0)),
        );
        let send = (resp.lost_focus() && in_ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || in_ui
                .add(
                    egui::Button::new(RichText::new("Send").size(10.5).color(pal.fg))
                        .fill(pal.surface)
                        .corner_radius(CornerRadius::same(4)),
                )
                .clicked();
        if send && !self.uart_input.is_empty() {
            let data = format!("{}\r\n", self.uart_input);
            self.uart_input.clear();
            if matches!(self.flash_target, FlashTarget::Sim | FlashTarget::Both) {
                self.send_request(ui.ctx().clone(), json!({ "type": "uart", "data": data }));
            }
            if matches!(self.flash_target, FlashTarget::Usb | FlashTarget::Both) {
                if let Some(ref bridge) = self.hw_serial {
                    bridge.send(&data);
                }
            }
        }
    }

    fn paint_inspector(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;
        ui.label(RichText::new("BENCH INSPECTOR").size(10.5).strong().color(pal.dim));
        ui.separator();

        ScrollArea::vertical().id_salt("sim_insp_scroll").show(ui, |ui| {
            let sel_part = self.bench_canvas.selected_part.clone();
            if let Some(act) = paint_selected_part_inspector(ui, pal, &mut self.bench_data, &sel_part) {
                if !self.bench_data.parts.iter().any(|p| p.get("id").and_then(|v| v.as_str()) == sel_part.as_deref()) {
                    self.bench_canvas.selected_part = None;
                }
                self.handle_bench_actions(ui.ctx(), vec![act]);
            }

            if let Some(ref cp) = *ctx.cross_probe_ref {
                egui::Frame::NONE
                    .fill(pal.surface)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("PCB Probe: {cp}")).strong().size(11.5).color(pal.accent));
                            if ui.small_button("Ask JAC").clicked() {
                                ctx.seed_chat = Some(format!(
                                    "Use the simulator toolkit (`jac__use_toolkit(\"sim\")`) to check live pins, UART, and timeline behavior related to PCB component {cp}."
                                ));
                            }
                        });
                    });
                ui.add_space(6.0);
            }

            if self.snap.boards.is_empty() {
                ui.label(RichText::new("No active MCU board on bench.").size(11.5).color(pal.dim));
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Tip: Connect Peripheral Pretender MCP (`py -m tools.pp_mcp`) in MCP Servers so Plato can drive twin_run & bench_* automatically when this tab is open.")
                        .size(10.5)
                        .color(pal.dim),
                );
            } else {
                let boards = self.snap.boards.clone();
                let clicks_catalog = self.snap.clicks.clone();
                let selected_twin = self.snap.selected_twin.clone();
                for b in boards {
                    let is_sel = selected_twin.as_deref() == Some(b.key.as_str());
                    egui::Frame::NONE
                        .fill(pal.surface)
                        .stroke(if is_sel { Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.45)) } else { Stroke::NONE })
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("{} · {}", b.key, b.board_id)).strong().color(pal.accent));
                                ui.label(
                                    RichText::new(if b.running { "● RUN" } else { "○ IDLE" })
                                        .size(10.0)
                                        .color(if b.running { pal.success } else { pal.dim }),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui
                                        .small_button("Switch ▾")
                                        .on_hover_text("Open visual 60-board selector")
                                        .clicked()
                                    {
                                        self.open_board_picker();
                                    }
                                });
                            });
                            ui.label(RichText::new(&b.firmware).monospace().size(10.0).color(pal.dim));

                            if !b.leds.is_empty() {
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    for (name, on) in &b.leds {
                                        let col = if *on { pal.success } else { pal.dim };
                                        ui.label(RichText::new(format!("● {name}")).size(10.5).color(col));
                                    }
                                });
                            }

                            if !b.faults.is_empty() {
                                ui.add_space(4.0);
                                for f in &b.faults {
                                    ui.label(RichText::new(format!("⚡ {f}")).size(10.0).color(pal.amber));
                                }
                            }

                            if !b.clicks.is_empty() {
                                ui.add_space(6.0);
                                ui.label(RichText::new("MIKROBUS SLOTS").size(9.5).strong().color(pal.dim));
                                let _ = &clicks_catalog;
                                for (slot, cur) in &b.clicks {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(slot).monospace().size(10.5).color(pal.dim));
                                        let nice = self
                                            .click_catalog
                                            .iter()
                                            .find(|c| c.id.eq_ignore_ascii_case(cur))
                                            .map(|c| c.name.as_str())
                                            .unwrap_or(cur.as_str());
                                        if ui
                                            .small_button(format!("{nice} ▾"))
                                            .on_hover_text("Open visual 38-Click Picker for this slot")
                                            .clicked()
                                        {
                                            self.open_click_picker(Some(slot));
                                        }
                                    });
                                }
                            }
                        });
                    ui.add_space(6.0);

                    // Live Click Peripherals Preview (OLED Display + Interactive Rotary LED Ring + Sensors)
                    let mut pending_controls: Vec<(String, String, f64)> = Vec::new();
                    for (slot, cid) in &b.clicks {
                        // 1. Live RGB565 Display Panel (oledc, oledb, oledw, lcdmini)
                        if let Some((pw, ph)) = click_panel_dims(cid) {
                            let frame_key = format!("{slot}.frame");
                            egui::Frame::NONE
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!("{} · {}", slot.to_uppercase(), cid.to_uppercase()))
                                                .strong()
                                                .size(10.5)
                                                .color(pal.accent),
                                        );
                                        ui.label(
                                            RichText::new(format!("{pw}×{ph} RGB565"))
                                                .monospace()
                                                .size(9.5)
                                                .color(pal.dim),
                                        );
                                    });
                                    ui.add_space(4.0);
                                    if let Some(b64) = self.snap.click_state.get(&frame_key).and_then(|v| v.as_str()) {
                                        let h = fnv1a_hash(b64.as_bytes());
                                        let need_upload = self
                                            .oled_textures
                                            .get(slot)
                                            .map(|(old_h, _)| *old_h != h)
                                            .unwrap_or(true);
                                        if need_upload {
                                            if let Some(img) = decode_rgb565_frame(b64, pw, ph) {
                                                let tex = ui.ctx().load_texture(
                                                    format!("sim_oled_{slot}"),
                                                    img,
                                                    TextureOptions::NEAREST,
                                                );
                                                self.oled_textures.insert(slot.clone(), (h, tex));
                                            }
                                        }
                                    }
                                    if let Some((_, tex)) = self.oled_textures.get(slot) {
                                        let avail_w = (ui.available_width() - 8.0).clamp(120.0, 212.0);
                                        let aspect = ph as f32 / pw as f32;
                                        let disp_size = Vec2::new(avail_w, (avail_w * aspect).clamp(56.0, 212.0));
                                        egui::Frame::NONE
                                            .fill(Color32::from_rgb(5, 7, 10))
                                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(48, 56, 70)))
                                            .corner_radius(CornerRadius::same(4))
                                            .inner_margin(Margin::same(4))
                                            .show(ui, |ui| {
                                                ui.image((tex.id(), disp_size));
                                            });
                                    } else {
                                        ui.label(
                                            RichText::new("Waiting for firmware display frame...")
                                                .size(10.0)
                                                .color(pal.dim),
                                        );
                                    }
                                });
                            ui.add_space(6.0);
                        }

                        // 2. Interactive Rotary Encoder + Live 16-LED Ring (rotaryr/y/g/b, ledringr)
                        if cid.starts_with("rotary") || cid == "ledringr" {
                            let out_key = format!("{slot}.outputs");
                            let mask = self
                                .snap
                                .click_state
                                .get(&out_key)
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            let led_col = match cid.as_str() {
                                "rotaryy" => Color32::from_rgb(255, 214, 10),
                                "rotaryg" => Color32::from_rgb(52, 211, 105),
                                "rotaryb" => Color32::from_rgb(64, 156, 255),
                                _ => Color32::from_rgb(255, 59, 48),
                            };
                            let draft_key = format!("{slot}:position");
                            let cur_pos = b
                                .click_values
                                .get(slot)
                                .and_then(|m| m.get("position"))
                                .copied()
                                .unwrap_or(0.0);
                            let pos_entry = self.control_drafts.entry(draft_key).or_insert(cur_pos);
                            // Sync from backend unless user just nudged it
                            if (*pos_entry - cur_pos).abs() > 0.01 && !ui.ctx().is_using_pointer() {
                                *pos_entry = cur_pos;
                            }
                            let mut val = *pos_entry;

                            egui::Frame::NONE
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!("{} · {}", slot.to_uppercase(), cid.to_uppercase()))
                                                .strong()
                                                .size(10.5)
                                                .color(pal.accent),
                                        );
                                        ui.label(
                                            RichText::new(format!("detent {:.0}", val))
                                                .monospace()
                                                .size(9.5)
                                                .color(pal.dim),
                                        );
                                    });
                                    ui.add_space(4.0);

                                    // Draw circular 16-LED ring + center encoder knob
                                    let ring_sz = Vec2::new(ui.available_width().min(200.0), 108.0);
                                    let (rect, resp) = ui.allocate_exact_size(ring_sz, egui::Sense::click());
                                    let p = ui.painter_at(rect);
                                    let center = rect.center();
                                    let r_ring = 40.0_f32;
                                    // Subtle PCB ring circle
                                    p.circle_filled(center, r_ring + 9.0, Color32::from_rgb(13, 17, 23));
                                    p.circle_stroke(center, r_ring + 9.0, Stroke::new(1.0_f32, pal.border));
                                    for bit in 0..16u32 {
                                        // Bit 0 at top (-90 deg), going counter-clockwise as in clicks.json
                                        let ang = -std::f32::consts::FRAC_PI_2 - (bit as f32) * (std::f32::consts::TAU / 16.0);
                                        let pt = center + Vec2::new(ang.cos() * r_ring, ang.sin() * r_ring);
                                        let on = ((mask >> bit) & 1) != 0;
                                        if on {
                                            p.circle_filled(pt, 7.0, led_col.gamma_multiply(0.28));
                                            p.circle_filled(pt, 3.8, led_col);
                                        } else {
                                            p.circle_filled(pt, 3.0, Color32::from_rgb(34, 40, 50));
                                        }
                                    }
                                    // Center encoder dial
                                    p.circle_filled(center, 22.0, Color32::from_rgb(24, 30, 40));
                                    p.circle_stroke(center, 22.0, Stroke::new(1.2_f32, pal.border));
                                    let knob_ang = -std::f32::consts::FRAC_PI_2 + (val as f32) * (std::f32::consts::TAU / 16.0);
                                    p.line_segment(
                                        [center, center + Vec2::new(knob_ang.cos() * 17.0, knob_ang.sin() * 17.0)],
                                        Stroke::new(2.0_f32, pal.accent),
                                    );
                                    p.text(
                                        center,
                                        Align2::CENTER_CENTER,
                                        format!("{:.0}", val),
                                        FontId::monospace(10.0),
                                        pal.fg,
                                    );
                                    // Click right half = +1 detent, left half = -1 detent
                                    if resp.clicked() {
                                        if let Some(pos) = resp.interact_pointer_pos() {
                                            let delta = if pos.x >= center.x { 1.0 } else { -1.0 };
                                            val = (val + delta).clamp(-60.0, 60.0);
                                            *pos_entry = val;
                                            pending_controls.push((slot.clone(), "position".into(), val));
                                        }
                                    }

                                    if cid.starts_with("rotary") {
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            for (lbl, d) in [("−5", -5.0), ("−1", -1.0), ("+1", 1.0), ("+5", 5.0)] {
                                                if ui.small_button(lbl).clicked() {
                                                    val = (val + d).clamp(-60.0, 60.0);
                                                    *pos_entry = val;
                                                    pending_controls.push((slot.clone(), "position".into(), val));
                                                }
                                            }
                                            if ui.small_button("0").on_hover_text("Reset knob to 0").clicked() {
                                                val = 0.0;
                                                *pos_entry = 0.0;
                                                pending_controls.push((slot.clone(), "position".into(), 0.0));
                                            }
                                        });
                                        let slider = ui.add(
                                            egui::Slider::new(&mut val, -60.0..=60.0)
                                                .step_by(1.0)
                                                .show_value(false),
                                        );
                                        if slider.changed() {
                                            *pos_entry = val;
                                        }
                                        if slider.drag_stopped() {
                                            pending_controls.push((slot.clone(), "position".into(), val));
                                        }
                                    }
                                });
                            ui.add_space(6.0);
                        } else if let Some(kv) = b.click_values.get(slot) {
                            // 3. Generic numeric sensor controls (ambient2 lux, thermo temp, etc.)
                            if !kv.is_empty() {
                                let mut keys: Vec<String> = kv.keys().cloned().collect();
                                keys.sort();
                                egui::Frame::NONE
                                    .fill(pal.surface)
                                    .stroke(Stroke::new(1.0_f32, pal.border))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::same(8))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!("{} · {} CONTROLS", slot.to_uppercase(), cid.to_uppercase()))
                                                .strong()
                                                .size(10.0)
                                                .color(pal.accent),
                                        );
                                        for k in keys {
                                            let cur_v = kv.get(&k).copied().unwrap_or(0.0);
                                            let dkey = format!("{slot}:{k}");
                                            let entry = self.control_drafts.entry(dkey).or_insert(cur_v);
                                            if (*entry - cur_v).abs() > 0.01 && !ui.ctx().is_using_pointer() {
                                                *entry = cur_v;
                                            }
                                            let mut v = *entry;
                                            let (lo, hi) = match k.as_str() {
                                                "lux" => (0.0, 2000.0),
                                                "temp" | "temperature" => (-40.0, 125.0),
                                                "humidity" => (0.0, 100.0),
                                                _ => (-100.0, 1000.0),
                                            };
                                            ui.horizontal(|ui| {
                                                ui.label(RichText::new(&k).monospace().size(10.0).color(pal.dim));
                                                let sl = ui.add(egui::Slider::new(&mut v, lo..=hi));
                                                if sl.changed() {
                                                    *entry = v;
                                                }
                                                if sl.drag_stopped() {
                                                    pending_controls.push((slot.clone(), k.clone(), v));
                                                }
                                            });
                                        }
                                    });
                                ui.add_space(6.0);
                            }
                        }
                    }
                    for (slot, id, val) in pending_controls {
                        self.send_request(
                            ui.ctx().clone(),
                            json!({ "type": "control", "slot": slot, "id": id, "value": val }),
                        );
                    }
                }
            }

            if ui.button("Ask JAC to Run Sim Check").clicked() {
                ctx.seed_chat = Some(
                    "Check the live Peripheral Pretender bench status (`bench_status`), inspect recent UART output and timeline activity, and summarize what the firmware is doing.".into(),
                );
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_big_endian_rgb565_oled_pixels() {
        // 2x1 image: pure red (0xF800) + pure green (0x07E0)
        let raw = [0xF8u8, 0x00, 0x07, 0xE0];
        let b64 = B64.encode(raw);
        let img = decode_rgb565_frame(&b64, 2, 1).expect("valid 2x1 rgb565");
        assert_eq!(img.size, [2, 1]);
        assert_eq!(img.pixels[0], Color32::from_rgb(255, 0, 0));
        assert_eq!(img.pixels[1], Color32::from_rgb(0, 255, 0));
    }
}
