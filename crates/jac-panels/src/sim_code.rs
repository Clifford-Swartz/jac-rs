//! Beginner-friendly C Firmware Studio for JAC's Peripheral Pretender Simulator.
//!
//! Provides ready-to-run C starter sketches, an inline Obsidian code editor with
//! line numbers & quick-insert API pills, 1-click `arm-none-eabi-gcc` compile +
//! hot-flash (`POST /api/firmware`), and live Flash/RAM memory bars.

use egui::{
    Color32, CornerRadius, Margin, Rect, RichText, ScrollArea, Stroke, Ui, Vec2,
};
use jac_ui::code_editor::{show_code_editor, CodeEditorState};
use jac_ui::theme::JacPalette;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct SketchTemplate {
    pub id: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub code: &'static str,
}

pub const SKETCHES: &[SketchTemplate] = &[
    SketchTemplate {
        id: "blinky",
        title: "Blinky + Button",
        subtitle: "Blinks LED0 at 2 Hz, speeds up to 8 Hz while holding SW0",
        code: r#"/*
 * Blinky + Button — Starter Sketch
 * Edit the delay numbers below and click "Build & Flash"!
 */
#include "console.h"
#include "sys_init.h"
#include "util.h"

int main(void)
{
    uint32_t ms = 0;
    uint32_t presses = 0;
    int was_pressed = 0;

    sys_initialize();
    systick_start();

    console_puts("=== JAC Blinky Ready ===\r\n");
    console_puts("LED0 blinks at 2 Hz. Click SW0 on the board for 8 Hz!\r\n");

    LED0_OFF();
    LED0_INIT();
    SW0_INIT();

    for (;;) {
        int pressed = SW0_PRESSED();
        if (pressed && !was_pressed) {
            presses++;
            console_puts("SW0 pressed! Count = ");
            console_put_dec(presses);
            console_puts("\r\n");
        }
        was_pressed = pressed;

        /* Change 250U (slow) or 62U (fast) to customize blink speed! */
        uint32_t half_period_ms = pressed ? 62U : 250U;
        if (++ms >= half_period_ms) {
            ms = 0;
            LED0_TOGGLE();
        }
        delay_ms(1);
    }
}
"#,
    },
    SketchTemplate {
        id: "breadboard_d13",
        title: "Breadboard LED (D13)",
        subtitle: "Pulses header pin J801.6 (D13) + LED0 — wire an external LED!",
        code: r#"/*
 * Breadboard Pin Pulser — Drives Arduino Header Pin D13 (J801.6)
 * Tip: Wire a 330 ohm resistor + LED from hole J801.6 to GND on the bench!
 */
#include "console.h"
#include "sys_init.h"
#include "util.h"

int main(void)
{
    uint32_t cycle = 0;

    sys_initialize();
    systick_start();

    LED0_OFF();
    LED0_INIT();

    /* Configure Arduino D13 header pin as push-pull digital output */
    ARDUINO_GROUP->PORT_DIRSET = (1U << ARDUINO_D13_PIN);

    console_puts("=== Breadboard D13 Pulser ===\r\n");
    console_puts("Toggling header pin J801.6 (D13) every 500 ms\r\n");

    for (;;) {
        cycle++;
        ARDUINO_GROUP->PORT_OUTTGL = (1U << ARDUINO_D13_PIN);
        LED0_TOGGLE();

        console_puts("Pulse #");
        console_put_dec(cycle);
        console_puts((cycle & 1U) ? " -> HIGH (3.3V)\r\n" : " -> LOW  (0.0V)\r\n");

        delay_ms(500);
    }
}
"#,
    },
    SketchTemplate {
        id: "morse_beacon",
        title: "Morse Code Beacon",
        subtitle: "Flashes SOS on LED0 while narrating dots & dashes over UART",
        code: r#"/*
 * Morse Code Beacon — Flashes "SOS" on LED0 + VCOM UART
 * Try changing UNIT_MS to speed up or slow down the signal!
 */
#include "console.h"
#include "sys_init.h"
#include "util.h"

#define UNIT_MS 140U

static void pulse(uint32_t units, const char *sym)
{
    console_puts(sym);
    LED0_ON();
    delay_ms(units * UNIT_MS);
    LED0_OFF();
    delay_ms(UNIT_MS);
}

int main(void)
{
    sys_initialize();
    systick_start();
    LED0_OFF();
    LED0_INIT();

    console_puts("=== JAC Morse Code Beacon ===\r\n");

    for (;;) {
        console_puts("TX: ");
        /* S: dot dot dot */
        pulse(1, "."); pulse(1, "."); pulse(1, ".");
        delay_ms(2 * UNIT_MS);
        console_puts(" ");
        /* O: dash dash dash */
        pulse(3, "-"); pulse(3, "-"); pulse(3, "-");
        delay_ms(2 * UNIT_MS);
        console_puts(" ");
        /* S: dot dot dot */
        pulse(1, "."); pulse(1, "."); pulse(1, ".");
        console_puts("  [SOS]\r\n");
        delay_ms(8 * UNIT_MS);
    }
}
"#,
    },
    SketchTemplate {
        id: "telemetry",
        title: "Heartbeat Telemetry",
        subtitle: "Streams uptime, tick counter, and live SW0 button state at 2 Hz",
        code: r#"/*
 * Heartbeat Telemetry — Clean UART Status Stream
 */
#include "console.h"
#include "sys_init.h"
#include "util.h"

int main(void)
{
    uint32_t tick = 0;

    sys_initialize();
    systick_start();
    LED0_OFF();
    LED0_INIT();
    SW0_INIT();

    console_puts("=== JAC Telemetry Stream ===\r\n");

    for (;;) {
        tick++;
        LED0_TOGGLE();

        console_puts("[tick=");
        console_put_dec(tick);
        console_puts("] uptime=");
        console_put_dec(tick * 500U);
        console_puts("ms  SW0=");
        console_puts(SW0_PRESSED() ? "PRESSED" : "open");
        console_puts("  LED0=");
        console_puts((tick & 1U) ? "ON\r\n" : "OFF\r\n");

        delay_ms(500);
    }
}
"#,
    },
];

#[derive(Debug, Clone, Default)]
pub struct MemUsage {
    pub flash_used: u64,
    pub flash_total: u64,
    pub flash_pct: f32,
    pub ram_used: u64,
    pub ram_total: u64,
    pub ram_pct: f32,
}

#[derive(Debug, Clone)]
pub struct BuildOutcome {
    pub ok: bool,
    pub elapsed_ms: u64,
    pub elf_path: Option<PathBuf>,
    pub mem: Option<MemUsage>,
    pub log: String,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmwareArch {
    ArmCortexM,
    Avr,
    Pic16,
    Pic18,
    Pic24DsPic,
    Pic32Mips,
}

impl FirmwareArch {
    pub fn label(self) -> &'static str {
        match self {
            Self::ArmCortexM => "ARM Cortex-M (arm-none-eabi-gcc)",
            Self::Avr => "AVR (avr-gcc / XC8)",
            Self::Pic16 => "PIC16 (MPLAB XC8)",
            Self::Pic18 => "PIC18 (MPLAB XC8)",
            Self::Pic24DsPic => "PIC24 / dsPIC33 (MPLAB XC16)",
            Self::Pic32Mips => "PIC32 MIPS (MPLAB XC32)",
        }
    }

    pub fn fw_subdir(self) -> &'static str {
        match self {
            Self::ArmCortexM => "hello",
            Self::Avr => "avr-hello",
            Self::Pic16 => "pic16-hello",
            Self::Pic18 => "pic18-hello",
            Self::Pic24DsPic => "pic24-hello",
            Self::Pic32Mips => "pic32m-hello",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BoardMkInfo {
    pub arch: FirmwareArch,
    pub board_dir: String,
    pub device: String,
    pub dfp_dir: String,
    pub arch_flags: Vec<String>,
    pub board_ldflags: Vec<String>,
}

pub enum CodeAction {
    BuildAndFlash { sketch_id: String, code: String },
    LoadElfFile,
    OpenInEditor(PathBuf),
    AskPlato(String),
}

pub struct SimCodeState {
    pub sketch_id: String,
    pub sketch_title: String,
    pub code: String,
    pub editor: CodeEditorState,
    pub building: bool,
    pub last_build: Option<BuildOutcome>,
    pub saved_path: Option<PathBuf>,
}

impl Default for SimCodeState {
    fn default() -> Self {
        let first = &SKETCHES[0];
        let mut s = Self {
            sketch_id: first.id.to_string(),
            sketch_title: first.title.to_string(),
            code: first.code.to_string(),
            editor: CodeEditorState {
                id_salt: "sim_code_studio".into(),
                font_size: 12.0,
                show_minimap: true,
                ..CodeEditorState::default()
            },
            building: false,
            last_build: None,
            saved_path: None,
        };
        // Load previously edited sketch from disk if present
        if let Some(p) = sketch_disk_path(first.id) {
            if let Ok(saved) = std::fs::read_to_string(&p) {
                if !saved.trim().is_empty() {
                    s.code = saved;
                }
            }
            s.saved_path = Some(p);
        }
        s
    }
}

impl SimCodeState {
    pub fn select_sketch(&mut self, tpl: &SketchTemplate) {
        self.sketch_id = tpl.id.to_string();
        self.sketch_title = tpl.title.to_string();
        self.code = tpl.code.to_string();
        self.last_build = None;
        if let Some(p) = sketch_disk_path(tpl.id) {
            let _ = save_sketch_to_disk(&p, &self.code);
            self.saved_path = Some(p);
        }
    }

    pub fn persist(&mut self) -> Option<PathBuf> {
        let p = sketch_disk_path(&self.sketch_id)?;
        let _ = save_sketch_to_disk(&p, &self.code);
        self.saved_path = Some(p.clone());
        Some(p)
    }
}

pub fn sketch_disk_path(sketch_id: &str) -> Option<PathBuf> {
    let dir = dirs::home_dir()?.join(".jac").join("sketches");
    Some(dir.join(format!("{sketch_id}.c")))
}

pub fn save_sketch_to_disk(path: &Path, code: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, code)
}

/// Locate `arm-none-eabi-gcc` and its sibling `bin` directory for MSYS2 DLLs.
pub fn find_arm_gcc() -> Option<(PathBuf, Option<PathBuf>)> {
    if let Ok(env_cc) = std::env::var("ARM_GCC") {
        let p = PathBuf::from(env_cc);
        if p.is_file() {
            let bin = p.parent().map(|d| d.to_path_buf());
            return Some((p, bin));
        }
    }
    #[cfg(windows)]
    {
        for cand in [
            r"C:\msys64\ucrt64\bin\arm-none-eabi-gcc.exe",
            r"C:\msys64\mingw64\bin\arm-none-eabi-gcc.exe",
            r"C:\Program Files (x86)\Arm GNU Toolchain arm-none-eabi\bin\arm-none-eabi-gcc.exe",
        ] {
            let p = PathBuf::from(cand);
            if p.is_file() {
                let bin = p.parent().map(|d| d.to_path_buf());
                return Some((p, bin));
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        let exe = if cfg!(windows) { "arm-none-eabi-gcc.exe" } else { "arm-none-eabi-gcc" };
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(exe);
            if cand.is_file() {
                return Some((cand, Some(dir)));
            }
        }
    }
    None
}

/// Locate a Microchip compiler inside `C:\Program Files\Microchip\<tool>\<ver>\<rel_exe>` (newest version first) or PATH.
fn find_microchip_compiler(tool_folder: &str, rel_exe: &str, path_names: &[&str], env_var: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    if let Ok(env_cc) = std::env::var(env_var) {
        let p = PathBuf::from(env_cc);
        if p.is_file() {
            let bin = p.parent().map(|d| d.to_path_buf());
            return Some((p, bin));
        }
    }
    #[cfg(windows)]
    {
        for base in [r"C:\Program Files\Microchip", r"C:\Program Files (x86)\Microchip"] {
            let root = Path::new(base).join(tool_folder);
            if let Ok(rd) = std::fs::read_dir(&root) {
                let mut vers: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                vers.sort();
                vers.reverse(); // newest version first (e.g. v4.00 > v2.50)
                for vdir in vers {
                    let cand = vdir.join(rel_exe);
                    if cand.is_file() {
                        let bin = cand.parent().map(|d| d.to_path_buf());
                        return Some((cand, bin));
                    }
                }
            }
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for name in path_names {
            for dir in std::env::split_paths(&path_var) {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some((cand, Some(dir)));
                }
            }
        }
    }
    None
}

pub fn find_avr_gcc() -> Option<(PathBuf, Option<PathBuf>)> {
    find_microchip_compiler(
        "xc8",
        r"avr\bin\avr-gcc.exe",
        &["avr-gcc.exe", "avr-gcc"],
        "AVR_GCC",
    )
}

pub fn find_xc8_cc() -> Option<(PathBuf, Option<PathBuf>)> {
    find_microchip_compiler(
        "xc8",
        r"bin\xc8-cc.exe",
        &["xc8-cc.exe", "xc8-cc"],
        "XC8_CC",
    )
}

pub fn find_xc16_gcc() -> Option<(PathBuf, Option<PathBuf>)> {
    find_microchip_compiler(
        "xc16",
        r"bin\xc16-gcc.exe",
        &["xc16-gcc.exe", "xc16-gcc"],
        "XC16_GCC",
    )
}

pub fn find_xc32_gcc() -> Option<(PathBuf, Option<PathBuf>)> {
    find_microchip_compiler(
        "xc32",
        r"bin\xc32-gcc.exe",
        &["xc32-gcc.exe", "xc32-gcc"],
        "XC32_GCC",
    )
}

/// Auto-discover the newest installed ARM CMSIS `Core/Include` directory under
/// `~/.mchp_packs/ARM/CMSIS/*` (or MPLAB X packs).
pub fn find_newest_cmsis_include(home: &Path) -> Option<PathBuf> {
    let mut roots = vec![home.join(".mchp_packs").join("ARM").join("CMSIS")];
    #[cfg(windows)]
    {
        let mplab = Path::new(r"C:\Program Files\Microchip\MPLABX");
        if let Ok(rd) = std::fs::read_dir(mplab) {
            let mut vers: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path().join("packs").join("ARM").join("CMSIS"))
                .filter(|p| p.is_dir())
                .collect();
            vers.sort();
            vers.reverse();
            roots.extend(vers);
        }
    }
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        let mut vers: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        vers.sort_by(|a, b| {
            let parse = |p: &Path| -> Vec<u32> {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .split('.')
                    .map(|part| part.parse::<u32>().unwrap_or(0))
                    .collect()
            };
            parse(b).cmp(&parse(a))
        });
        for vdir in vers {
            let inc = vdir.join("CMSIS").join("Core").join("Include");
            if inc.is_dir() {
                return Some(inc);
            }
        }
    }
    None
}

/// Resolve a Microchip DFP directory (checking `~/.mchp_packs/Microchip` and MPLAB X installed packs,
/// falling back to the latest installed version of that pack family if the exact version differs).
pub fn resolve_installed_dfp(dfp_rel: &str) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".mchp_packs").join("Microchip"));
    }
    #[cfg(windows)]
    {
        let mplab = Path::new(r"C:\Program Files\Microchip\MPLABX");
        if let Ok(rd) = std::fs::read_dir(mplab) {
            let mut vers: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path().join("packs").join("Microchip"))
                .filter(|p| p.is_dir())
                .collect();
            vers.sort();
            vers.reverse();
            roots.extend(vers);
        }
    }

    // 1. Exact version match
    for r in &roots {
        let cand = r.join(dfp_rel);
        if cand.is_dir() {
            return Some(cand);
        }
    }

    // 2. Same pack family, latest installed version (e.g. `AVR-Dx_DFP/2.8.343` -> `AVR-Dx_DFP/<newest>`)
    let norm = dfp_rel.replace('\\', "/");
    let mut parts = norm.split('/');
    let pack_name = parts.next()?;
    let _old_ver = parts.next()?;
    let tail: Vec<&str> = parts.collect();
    for r in &roots {
        let pack_root = r.join(pack_name);
        let Ok(rd) = std::fs::read_dir(&pack_root) else { continue };
        let mut vers: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        vers.sort();
        vers.reverse();
        for vdir in vers {
            let mut cand = vdir;
            for seg in &tail {
                cand = cand.join(seg);
            }
            if cand.is_dir() {
                return Some(cand);
            }
        }
    }
    None
}

/// Metadata for one of the boards in `tools/pp_web/boards/*/board.json` (or `GET /api/boards`),
/// used to render JAC's visual searchable Board Picker modal and active toolbar pill.
#[derive(Debug, Clone)]
pub struct BoardCatalogEntry {
    pub id: String,
    pub name: String,
    pub short_name: String,
    pub machine: String,
    pub device: String,
    pub part: String,
    pub category: String,
    pub vendor: String,
    pub raw_form_factor: String,
    pub family: &'static str,
    pub form_factor: &'static str,
    pub fidelity: String,
    pub size_mm: [f32; 2],
    pub is_svg: bool,
    pub mikrobus_slots: usize,
    pub led_count: usize,
    pub button_count: usize,
    pub has_arduino_header: bool,
    pub c_studio_ready: bool,
    pub dfp_installed: bool,
    pub thumb_path: Option<PathBuf>,
}

pub fn short_board_name(full_name: &str) -> String {
    let s = full_name
        .split(" on a ")
        .next()
        .unwrap_or(full_name)
        .trim();
    if let Some((head, _)) = s.rsplit_once(" (") {
        if !head.trim().is_empty() {
            return head.trim().to_string();
        }
    }
    s.to_string()
}

pub fn parse_fidelity_level(val: Option<&serde_json::Value>) -> String {
    match val {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
        Some(serde_json::Value::Object(obj)) => obj
            .get("level")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("atdf")
            .to_string(),
        _ => "medium".to_string(),
    }
}

pub fn classify_board_family(
    id: &str,
    category: &str,
    device: &str,
    machine: &str,
    name: &str,
) -> &'static str {
    let i = id.to_ascii_lowercase();
    let c = category.to_ascii_lowercase();
    let d = device.to_ascii_lowercase();
    let m = machine.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();

    if i.starts_with("chip-") || m.ends_with("-chip") {
        return "Bare Chip";
    }

    // 1. Primary classification from `board.json` / `/api/boards` `category` field
    match c.as_str() {
        "riscv" | "rv32" | "rv64" | "mi_v" | "polarfire" => return "RISC-V",
        "pic16" | "pic18" | "pic12" | "pic10" => return "PIC16 / 18",
        "pic24" | "dspic" | "dspic30" | "dspic33" | "dspic33a" => return "PIC24 / dsPIC",
        "mips" | "pic32m" | "pic32mx" | "pic32mz" | "pic32mk" | "pic32mm" => return "PIC32 MIPS",
        "avr" | "avr8" | "avr8x" | "xmega" => return "AVR",
        "mpu" | "arm9" | "arm_a" | "cortex_a" | "linux_mpu" => return "Linux MPU",
        "wireless" | "ble" | "zigbee" | "wifi" => return "Wireless",
        "arm_m0" | "arm_m0p" | "arm_m3" | "arm_m4" | "arm_m7" | "arm_m23" | "arm_m33" => {
            if d.starts_with("wbz") || d.starts_with("wlr") || d.contains("bz6") || m.starts_with("wbz") || m.starts_with("wlr") || m.contains("bz6") {
                return "Wireless";
            }
            if d.starts_with("pic32") || m.starts_with("pic32") || n.contains("pic32c") {
                return "PIC32";
            }
            return "SAM";
        }
        _ => {}
    }

    // 2. Fallback classification from `device`, `machine`, and `name` across all 20 architectures
    if d.starts_with("mpfs") || d.contains("riscv") || m.contains("riscv") || n.contains("risc-v") || n.contains("polarfire") {
        "RISC-V"
    } else if d.starts_with("pic16")
        || d.starts_with("pic18")
        || d.starts_with("pic12")
        || d.starts_with("pic10")
        || m.starts_with("pic16")
        || m.starts_with("pic18")
        || n.starts_with("pic16")
        || n.starts_with("pic18")
    {
        "PIC16 / 18"
    } else if d.starts_with("pic24")
        || d.starts_with("dspic")
        || m.starts_with("pic24")
        || m.starts_with("dspic")
        || n.starts_with("pic24")
        || n.starts_with("dspic")
    {
        "PIC24 / dsPIC"
    } else if d.starts_with("pic32mm")
        || d.starts_with("pic32mx")
        || d.starts_with("pic32mz")
        || d.starts_with("pic32mk")
        || m.starts_with("pic32mm")
        || m.starts_with("pic32mx")
        || m.starts_with("pic32mz")
        || m.starts_with("pic32mk")
    {
        "PIC32 MIPS"
    } else if d.starts_with("sam9")
        || d.starts_with("sama5")
        || d.starts_with("sama7")
        || d.starts_with("at91sam9")
        || m.starts_with("sam9")
        || m.starts_with("sama5")
        || m.starts_with("sama7")
        || n.starts_with("sam9")
        || n.starts_with("sama5")
        || n.starts_with("sama7")
    {
        "Linux MPU"
    } else if d.starts_with("attiny")
        || d.starts_with("atmega")
        || d.starts_with("atxmega")
        || d.starts_with("avr")
        || d.starts_with("at90")
        || m.starts_with("attiny")
        || m.starts_with("atmega")
        || m.starts_with("atxmega")
        || m.starts_with("avr")
    {
        "AVR"
    } else if d.starts_with("wbz")
        || d.starts_with("wlr")
        || d.contains("bz6")
        || d.starts_with("wfi32")
        || m.starts_with("wbz")
        || m.starts_with("wlr")
        || m.contains("bz6")
    {
        "Wireless"
    } else if d.starts_with("pic32") || m.starts_with("pic32") || n.starts_with("pic32") {
        "PIC32"
    } else if d.starts_with("atsam")
        || d.starts_with("sam")
        || d.starts_with("mec")
        || d.starts_with("cec")
        || m.starts_with("atsam")
        || m.starts_with("sam")
        || n.contains("sam")
        || n.contains("cortex")
    {
        "SAM"
    } else {
        "Other"
    }
}

pub fn classify_form_factor(id: &str, raw_ff: &str, machine: &str, name: &str) -> &'static str {
    let i = id.to_ascii_lowercase();
    let f = raw_ff.to_ascii_lowercase();
    let m = machine.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    if i.starts_with("chip-") || m.ends_with("-chip") || f == "chip" {
        "IC Package"
    } else if f == "cnano" || f == "arduino_nano" || m.contains("cnano") || n.contains("nano") {
        "Nano"
    } else if f == "ultra" || m.contains("cultra") || m.contains("cult") || m.contains("xult") || n.contains("ultra") {
        "Ultra"
    } else if f == "xpro" || f == "cpro" || m.contains("cpro") || m.contains("xpro") || n.contains("pro") {
        "Pro / XPro"
    } else if f == "pim" {
        "PIM"
    } else if f.starts_with("arduino") || matches!(f.as_str(), "feather" | "trinket" | "wearable") {
        "Maker"
    } else if f == "breakout" {
        "Breakout"
    } else if f == "handheld" {
        "Handheld"
    } else if f == "starter_kit" {
        "Starter Kit"
    } else if f == "evb" {
        "EVB"
    } else {
        "Board"
    }
}

/// Metadata for a MikroE Click board from `tools/pp_web/clicks.json`,
/// used to render JAC's Visual 38-Click Picker modal.
#[derive(Debug, Clone)]
pub struct ClickCatalogEntry {
    pub id: String,
    pub name: String,
    pub chip: String,
    pub bus: String,
    pub category: String,
    pub group: &'static str,
    pub description: String,
    pub thumb_path: Option<PathBuf>,
}

fn classify_click_group(id: &str, category: &str, name: &str) -> &'static str {
    let c = category.to_ascii_lowercase();
    let i = id.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    if c.contains("display") || c.contains("led") || i.starts_with("oled") || i.starts_with("8x8") || i == "7seg" || i == "lcdmini" || i.starts_with("ledring") {
        "Displays"
    } else if c.contains("sensor") || c.contains("env") || c.contains("meas") || matches!(i.as_str(), "accel" | "ambient2" | "color2" | "gnss" | "thermo8" | "thermok" | "weather" | "adc") {
        "Sensors"
    } else if c.contains("input") || c.contains("hmi") || i.starts_with("button") || i.starts_with("rotary") || i == "pot" || i == "thumbstick" {
        "Inputs"
    } else if c.contains("motor") || c.contains("actuat") || c.contains("audio") || matches!(i.as_str(), "servo" | "dcmotor" | "fan" | "relay" | "buzz") || n.contains("relay") {
        "Actuators"
    } else {
        "Wireless / I/O"
    }
}

/// Load all MikroE Click boards from `tools/pp_web/clicks.json` + `clicks/<id>/top.png`.
pub fn load_click_catalog(pp_repo: &Path) -> Vec<ClickCatalogEntry> {
    let json_path = pp_repo.join("tools").join("pp_web").join("clicks.json");
    let clicks_dir = pp_repo.join("tools").join("pp_web").join("clicks");
    let Ok(raw) = std::fs::read_to_string(&json_path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let Some(map) = val.as_object() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (id, item) in map {
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(id)
            .to_string();
        let chip = item
            .get("chip")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let bus = item
            .get("bus")
            .and_then(|v| v.as_str())
            .unwrap_or("GPIO")
            .to_string();
        let category = item
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let thumb_path = {
            let p = clicks_dir.join(id).join("top.png");
            p.is_file().then_some(p)
        };
        let group = classify_click_group(id, &category, &name);
        out.push(ClickCatalogEntry {
            id: id.clone(),
            name,
            chip,
            bus,
            category,
            group,
            description,
            thumb_path,
        });
    }
    out.sort_by(|a, b| a.group.cmp(b.group).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Pre-indexed set of firmware `board.mk` entries and installed DFP pack families so
/// cataloging 840+ boards requires O(1) lookups instead of 20,000+ filesystem probes.
struct FastCatalogIndex {
    /// normalized board_dir -> dfp_dir
    board_mk_dfps: std::collections::HashMap<String, String>,
    /// installed pack family names (lowercase, e.g. "pic32cm-mc_dfp")
    installed_pack_families: std::collections::HashSet<String>,
    has_avr_root: bool,
}

impl FastCatalogIndex {
    fn build(pp_repo: Option<&Path>) -> Self {
        let mut board_mk_dfps = std::collections::HashMap::new();
        let mut has_avr_root = false;
        if let Some(repo) = pp_repo {
            has_avr_root = repo.join("firmware").join("avr-hello").join("Makefile").is_file();
            let fw_root = repo.join("firmware");
            for subdir in [
                "hello",
                "avr-hello",
                "pic16-hello",
                "pic18-hello",
                "pic24-hello",
                "pic32m-hello",
            ] {
                let boards_root = fw_root.join(subdir).join("boards");
                let Ok(rd) = std::fs::read_dir(&boards_root) else { continue };
                for e in rd.flatten() {
                    let dir = e.path();
                    if !dir.is_dir() {
                        continue;
                    }
                    let mk_path = dir.join("board.mk");
                    if let Ok(txt) = std::fs::read_to_string(&mk_path) {
                        let bdir = e.file_name().to_string_lossy().to_ascii_lowercase();
                        if let Some(info) = parse_board_mk(&bdir, &txt) {
                            board_mk_dfps.entry(bdir).or_insert(info.dfp_dir);
                        }
                    }
                }
            }
        }

        let mut installed_pack_families = std::collections::HashSet::new();
        let mut pack_roots = Vec::new();
        if let Some(home) = dirs::home_dir() {
            pack_roots.push(home.join(".mchp_packs").join("Microchip"));
        }
        #[cfg(windows)]
        {
            let mplab = Path::new(r"C:\Program Files\Microchip\MPLABX");
            if let Ok(rd) = std::fs::read_dir(mplab) {
                for e in rd.flatten() {
                    let p = e.path().join("packs").join("Microchip");
                    if p.is_dir() {
                        pack_roots.push(p);
                    }
                }
            }
        }
        for root in pack_roots {
            if let Ok(rd) = std::fs::read_dir(&root) {
                for e in rd.flatten() {
                    if e.path().is_dir() {
                        installed_pack_families
                            .insert(e.file_name().to_string_lossy().to_ascii_lowercase());
                    }
                }
            }
        }

        Self {
            board_mk_dfps,
            installed_pack_families,
            has_avr_root,
        }
    }

    fn lookup_dfp(&self, key: &str) -> Option<&str> {
        let raw = key.split(',').next().unwrap_or(key).trim();
        if raw.is_empty() {
            return None;
        }
        let norm = raw.to_ascii_lowercase().replace('-', "_");
        if self.has_avr_root
            && matches!(norm.as_str(), "avr64ea48" | "avr64ea48_cnano" | "ev66e56a")
        {
            return Some("AVR-Ex_DFP/2.8.189");
        }
        let mut cands = vec![norm.clone()];
        if let Some(stripped) = norm.strip_prefix("at") {
            cands.push(stripped.to_string());
        }
        if norm.starts_with("sam") && !norm.starts_with("sam_") {
            cands.push(format!("sam_{}", &norm[3..]));
        }
        if norm.starts_with("atsam") {
            cands.push(format!("sam_{}", &norm[5..]));
        }
        for base in cands.clone() {
            if let Some(trimmed) = base.strip_suffix("_b") {
                cands.push(trimmed.to_string());
            }
        }
        for c in &cands {
            if let Some(dfp) = self.board_mk_dfps.get(c) {
                return Some(dfp.as_str());
            }
        }
        None
    }

    fn dfp_ready(&self, machine: &str, id: &str) -> (bool, bool) {
        let dfp = self.lookup_dfp(machine).or_else(|| self.lookup_dfp(id));
        match dfp {
            Some(rel) => {
                let pack = rel
                    .replace('\\', "/")
                    .split('/')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                (true, self.installed_pack_families.contains(&pack))
            }
            None => (false, false),
        }
    }
}

fn sort_board_catalog(out: &mut [BoardCatalogEntry]) {
    out.sort_by(|a, b| {
        let rank = |e: &BoardCatalogEntry| -> u8 {
            if e.id == "ev15n46a" {
                0
            } else if e.c_studio_ready && e.dfp_installed {
                1
            } else if e.c_studio_ready {
                2
            } else if !e.is_svg {
                3
            } else {
                4
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
    });
}

/// Build a `BoardCatalogEntry` list from `GET /api/boards` JSON, enriched with local
/// `board.mk` / `top.png` metadata when the repo path is known.
pub fn load_board_catalog_from_api(
    api_val: &serde_json::Value,
    pp_repo: Option<&Path>,
) -> Vec<BoardCatalogEntry> {
    let Some(arr) = api_val.get("boards").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let fast_idx = FastCatalogIndex::build(pp_repo);
    let boards_root = pp_repo.map(|r| r.join("tools").join("pp_web").join("boards"));

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let id = item
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&id)
            .to_string();
        let short_name = short_board_name(&name);
        let machine = item
            .get("machine")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let device = item
            .get("device")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let part = item
            .get("part")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let category = item
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let vendor = item
            .get("vendor")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Microchip")
            .to_string();
        let raw_form_factor = item
            .get("form_factor")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let image = item
            .get("image")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let is_svg = image.ends_with(".svg") || image.is_empty();
        let fidelity = parse_fidelity_level(item.get("fidelity"));

        let (c_studio_ready, dfp_installed) = fast_idx.dfp_ready(&machine, &id);
        let thumb_path = if !is_svg {
            boards_root
                .as_ref()
                .map(|r| r.join(&id).join("top.png"))
                .filter(|p| p.is_file())
        } else {
            None
        };
        let family = classify_board_family(&id, &category, &device, &machine, &name);
        let form_factor = classify_form_factor(&id, &raw_form_factor, &machine, &name);
        let has_arduino_header = raw_form_factor.contains("arduino");

        out.push(BoardCatalogEntry {
            id,
            name,
            short_name,
            machine,
            device,
            part,
            category,
            vendor,
            raw_form_factor,
            family,
            form_factor,
            fidelity,
            size_mm: [90.0, 60.0],
            is_svg,
            mikrobus_slots: 0,
            led_count: 0,
            button_count: 0,
            has_arduino_header,
            c_studio_ready,
            dfp_installed,
            thumb_path,
        });
    }
    sort_board_catalog(&mut out);
    out
}

/// Load all boards from `tools/pp_web/boards/*/board.json` for the visual Board Picker.
pub fn load_board_catalog(pp_repo: &Path) -> Vec<BoardCatalogEntry> {
    let boards_root = pp_repo.join("tools").join("pp_web").join("boards");
    let Ok(rd) = std::fs::read_dir(&boards_root) else {
        return Vec::new();
    };
    let fast_idx = FastCatalogIndex::build(Some(pp_repo));

    let mut out = Vec::new();
    for entry in rd.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let json_path = dir.join("board.json");
        let Ok(raw) = std::fs::read_to_string(&json_path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let id = val
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned());
        let name = val
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&id)
            .to_string();
        let short_name = short_board_name(&name);
        let machine = val
            .get("machine")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let device = val
            .get("device")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let part = val
            .get("part")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let category = val
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let vendor = val
            .get("vendor")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Microchip")
            .to_string();
        let raw_form_factor = val
            .get("form_factor")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let fidelity = parse_fidelity_level(val.get("fidelity"));
        let size_mm = val
            .get("size_mm")
            .and_then(|v| v.as_array())
            .map(|a| {
                [
                    a.first().and_then(|x| x.as_f64()).unwrap_or(90.0) as f32,
                    a.get(1).and_then(|x| x.as_f64()).unwrap_or(60.0) as f32,
                ]
            })
            .unwrap_or([90.0, 60.0]);
        let img_field = val
            .get("image")
            .and_then(|v| v.as_str())
            .unwrap_or("top.png");
        let mikrobus_slots = val
            .get("headers")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .or_else(|| val.get("mikrobus_buses").and_then(|v| v.as_object()).map(|m| m.len()))
            .unwrap_or(0);
        let led_count = val
            .get("leds")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let button_count = val
            .get("buttons")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let has_arduino_header = raw_form_factor.contains("arduino")
            || raw.to_ascii_lowercase().contains("arduino")
            || raw.contains("\"D13\"")
            || raw.contains("D13(");

        let (c_studio_ready, dfp_installed) = fast_idx.dfp_ready(&machine, &id);
        let png_path = dir.join("top.png");
        let thumb_path = (!img_field.ends_with(".svg") && png_path.is_file()).then_some(png_path);
        let is_svg = img_field.ends_with(".svg") || thumb_path.is_none();
        let family = classify_board_family(&id, &category, &device, &machine, &name);
        let form_factor = classify_form_factor(&id, &raw_form_factor, &machine, &name);

        out.push(BoardCatalogEntry {
            id,
            name,
            short_name,
            machine,
            device,
            part,
            category,
            vendor,
            raw_form_factor,
            family,
            form_factor,
            fidelity,
            size_mm,
            is_svg,
            mikrobus_slots,
            led_count,
            button_count,
            has_arduino_header,
            c_studio_ready,
            dfp_installed,
            thumb_path,
        });
    }

    sort_board_catalog(&mut out);
    out
}

/// Resolve `firmware/<arch>/boards/<dir>/board.mk` across ALL 6 Microchip architectures:
/// ARM Cortex-M (`hello`), AVR (`avr-hello`), PIC16 (`pic16-hello`), PIC18 (`pic18-hello`),
/// PIC24/dsPIC33 (`pic24-hello`), and PIC32 MIPS (`pic32m-hello`).
pub fn resolve_board_mk(pp_repo: &Path, machine: &str) -> Option<BoardMkInfo> {
    let raw = machine.split(',').next().unwrap_or(machine).trim();
    if raw.is_empty() {
        return None;
    }
    let norm = raw.to_ascii_lowercase().replace('-', "_");
    let mut candidates = vec![norm.clone()];
    if let Some(stripped) = norm.strip_prefix("at") {
        candidates.push(stripped.to_string());
    }
    if norm.starts_with("sam") && !norm.starts_with("sam_") {
        candidates.push(format!("sam_{}", &norm[3..]));
    }
    if norm.starts_with("atsam") {
        candidates.push(format!("sam_{}", &norm[5..]));
    }
    for base in candidates.clone() {
        if let Some(trimmed) = base.strip_suffix("_b") {
            candidates.push(trimmed.to_string());
        }
    }

    // Special root board for AVR64EA48 Curiosity Nano (ev66e56a) in firmware/avr-hello/
    if matches!(norm.as_str(), "avr64ea48" | "avr64ea48_cnano" | "ev66e56a")
        && pp_repo.join("firmware").join("avr-hello").join("Makefile").is_file()
    {
        return Some(BoardMkInfo {
            arch: FirmwareArch::Avr,
            board_dir: String::new(), // root of firmware/avr-hello
            device: "avr64ea48".into(),
            dfp_dir: "AVR-Ex_DFP/2.8.189".into(),
            arch_flags: Vec::new(),
            board_ldflags: Vec::new(),
        });
    }

    let fw_root = pp_repo.join("firmware");
    let search_trees = [
        (FirmwareArch::ArmCortexM, "hello"),
        (FirmwareArch::Avr, "avr-hello"),
        (FirmwareArch::Pic16, "pic16-hello"),
        (FirmwareArch::Pic18, "pic18-hello"),
        (FirmwareArch::Pic24DsPic, "pic24-hello"),
        (FirmwareArch::Pic32Mips, "pic32m-hello"),
    ];

    for (arch, subdir) in search_trees {
        let boards_root = fw_root.join(subdir).join("boards");
        if let Some(board_dir) = candidates
            .iter()
            .find(|c| boards_root.join(c).join("board.mk").is_file())
        {
            if let Ok(mk_text) = std::fs::read_to_string(boards_root.join(board_dir).join("board.mk")) {
                if let Some(mut info) = parse_board_mk(board_dir, &mk_text) {
                    info.arch = arch;
                    return Some(info);
                }
            }
        }
    }
    None
}

/// Load a real architecture-native starter C sketch (e.g. `blinky.c` or `hello.c`) from `firmware/<arch>/`.
pub fn load_arch_starter_sketch(pp_repo: &Path, bmk: &BoardMkInfo) -> Option<(String, String, String)> {
    if bmk.arch == FirmwareArch::ArmCortexM {
        return None;
    }
    let fw_dir = pp_repo.join("firmware").join(bmk.arch.fw_subdir());
    for fname in ["blinky.c", "hello.c"] {
        let p = fw_dir.join(fname);
        if let Ok(code) = std::fs::read_to_string(&p) {
            if !code.trim().is_empty() {
                let stem = fname.trim_end_matches(".c");
                let id = format!("{}_{}", bmk.arch.fw_subdir().replace('-', "_"), stem);
                let title = format!("{} ({})", bmk.device, fname);
                return Some((id, title, code));
            }
        }
    }
    None
}

pub fn parse_board_mk(board_dir: &str, mk_text: &str) -> Option<BoardMkInfo> {
    let mut device = String::new();
    let mut dfp_dir = String::new();
    let mut arch_flags = vec!["-mcpu=cortex-m0plus".to_string(), "-mthumb".to_string()];
    let mut board_ldflags = Vec::new();

    for raw_line in mk_text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once(":=").or_else(|| line.split_once('=')) {
            let key = k.trim();
            let val = v.trim();
            match key {
                "DEVICE" => device = val.to_string(),
                "DFP_DIR" => dfp_dir = val.to_string(),
                "ARCH" if !val.is_empty() => {
                    arch_flags = val.split_whitespace().map(|s| s.to_string()).collect();
                }
                "BOARD_LDFLAGS" if !val.is_empty() => {
                    board_ldflags = val.split_whitespace().map(|s| s.to_string()).collect();
                }
                _ => {}
            }
        }
    }
    if device.is_empty() || dfp_dir.is_empty() {
        return None;
    }
    Some(BoardMkInfo {
        arch: FirmwareArch::ArmCortexM,
        board_dir: board_dir.to_string(),
        device,
        dfp_dir,
        arch_flags,
        board_ldflags,
    })
}

fn parse_size_bytes(num_str: &str, unit: &str) -> u64 {
    let n = num_str.parse::<f64>().unwrap_or(0.0);
    let mul = match unit.to_ascii_uppercase().as_str() {
        "B" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        _ => 1.0,
    };
    (n * mul).round() as u64
}

/// Parse GCC `-Wl,--print-memory-usage` output into Flash/RAM telemetry bars.
pub fn parse_memory_usage(output: &str) -> Option<MemUsage> {
    let mut mem = MemUsage::default();
    let mut found = false;
    for line in output.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 6 {
            let region = parts[0].trim_end_matches(':').to_ascii_lowercase();
            let used = parse_size_bytes(parts[1], parts[2]);
            let total = parse_size_bytes(parts[3], parts[4]);
            let pct = parts[5].trim_end_matches('%').parse::<f32>().unwrap_or(0.0);
            if matches!(region.as_str(), "rom" | "flash" | "text") {
                mem.flash_used = used;
                mem.flash_total = total;
                mem.flash_pct = pct;
                found = true;
            } else if matches!(region.as_str(), "ram" | "sram" | "data") {
                mem.ram_used = used;
                mem.ram_total = total;
                mem.ram_pct = pct;
                found = true;
            }
        }
    }
    found.then_some(mem)
}

/// Extract 1-indexed line numbers from GCC compiler error diagnostics (e.g. `blinky.c:24:12: error: ...`).
pub fn extract_gcc_error_lines(log: &str) -> Vec<usize> {
    let mut lines = Vec::new();
    for raw in log.lines() {
        let lower = raw.to_ascii_lowercase();
        let Some(err_pos) = lower.find(": error:").or_else(|| lower.find(": fatal error:")) else {
            continue;
        };
        let prefix = &raw[..err_pos];
        let mut nums = Vec::new();
        for seg in prefix.rsplit(':') {
            if !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(n) = seg.parse::<usize>() {
                    nums.push(n);
                }
                if nums.len() == 2 {
                    break;
                }
            } else {
                break;
            }
        }
        // `file.c:LINE:COL:` -> nums = [COL, LINE]; `file.c:LINE:` -> nums = [LINE]
        let line_no = if nums.len() >= 2 {
            nums[1]
        } else if nums.len() == 1 {
            nums[0]
        } else {
            0
        };
        if line_no > 0 && !lines.contains(&line_no) {
            lines.push(line_no);
        }
    }
    lines.sort_unstable();
    lines
}

fn finish_compile_cmd(
    mut cmd: std::process::Command,
    compiler_lbl: &str,
    target_lbl: &str,
    elf_path: PathBuf,
    t0: Instant,
) -> BuildOutcome {
    match cmd.output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            let combined = if stderr.trim().is_empty() {
                stdout.clone()
            } else {
                format!("{stderr}\n{stdout}")
            };
            let mem = parse_memory_usage(&stdout).or_else(|| parse_memory_usage(&stderr));
            let dt = t0.elapsed().as_millis() as u64;
            if out.status.success() && elf_path.is_file() {
                BuildOutcome {
                    ok: true,
                    elapsed_ms: dt,
                    elf_path: Some(elf_path),
                    mem,
                    log: combined,
                    summary: format!(
                        "Built {target_lbl} with {compiler_lbl} in {:.1}s",
                        dt as f64 / 1000.0
                    ),
                }
            } else {
                BuildOutcome {
                    ok: false,
                    elapsed_ms: dt,
                    elf_path: None,
                    mem: None,
                    log: if combined.trim().is_empty() {
                        format!("{compiler_lbl} exited with status {}", out.status)
                    } else {
                        combined
                    },
                    summary: format!("{compiler_lbl} compile error"),
                }
            }
        }
        Err(e) => BuildOutcome {
            ok: false,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            elf_path: None,
            mem: None,
            log: format!("Failed to launch {compiler_lbl}: {e}"),
            summary: format!("{compiler_lbl} launch failed"),
        },
    }
}

fn new_compiler_cmd(exe: &Path, extra_bin: &Option<PathBuf>) -> std::process::Command {
    let mut c = std::process::Command::new(exe);
    if let Some(bd) = extra_bin {
        let cur = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![bd.clone()];
        paths.extend(std::env::split_paths(&cur));
        if let Ok(joined) = std::env::join_paths(paths) {
            c.env("PATH", joined);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c
}

/// Compile a C sketch for ANY of the 6 supported Microchip architectures:
/// ARM Cortex-M (`arm-none-eabi-gcc`), AVR (`avr-gcc`), PIC16 (`xc8-cc`),
/// PIC18 (`xc8-cc`), PIC24/dsPIC33 (`xc16-gcc`), and PIC32 MIPS (`xc32-gcc`).
pub fn compile_sketch(
    pp_repo: &Path,
    machine: &str,
    sketch_id: &str,
    code: &str,
) -> BuildOutcome {
    let t0 = Instant::now();
    let Some(bmk) = resolve_board_mk(pp_repo, machine) else {
        return BuildOutcome {
            ok: false,
            elapsed_ms: 0,
            elf_path: None,
            mem: None,
            log: format!(
                "No board.mk found for '{machine}' across ARM/AVR/PIC16/PIC18/PIC24/dsPIC/PIC32M.\n\
                 Use `📂 .elf` to flash a precompiled binary, or pick any green 'C Studio' board from the Board Picker."
            ),
            summary: format!("No board.mk ({machine})"),
        };
    };
    let Some(home) = dirs::home_dir() else {
        return BuildOutcome {
            ok: false,
            elapsed_ms: 0,
            elf_path: None,
            mem: None,
            log: "Could not resolve home directory for .mchp_packs".into(),
            summary: "Missing home dir".into(),
        };
    };
    let Some(dfp) = resolve_installed_dfp(&bmk.dfp_dir) else {
        return BuildOutcome {
            ok: false,
            elapsed_ms: 0,
            elf_path: None,
            mem: None,
            log: format!(
                "Microchip DFP pack not installed locally for {} ({}):\n  Expected: {}",
                bmk.device, bmk.board_dir, bmk.dfp_dir
            ),
            summary: format!("Missing DFP ({})", bmk.device),
        };
    };

    let sketch_dir = home.join(".jac").join("sketches");
    let _ = std::fs::create_dir_all(&sketch_dir);
    let src_path = sketch_dir.join(format!("{sketch_id}.c"));
    let elf_path = sketch_dir.join(format!("{sketch_id}.elf"));
    let _ = std::fs::remove_file(&elf_path);

    if let Err(e) = std::fs::write(&src_path, code) {
        return BuildOutcome {
            ok: false,
            elapsed_ms: 0,
            elf_path: None,
            mem: None,
            log: format!("Failed to save sketch {}: {e}", src_path.display()),
            summary: "Save failed".into(),
        };
    }

    match bmk.arch {
        FirmwareArch::ArmCortexM => {
            let Some((gcc, bin_dir)) = find_arm_gcc() else {
                return BuildOutcome {
                    ok: false,
                    elapsed_ms: 0,
                    elf_path: None,
                    mem: None,
                    log: "arm-none-eabi-gcc not found. Install MSYS2 arm-none-eabi-gcc or set ARM_GCC.".into(),
                    summary: "arm-none-eabi-gcc not found".into(),
                };
            };
            let hello = pp_repo.join("firmware").join("hello");
            let cmsis = find_newest_cmsis_include(&home).unwrap_or_else(|| {
                home.join(".mchp_packs")
                    .join("ARM")
                    .join("CMSIS")
                    .join("6.1.0")
                    .join("CMSIS")
                    .join("Core")
                    .join("Include")
            });

            let query_crt = |name: &str| -> String {
                let mut c = new_compiler_cmd(&gcc, &bin_dir);
                c.args(&bmk.arch_flags).arg(format!("-print-file-name={name}"));
                c.output()
                    .ok()
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                    .unwrap_or_default()
            };
            let crti = query_crt("crti.o");
            let crtn = query_crt("crtn.o");

            let mut cmd = new_compiler_cmd(&gcc, &bin_dir);
            cmd.args(&bmk.arch_flags)
                .args([
                    "-std=gnu11",
                    "-Os",
                    "-g",
                    "-ffunction-sections",
                    "-fdata-sections",
                    "-Wall",
                ])
                .arg(format!("-I{}", hello.join("src").display()))
                .arg(format!("-I{}", hello.join("boards").join(&bmk.board_dir).display()))
                .arg("-isystem")
                .arg(dfp.join("include"))
                .arg("-isystem")
                .arg(&cmsis)
                .arg(format!("-T{}", hello.join("dfp").join(format!("{}_flash.ld", bmk.device)).display()))
                .args([
                    "-nostartfiles",
                    "--specs=nano.specs",
                    "-Wl,--entry=Reset_Handler",
                    "-Wl,--gc-sections",
                    "-Wl,--print-memory-usage",
                    "-Wl,--no-warn-rwx-segments",
                ])
                .args(&bmk.board_ldflags);
            if !crti.is_empty() {
                cmd.arg(&crti);
            }
            cmd.arg(&src_path)
                .arg(hello.join("src").join("console.c"))
                .arg(hello.join("src").join("util.c"))
                .arg(hello.join("boards").join(&bmk.board_dir).join("board.c"))
                .arg(hello.join("dfp").join(format!("startup_{}.c", bmk.device)));
            if !crtn.is_empty() {
                cmd.arg(&crtn);
            }
            cmd.arg("-o").arg(&elf_path);
            finish_compile_cmd(cmd, "arm-none-eabi-gcc", &bmk.board_dir, elf_path, t0)
        }

        FirmwareArch::Avr => {
            let Some((avr_gcc, bin_dir)) = find_avr_gcc() else {
                return BuildOutcome {
                    ok: false,
                    elapsed_ms: 0,
                    elf_path: None,
                    mem: None,
                    log: "avr-gcc not found (expected MPLAB XC8 AVR toolchain under C:\\Program Files\\Microchip\\xc8\\*\\avr\\bin\\avr-gcc.exe).".into(),
                    summary: "avr-gcc not found".into(),
                };
            };
            let fw = pp_repo.join("firmware").join("avr-hello");
            let mut cmd = new_compiler_cmd(&avr_gcc, &bin_dir);
            cmd.arg(format!("-mmcu={}", bmk.device));
            let gcc_dev = dfp.join("gcc").join("dev").join(&bmk.device);
            if gcc_dev.is_dir() {
                cmd.arg("-B").arg(&gcc_dev);
            } else {
                cmd.arg("-B")
                    .arg(dfp.join("xc8").join("avr"))
                    .arg("-B")
                    .arg(dfp.join("xc8").join("avr").join("lib").join("avrxmega3"))
                    .arg("-L")
                    .arg(dfp.join("xc8").join("avr").join("lib").join("avrxmega3"));
            }
            cmd.arg("-isystem")
                .arg(dfp.join("include"))
                .arg(format!("-I{}", fw.display()));
            if !bmk.board_dir.is_empty() {
                cmd.arg(format!("-DPP_KIT_BOARD=\"boards/{}/board.h\"", bmk.board_dir));
            }
            cmd.args([
                "-Os",
                "-g",
                "-std=gnu11",
                "-Wall",
                "-ffunction-sections",
                "-fdata-sections",
                "-Wl,--gc-sections",
                "-Wl,--print-memory-usage",
            ])
            .arg(&src_path)
            .arg(fw.join("console.c"))
            .arg("-o")
            .arg(&elf_path);
            finish_compile_cmd(cmd, "avr-gcc", &bmk.device, elf_path, t0)
        }

        FirmwareArch::Pic16 => {
            let Some((xc8, bin_dir)) = find_xc8_cc() else {
                return BuildOutcome {
                    ok: false,
                    elapsed_ms: 0,
                    elf_path: None,
                    mem: None,
                    log: "xc8-cc not found (expected MPLAB XC8 under C:\\Program Files\\Microchip\\xc8\\*\\bin\\xc8-cc.exe).".into(),
                    summary: "xc8-cc not found".into(),
                };
            };
            let fw = pp_repo.join("firmware").join("pic16-hello");
            let obj_dir = sketch_dir.join(format!("{sketch_id}_xc8_obj"));
            let _ = std::fs::create_dir_all(&obj_dir);
            let mut cmd = new_compiler_cmd(&xc8, &bin_dir);
            cmd.current_dir(&obj_dir)
                .arg(format!("-mcpu={}", bmk.device))
                .arg(format!("-mdfp={}", dfp.join("xc8").to_string_lossy().replace('\\', "/")))
                .args(["-O2", "-std=c99"])
                .arg(format!("-I{}", fw.display()))
                .arg(format!("-I{}", fw.join("boards").join(&bmk.board_dir).display()))
                .arg("-o")
                .arg(&elf_path)
                .arg(&src_path)
                .arg(fw.join("console.c"))
                .arg(fw.join("boards").join(&bmk.board_dir).join("board.c"));
            finish_compile_cmd(cmd, "xc8-cc (PIC16)", &bmk.device, elf_path, t0)
        }

        FirmwareArch::Pic18 => {
            let Some((xc8, bin_dir)) = find_xc8_cc() else {
                return BuildOutcome {
                    ok: false,
                    elapsed_ms: 0,
                    elf_path: None,
                    mem: None,
                    log: "xc8-cc not found (expected MPLAB XC8 under C:\\Program Files\\Microchip\\xc8\\*\\bin\\xc8-cc.exe).".into(),
                    summary: "xc8-cc not found".into(),
                };
            };
            let fw = pp_repo.join("firmware").join("pic18-hello");
            let obj_dir = sketch_dir.join(format!("{sketch_id}_xc8_obj"));
            let _ = std::fs::create_dir_all(&obj_dir);
            let mut cmd = new_compiler_cmd(&xc8, &bin_dir);
            cmd.current_dir(&obj_dir)
                .arg(format!("-mcpu={}", bmk.device))
                .arg(format!("-mdfp={}", dfp.join("xc8").to_string_lossy().replace('\\', "/")))
                .args(["-O1", "-std=c99", "-Wall"])
                .arg(format!("-DPP_BOARD=\"boards/{}/board.h\"", bmk.board_dir))
                .arg(format!("-I{}", fw.display()))
                .arg("-o")
                .arg(&elf_path)
                .arg(&src_path)
                .arg(fw.join("boards").join(&bmk.board_dir).join("config.c"))
                .arg(fw.join("console.c"));
            finish_compile_cmd(cmd, "xc8-cc (PIC18)", &bmk.device, elf_path, t0)
        }

        FirmwareArch::Pic24DsPic => {
            let Some((xc16, bin_dir)) = find_xc16_gcc() else {
                return BuildOutcome {
                    ok: false,
                    elapsed_ms: 0,
                    elf_path: None,
                    mem: None,
                    log: "xc16-gcc not found (expected MPLAB XC16 under C:\\Program Files\\Microchip\\xc16\\*\\bin\\xc16-gcc.exe).".into(),
                    summary: "xc16-gcc not found".into(),
                };
            };
            let fw = pp_repo.join("firmware").join("pic24-hello");
            let mut cmd = new_compiler_cmd(&xc16, &bin_dir);
            cmd.arg(format!("-mcpu={}", bmk.device))
                .arg(format!("-mdfp={}", dfp.join("xc16").to_string_lossy().replace('\\', "/")))
                .args(["-O1", "-g", "-std=gnu99", "-Wall"])
                .arg(format!("-I{}", fw.display()))
                .arg(format!("-I{}", fw.join("boards").join(&bmk.board_dir).display()))
                .arg(format!("-Wl,--script=p{}.gld,--heap=0", bmk.device))
                .arg("-o")
                .arg(&elf_path)
                .arg(&src_path)
                .arg(fw.join("console.c"))
                .arg(fw.join("boards").join(&bmk.board_dir).join("config.c"));
            finish_compile_cmd(cmd, "xc16-gcc", &bmk.device, elf_path, t0)
        }

        FirmwareArch::Pic32Mips => {
            let Some((xc32, bin_dir)) = find_xc32_gcc() else {
                return BuildOutcome {
                    ok: false,
                    elapsed_ms: 0,
                    elf_path: None,
                    mem: None,
                    log: "xc32-gcc not found (expected MPLAB XC32 under C:\\Program Files\\Microchip\\xc32\\*\\bin\\xc32-gcc.exe).".into(),
                    summary: "xc32-gcc not found".into(),
                };
            };
            let fw = pp_repo.join("firmware").join("pic32m-hello");
            let mut cmd = new_compiler_cmd(&xc32, &bin_dir);
            cmd.arg(format!("-mprocessor={}", bmk.device))
                .arg(format!("-mdfp={}", dfp.to_string_lossy().replace('\\', "/")))
                .arg(format!("-I{}", fw.join("boards").join(&bmk.board_dir).display()))
                .arg(format!("-I{}", fw.display()))
                .args([
                    "-O1",
                    "-g",
                    "-std=gnu11",
                    "-Wall",
                    "-ffunction-sections",
                    "-fdata-sections",
                    "-Wl,--gc-sections",
                ])
                .arg("-o")
                .arg(&elf_path)
                .arg(&src_path)
                .arg(fw.join("console.c"))
                .arg(fw.join("boards").join(&bmk.board_dir).join("board.c"));
            finish_compile_cmd(cmd, "xc32-gcc", &bmk.device, elf_path, t0)
        }
    }
}

fn fmt_bytes(b: u64) -> String {
    if b >= 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else {
        format!("{b} B")
    }
}

fn paint_mem_bar(ui: &mut Ui, pal: &JacPalette, label: &str, used: u64, total: u64, pct: f32, col: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).monospace().size(9.5).color(pal.dim));
        let bar_w = 72.0_f32;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 7.0), egui::Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(3), Color32::from_rgb(26, 32, 42));
        let fill_w = (bar_w * (pct / 100.0).clamp(0.02, 1.0)).max(2.0);
        p.rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height())),
            CornerRadius::same(3),
            col,
        );
        ui.label(
            RichText::new(format!("{} / {} ({:.1}%)", fmt_bytes(used), fmt_bytes(total), pct))
                .monospace()
                .size(9.5)
                .color(pal.fg),
        );
    });
}

/// Render the clean, beginner-friendly C Firmware Studio pane inside the Simulator tab!
pub fn paint_firmware_studio(
    ui: &mut Ui,
    rect: Rect,
    pal: &JacPalette,
    board_label: &str,
    state: &mut SimCodeState,
) -> Vec<CodeAction> {
    let mut actions = Vec::new();
    ui.painter().rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(13, 16, 22));

    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(Vec2::new(10.0, 8.0)))
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );

    // 1. Pretty Header Bar: Sketch Picker + Build & Flash + Load ELF + Ask Plato
    child.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;

        ui.menu_button(
            RichText::new(format!("📄 {} ▾", state.sketch_title))
                .strong()
                .size(11.5)
                .color(pal.fg),
            |ui| {
                ui.label(RichText::new("STARTER SKETCHES (C)").size(9.5).strong().color(pal.dim));
                ui.add_space(2.0);
                for tpl in SKETCHES {
                    let is_cur = state.sketch_id == tpl.id;
                    let btn = egui::Button::new(
                        RichText::new(format!("{} — {}", tpl.title, tpl.subtitle))
                            .size(11.0)
                            .color(if is_cur { pal.accent } else { pal.fg }),
                    )
                    .fill(if is_cur { pal.surface } else { Color32::TRANSPARENT });
                    if ui.add(btn).clicked() {
                        state.select_sketch(tpl);
                        ui.close_menu();
                    }
                }
            },
        );

        let flash_lbl = if state.building { "⏳ Building..." } else { "▶ Build & Flash" };
        if ui
            .add_enabled(
                !state.building,
                egui::Button::new(RichText::new(flash_lbl).strong().size(11.5).color(Color32::WHITE))
                    .fill(Color32::from_rgb(38, 152, 92))
                    .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text("Compile C sketch with arm-none-eabi-gcc and hot-flash directly to the live board (Ctrl+Enter)")
            .clicked()
        {
            state.persist();
            actions.push(CodeAction::BuildAndFlash {
                sketch_id: state.sketch_id.clone(),
                code: state.code.clone(),
            });
        }

        if ui
            .add(
                egui::Button::new(RichText::new("📂 .elf").size(11.0).color(pal.fg))
                    .fill(pal.surface)
                    .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text("Load and flash any compiled .elf binary from disk")
            .clicked()
        {
            actions.push(CodeAction::LoadElfFile);
        }

        if ui
            .add(
                egui::Button::new(RichText::new("✨ Ask Plato").size(11.0).color(pal.accent))
                    .fill(pal.surface)
                    .corner_radius(CornerRadius::same(5)),
            )
            .on_hover_text("Send this sketch to Chat so Plato can modify or explain it")
            .clicked()
        {
            actions.push(CodeAction::AskPlato(format!(
                "I'm working on the firmware sketch `{}` for board `{}` in JAC Simulator:\n```c\n{}\n```\nHelp me customize or improve it and tell me what to change.",
                state.sketch_title, board_label, state.code
            )));
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("↗ Tab")
                .on_hover_text("Open this .c file in JAC's full Code Editor tab")
                .clicked()
            {
                if let Some(p) = state.persist() {
                    actions.push(CodeAction::OpenInEditor(p));
                }
            }
        });
    });

    child.add_space(5.0);

    // 2. Easy-to-Understand Quick Helper Chips (click to append snippet cleanly!)
    egui::Frame::NONE
        .fill(Color32::from_rgb(18, 22, 30))
        .stroke(Stroke::new(1.0_f32, pal.border))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(8, 4))
        .show(&mut child, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.label(RichText::new("HELPERS:").monospace().size(9.5).color(pal.dim));
                for (lbl, tip) in [
                    ("LED0_TOGGLE()", "Toggle the on-board LED0"),
                    ("SW0_PRESSED()", "Returns 1 while SW0 is pressed"),
                    ("console_puts(\"hi\\r\\n\")", "Print text to UART VCOM console"),
                    ("delay_ms(250)", "Wait 250 milliseconds"),
                ] {
                    ui.label(
                        RichText::new(lbl)
                            .monospace()
                            .size(9.5)
                            .color(Color32::from_rgb(122, 184, 255)),
                    )
                    .on_hover_text(tip);
                    ui.label(RichText::new("·").size(9.5).color(pal.dim));
                }
                ui.label(RichText::new(format!("Target: {board_label}")).monospace().size(9.5).color(pal.dim));
            });
        });

    child.add_space(6.0);

    // Reserve footer space for Build Result / Flash-RAM Bars / Errors
    let footer_h = match &state.last_build {
        Some(b) if !b.ok => 118.0,
        Some(_) => 70.0,
        None => 26.0,
    };
    let editor_h = (child.available_height() - footer_h - 10.0).max(160.0);

    // Highlight any GCC compiler error lines directly in the gutter + line background
    let error_lines: Vec<usize> = state
        .last_build
        .as_ref()
        .filter(|b| !b.ok)
        .map(|b| extract_gcc_error_lines(&b.log))
        .unwrap_or_default();

    // 3. Unified VS Code-Style Syntax-Highlighted Editor (with Minimap, Find, Color Schemes & Status Bar)
    let eresp = show_code_editor(
        &mut child,
        &mut state.code,
        "c",
        editor_h,
        &error_lines,
        &mut state.editor,
    );
    if eresp.ctrl_save {
        state.persist();
    }
    if eresp.ctrl_enter && !state.building {
        state.persist();
        actions.push(CodeAction::BuildAndFlash {
            sketch_id: state.sketch_id.clone(),
            code: state.code.clone(),
        });
    }

    child.add_space(6.0);

    // 4. Pretty Build Status Footer (Memory Bars on Success, Helpful Fix Button on Error)
    match &state.last_build {
        None => {
            child.horizontal(|ui| {
                ui.label(
                    RichText::new("Ready — edit C code above and click ▶ Build & Flash to run live on the simulated MCU.")
                        .size(10.5)
                        .color(pal.dim),
                );
            });
        }
        Some(res) if res.ok => {
            egui::Frame::NONE
                .fill(Color32::from_rgb(16, 30, 24))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(46, 148, 92)))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(10, 6))
                .show(&mut child, |ui| {
                    ui.set_min_width((ui.available_width() - 4.0).max(120.0));
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("✓ {}", res.summary))
                                .strong()
                                .size(11.0)
                                .color(Color32::from_rgb(92, 232, 142)),
                        );
                    });
                    if let Some(ref mem) = res.mem {
                        ui.add_space(3.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 14.0;
                            paint_mem_bar(
                                ui,
                                pal,
                                "FLASH",
                                mem.flash_used,
                                mem.flash_total,
                                mem.flash_pct,
                                Color32::from_rgb(88, 166, 255),
                            );
                            paint_mem_bar(
                                ui,
                                pal,
                                "RAM",
                                mem.ram_used,
                                mem.ram_total,
                                mem.ram_pct,
                                Color32::from_rgb(167, 139, 250),
                            );
                        });
                    }
                });
        }
        Some(res) => {
            let err_log = res.log.clone();
            let err_sum = res.summary.clone();
            egui::Frame::NONE
                .fill(Color32::from_rgb(36, 18, 22))
                .stroke(Stroke::new(1.0_f32, pal.error))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::symmetric(10, 6))
                .show(&mut child, |ui| {
                    ui.set_min_width((ui.available_width() - 4.0).max(120.0));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("✗ {err_sum}")).strong().size(11.0).color(pal.error));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("✨ Fix with Plato").clicked() {
                                actions.push(CodeAction::AskPlato(format!(
                                    "Fix this C compiler error in my JAC Simulator sketch `{}`:\n```\n{}\n```\nCurrent code:\n```c\n{}\n```",
                                    state.sketch_title, err_log, state.code
                                )));
                            }
                        });
                    });
                    ScrollArea::vertical()
                        .id_salt("sim_build_err_scroll")
                        .max_height(68.0)
                        .show(ui, |ui| {
                            ui.label(RichText::new(&err_log).monospace().size(10.0).color(Color32::from_rgb(255, 178, 186)));
                        });
                });
        }
    }

    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_board_mk_and_memory_usage() {
        let mk = "DEVICE := pic32cm1216mc00048\nDFP_DIR := PIC32CM-MC_DFP/1.4.67/PIC32CM1216MC00048\n";
        let info = parse_board_mk("pic32cm_mc00_cpro", mk).expect("board.mk parsed");
        assert_eq!(info.device, "pic32cm1216mc00048");
        assert_eq!(info.arch_flags, vec!["-mcpu=cortex-m0plus", "-mthumb"]);

        let gcc_out = "Memory region         Used Size  Region Size  %age Used\n\
             rom:        1216 B       128 KB      0.93%\n\
             ram:        1544 B        16 KB      9.42%\n";
        let mem = parse_memory_usage(gcc_out).expect("mem parsed");
        assert_eq!(mem.flash_used, 1216);
        assert_eq!(mem.flash_total, 128 * 1024);
        assert!((mem.ram_pct - 9.42).abs() < 0.01);
    }

    #[test]
    fn all_starter_sketches_non_empty() {
        assert_eq!(SKETCHES.len(), 4);
        for s in SKETCHES {
            assert!(s.code.contains("int main(void)"));
        }
    }

    #[test]
    fn extracts_gcc_error_lines_from_compiler_log() {
        let log = "C:\\Users\\test\\.jac\\sketches\\blinky.c: In function 'main':\n\
                   C:\\Users\\test\\.jac\\sketches\\blinky.c:48:5: error: expected ';' before 'LED0_INIT'\n\
                   C:\\Users\\test\\.jac\\sketches\\blinky.c:63:18: warning: unused variable 'x'\n\
                   C:\\Users\\test\\.jac\\sketches\\blinky.c:12:1: fatal error: missing.h: No such file\n\
                   C:\\Users\\test\\.jac\\sketches\\blinky.c:48:9: error: duplicate line error\n";
        assert_eq!(extract_gcc_error_lines(log), vec![12, 48]);
    }

    #[test]
    fn short_board_name_strips_part_code_and_carrier_suffix() {
        assert_eq!(
            short_board_name("PIC32CM MC00 Curiosity Pro (EV15N46A)"),
            "PIC32CM MC00 Curiosity Pro"
        );
        assert_eq!(
            short_board_name("AVR64EA48 Curiosity Nano (EV66E56A) on a Curiosity Nano Base (AC164162)"),
            "AVR64EA48 Curiosity Nano"
        );
    }

    #[test]
    fn resolve_board_mk_maps_all_microchip_architectures_and_rejects_unknown() {
        let tmp = std::env::temp_dir().join("jac_test_bmk_multi");
        let _ = std::fs::remove_dir_all(&tmp);
        let sam_dir = tmp.join("firmware").join("hello").join("boards").join("sam_d21_xpro");
        let avr_dir = tmp.join("firmware").join("avr-hello").join("boards").join("avr128db48_cnano");
        let pic16_dir = tmp.join("firmware").join("pic16-hello").join("boards").join("pic16f18446_cnano");
        let pic18_dir = tmp.join("firmware").join("pic18-hello").join("boards").join("pic18f57q43_cnano");
        let pic24_dir = tmp.join("firmware").join("pic24-hello").join("boards").join("dm240016");
        let pic32m_dir = tmp.join("firmware").join("pic32m-hello").join("boards").join("pic32mx470_curiosity");
        for d in [&sam_dir, &avr_dir, &pic16_dir, &pic18_dir, &pic24_dir, &pic32m_dir] {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(sam_dir.join("board.mk"), "DEVICE := samd21j18a\nDFP_DIR := SAMD21_DFP/3.8.270/samd21a\n");
        let _ = std::fs::write(avr_dir.join("board.mk"), "DEVICE := avr128db48\nDFP_DIR := AVR-Dx_DFP/2.8.343\n");
        let _ = std::fs::write(pic16_dir.join("board.mk"), "DEVICE := 16F18446\nDFP_DIR := PIC16F1xxxx_DFP/1.32.471\n");
        let _ = std::fs::write(pic18_dir.join("board.mk"), "DEVICE := 18F57Q43\nDFP_DIR := PIC18F-Q_DFP/1.31.492\n");
        let _ = std::fs::write(pic24_dir.join("board.mk"), "DEVICE := 24FJ256GA705\nDFP_DIR := PIC24F-GA-GB_DFP/1.11.479\n");
        let _ = std::fs::write(pic32m_dir.join("board.mk"), "DEVICE := 32MX470F512H\nDFP_DIR := PIC32MX_DFP/1.7.380\n");

        assert_eq!(resolve_board_mk(&tmp, "samd21-xpro").unwrap().arch, FirmwareArch::ArmCortexM);
        assert_eq!(resolve_board_mk(&tmp, "avr128db48-cnano").unwrap().arch, FirmwareArch::Avr);
        assert_eq!(resolve_board_mk(&tmp, "pic16f18446-cnano").unwrap().arch, FirmwareArch::Pic16);
        assert_eq!(resolve_board_mk(&tmp, "pic18f57q43-cnano").unwrap().arch, FirmwareArch::Pic18);
        assert_eq!(resolve_board_mk(&tmp, "dm240016").unwrap().arch, FirmwareArch::Pic24DsPic);
        assert_eq!(resolve_board_mk(&tmp, "pic32mx470-curiosity").unwrap().arch, FirmwareArch::Pic32Mips);
        assert!(resolve_board_mk(&tmp, "totally_unknown_board").is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn compiles_real_avr_and_pic16_sketches_if_compilers_installed() {
        let repo = Path::new(r"E:\pp-wt\jac-renode");
        if !repo.join("firmware").is_dir() {
            return;
        }
        if find_avr_gcc().is_some() {
            let bmk = resolve_board_mk(repo, "avr128db48_cnano").expect("avr128db48 board.mk");
            let (_, _, code) = load_arch_starter_sketch(repo, &bmk).expect("avr blinky.c");
            let res = compile_sketch(repo, "avr128db48_cnano", "test_avr128db48_blinky", &code);
            assert!(res.ok, "AVR compile failed: {}", res.log);
        }
        if find_xc8_cc().is_some() {
            let bmk = resolve_board_mk(repo, "pic16f18446_cnano").expect("pic16f18446 board.mk");
            let (_, _, code) = load_arch_starter_sketch(repo, &bmk).expect("pic16 blinky.c");
            let res = compile_sketch(repo, "pic16f18446_cnano", "test_pic16f18446_blinky", &code);
            assert!(res.ok, "PIC16 XC8 compile failed: {}", res.log);
        }
        if find_xc16_gcc().is_some() {
            let bmk = resolve_board_mk(repo, "dm240016").expect("dm240016 board.mk");
            let (_, _, code) = load_arch_starter_sketch(repo, &bmk).expect("pic24 blinky.c");
            let res = compile_sketch(repo, "dm240016", "test_pic24_blinky", &code);
            assert!(res.ok, "PIC24 XC16 compile failed: {}", res.log);
        }
        if find_xc32_gcc().is_some() {
            let bmk = resolve_board_mk(repo, "pic32mx470_curiosity").expect("pic32mx470 board.mk");
            let (_, _, code) = load_arch_starter_sketch(repo, &bmk).expect("pic32m blinky.c");
            let res = compile_sketch(repo, "pic32mx470_curiosity", "test_pic32m_blinky", &code);
            assert!(res.ok, "PIC32M XC32 compile failed: {}", res.log);
        }
    }

    #[test]
    fn classifies_new_renode_board_families_and_click_groups() {
        assert_eq!(classify_board_family("chip-pic32cm1216mc00048-tqfp48", "arm_m0p", "pic32cm1216mc00048", "pic32cm1216mc00048-chip", "PIC32CM1216MC00048 · TQFP48"), "Bare Chip");
        assert_eq!(classify_board_family("dm164150", "pic18", "pic18f57q43", "pic18f57q43-cnano", "PIC18F57Q43 Curiosity Nano"), "PIC16 / 18");
        assert_eq!(classify_board_family("dm240004", "pic24", "pic24fj128ga204", "pic24f-curiosity", "PIC24F Curiosity"), "PIC24 / dsPIC");
        assert_eq!(classify_board_family("ac164164", "dspic33a", "dspic33ak128mc106", "", "dsPIC33A EVB"), "PIC24 / dsPIC");
        assert_eq!(classify_board_family("dm320103", "mips", "pic32mx470f512h", "pic32mx470-curiosity", "PIC32MX470 Curiosity"), "PIC32 MIPS");
        assert_eq!(classify_board_family("ev29j11a", "mpu", "sam9x75", "sam9x75-cpro", "SAM9X75 Curiosity Pro"), "Linux MPU");
        assert_eq!(classify_board_family("ac164160", "avr8x", "atmega4808", "", "AVR-IoT WG"), "AVR");
        assert_eq!(classify_board_family("mpfs-disco", "riscv", "mpfs095t", "", "PolarFire SoC Discovery"), "RISC-V");
        assert_eq!(parse_fidelity_level(Some(&serde_json::json!("medium"))), "medium");
        assert_eq!(parse_fidelity_level(Some(&serde_json::json!({"level": "atdf", "checked": "ok"}))), "atdf");
        assert_eq!(classify_click_group("oledc", "display", "OLED C Click"), "Displays");
        assert_eq!(classify_click_group("thermo8", "sensor", "Thermo 8 Click"), "Sensors");
        assert_eq!(classify_click_group("rotaryr", "input", "Rotary R Click"), "Inputs");
    }
}
