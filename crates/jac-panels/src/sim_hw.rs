//! Real-hardware USB board bridge for JAC's Simulator & Firmware Code Studio.
//!
//! Auto-detects plugged-in Microchip Curiosity Pro (EDBG), Curiosity Nano (nEDBG +
//! mass-storage `KIT-INFO.TXT` drive), Xplained Mini (mEDBG), and USB CDC COM ports;
//! safely converts `.elf` -> `.hex` and programs real silicon via Curiosity Nano
//! drag-and-drop or MPLAB `ipecmd.exe` (`-MP -OL`, main flash only); and streams
//! live bidirectional UART (`115200 8N1`, DTR asserted) into JAC's console.

use crate::sim_code::{find_arm_gcc, find_avr_gcc, find_xc16_gcc, find_xc32_gcc};
use crossbeam_channel::{unbounded, Receiver, Sender};
use jac_core::job::ProcessJob;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashTarget {
    Sim,
    Usb,
    Both,
}

#[derive(Debug, Clone)]
pub struct DetectedPort {
    pub port: String,        // e.g. "COM5"
    pub kind: String,        // "EDBG", "nEDBG", "mEDBG", "Microchip", "USB-UART"
    pub serial: String,      // USB serial number
    pub description: String, // OS description
    pub is_debugger: bool,
}

#[derive(Debug, Clone)]
pub struct DetectedNanoDrive {
    pub drive: PathBuf, // e.g. "E:\"
    pub kit_name: String,
    pub device: String,
    pub serial: String,
}

#[derive(Debug, Clone, Default)]
pub struct HardwareInventory {
    pub ports: Vec<DetectedPort>,
    pub nano_drives: Vec<DetectedNanoDrive>,
    pub ipecmd_path: Option<PathBuf>,
    pub objcopy_path: Option<PathBuf>,
    pub scanned: bool,
}

impl HardwareInventory {
    /// True if at least one Microchip debugger (EDBG/nEDBG/mEDBG) or Curiosity Nano drive is plugged in.
    pub fn has_board(&self) -> bool {
        !self.nano_drives.is_empty() || self.ports.iter().any(|p| p.is_debugger)
    }

    pub fn primary_label(&self) -> String {
        if let Some(d) = self.nano_drives.first() {
            let com = self
                .ports
                .iter()
                .find(|p| !d.serial.is_empty() && p.serial.eq_ignore_ascii_case(&d.serial))
                .or_else(|| self.ports.iter().find(|p| p.is_debugger))
                .map(|p| format!(" · {}", p.port))
                .unwrap_or_default();
            return format!("{}{}", d.device, com);
        }
        if let Some(p) = self.ports.iter().find(|p| p.is_debugger) {
            return format!("{} ({})", p.kind, p.port);
        }
        "No board".into()
    }

    pub fn preferred_port(&self) -> Option<String> {
        if let Some(d) = self.nano_drives.first() {
            if let Some(p) = self
                .ports
                .iter()
                .find(|p| !d.serial.is_empty() && p.serial.eq_ignore_ascii_case(&d.serial))
            {
                return Some(p.port.clone());
            }
        }
        self.ports
            .iter()
            .find(|p| p.is_debugger)
            .or_else(|| self.ports.first())
            .map(|p| p.port.clone())
    }
}

/// Locate MPLAB X `ipecmd.exe` (newest installed version under `C:\Program Files\Microchip\MPLABX`).
pub fn find_ipecmd() -> Option<PathBuf> {
    if let Ok(env_p) = std::env::var("MPLAB_IPECMD") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Some(p);
        }
    }
    #[cfg(windows)]
    {
        let root = PathBuf::from(r"C:\Program Files\Microchip\MPLABX");
        if let Ok(rd) = std::fs::read_dir(&root) {
            let mut dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            dirs.reverse(); // Prefer newest v6.xx
            for d in dirs {
                let cand = d.join("mplab_platform").join("mplab_ipe").join("ipecmd.exe");
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// Locate `arm-none-eabi-objcopy` next to `arm-none-eabi-gcc`.
pub fn find_arm_objcopy() -> Option<(PathBuf, Option<PathBuf>)> {
    let (gcc, bin_dir) = find_arm_gcc()?;
    let exe = if cfg!(windows) {
        "arm-none-eabi-objcopy.exe"
    } else {
        "arm-none-eabi-objcopy"
    };
    let cand = gcc.parent()?.join(exe);
    cand.is_file().then_some((cand, bin_dir))
}

/// Convert `pic32cm1216mc00048` -> `32CM1216MC00048` (MPLAB IPECMD `-P` part format).
pub fn ipecmd_part_name(device: &str) -> String {
    let upper = device.trim().to_ascii_uppercase();
    if let Some(rest) = upper.strip_prefix("PIC") {
        rest.to_string()
    } else {
        upper
    }
}

/// Parse a Curiosity Nano `KIT-INFO.TXT` file (`Key: value` lines).
pub fn parse_kit_info(text: &str) -> (String, String, String) {
    let mut kit = String::new();
    let mut dev = String::new();
    let mut ser = String::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim() {
                "Kit name" => kit = v.trim().to_string(),
                "Device" => dev = v.trim().to_string(),
                "Kit USB serial number" => ser = v.trim().to_string(),
                _ => {}
            }
        }
    }
    (kit, dev, ser)
}

#[cfg(windows)]
fn is_removable_drive(root: &str) -> bool {
    const DRIVE_REMOVABLE: u32 = 2;
    extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }
    let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 root path (e.g. "E:\\").
    unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_REMOVABLE }
}

/// Scan mounted Curiosity Nano USB mass-storage drives (`<D>:\KIT-INFO.TXT`).
pub fn scan_nano_drives() -> Vec<DetectedNanoDrive> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        for letter in 'D'..='Z' {
            let root_str = format!("{letter}:\\");
            if !is_removable_drive(&root_str) {
                continue;
            }
            let root = PathBuf::from(&root_str);
            let kit_file = root.join("KIT-INFO.TXT");
            if kit_file.is_file() {
                if let Ok(txt) = std::fs::read_to_string(&kit_file) {
                    let (kit_name, device, serial) = parse_kit_info(&txt);
                    if !device.is_empty() {
                        out.push(DetectedNanoDrive {
                            drive: root,
                            kit_name,
                            device,
                            serial,
                        });
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let user = std::env::var("USER").unwrap_or_default();
        let mut bases = vec![PathBuf::from("/media"), PathBuf::from("/run/media")];
        if !user.is_empty() {
            bases.push(PathBuf::from("/run/media").join(&user));
            bases.push(PathBuf::from("/media").join(&user));
        }
        for base in bases {
            let Ok(rd) = std::fs::read_dir(&base) else { continue };
            for ent in rd.flatten() {
                let root = ent.path();
                let kit_file = root.join("KIT-INFO.TXT");
                if kit_file.is_file() {
                    if let Ok(txt) = std::fs::read_to_string(&kit_file) {
                        let (kit_name, device, serial) = parse_kit_info(&txt);
                        if !device.is_empty() && !out.iter().any(|d: &DetectedNanoDrive| d.drive == root) {
                            out.push(DetectedNanoDrive {
                                drive: root,
                                kit_name,
                                device,
                                serial,
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

fn find_py312() -> String {
    #[cfg(windows)]
    {
        if let Some(home) = dirs::home_dir() {
            for ver in ["Python312", "Python313", "Python311"] {
                let p = home
                    .join("AppData")
                    .join("Local")
                    .join("Programs")
                    .join("Python")
                    .join(ver)
                    .join("python.exe");
                if p.is_file() {
                    return p.to_string_lossy().into_owned();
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

/// Scan serial/USB COM ports via `pyserial` (already installed in Python 3.12).
pub fn scan_serial_ports() -> Vec<DetectedPort> {
    let script = r#"
import json
try:
    from serial.tools import list_ports
except Exception:
    print("[]"); raise SystemExit(0)
DBG = {(0x03EB, 0x2111): "EDBG", (0x03EB, 0x2145): "mEDBG", (0x03EB, 0x2175): "nEDBG"}
out = []
for p in sorted(list_ports.comports(), key=lambda x: x.device):
    vid, pid = p.vid, p.pid
    if (vid, pid) in DBG:
        kind, is_dbg = DBG[(vid, pid)], True
    elif vid == 0x04D8:
        kind, is_dbg = "Microchip", True
    elif vid is not None:
        kind, is_dbg = "USB-UART", False
    else:
        continue
    out.append({
        "port": p.device,
        "kind": kind,
        "serial": p.serial_number or "",
        "description": p.description or p.device,
        "is_debugger": is_dbg,
    })
print(json.dumps(out))
"#;
    let mut cmd = Command::new(find_py312());
    cmd.args(["-c", script])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let Ok(output) = cmd.output() else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(arr) = val.as_array() {
        for item in arr {
            out.push(DetectedPort {
                port: item.get("port").and_then(|x| x.as_str()).unwrap_or("").into(),
                kind: item.get("kind").and_then(|x| x.as_str()).unwrap_or("USB").into(),
                serial: item.get("serial").and_then(|x| x.as_str()).unwrap_or("").into(),
                description: item.get("description").and_then(|x| x.as_str()).unwrap_or("").into(),
                is_debugger: item.get("is_debugger").and_then(|x| x.as_bool()).unwrap_or(false),
            });
        }
    }
    out
}

/// Perform a complete USB hardware + programmer scan (safe to run on a background thread).
pub fn scan_hardware() -> HardwareInventory {
    HardwareInventory {
        ports: scan_serial_ports(),
        nano_drives: scan_nano_drives(),
        ipecmd_path: find_ipecmd(),
        objcopy_path: find_arm_objcopy().map(|(p, _)| p),
        scanned: true,
    }
}

fn find_sibling_tool(gcc_and_bin: Option<(PathBuf, Option<PathBuf>)>, stem: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    let (gcc, bin_dir) = gcc_and_bin?;
    let exe = if cfg!(windows) {
        format!("{stem}.exe")
    } else {
        stem.to_string()
    };
    let cand = gcc.parent()?.join(exe);
    cand.is_file().then_some((cand, bin_dir))
}

/// Pick architecture-appropriate objcopy / bin2hex for `device` (ARM, AVR, PIC24/dsPIC, PIC32 MIPS).
fn find_objcopy_for_device(device: &str) -> Option<(PathBuf, Option<PathBuf>, bool)> {
    let d = device.trim().to_ascii_lowercase();
    if d.starts_with("avr") || d.starts_with("atmega") || d.starts_with("attiny") || d.starts_with("atxmega") {
        if let Some((p, b)) = find_sibling_tool(find_avr_gcc(), "avr-objcopy") {
            return Some((p, b, false));
        }
    } else if d.starts_with("pic32mx")
        || d.starts_with("pic32mz")
        || d.starts_with("pic32mk")
        || d.starts_with("pic32mm")
    {
        if let Some((p, b)) = find_sibling_tool(find_xc32_gcc(), "xc32-objcopy") {
            return Some((p, b, false));
        }
    } else if d.starts_with("pic24") || d.starts_with("dspic") {
        if let Some((p, b)) = find_sibling_tool(find_xc16_gcc(), "xc16-bin2hex") {
            return Some((p, b, true));
        }
        if let Some((p, b)) = find_sibling_tool(find_xc16_gcc(), "xc16-objcopy") {
            return Some((p, b, false));
        }
    }
    find_arm_objcopy().map(|(p, b)| (p, b, false))
}

/// Convert an `.elf` binary to Intel `.hex` using `arm-none-eabi-objcopy`.
pub fn elf_to_hex(elf_path: &Path) -> Result<PathBuf, String> {
    elf_to_hex_for_device(elf_path, "")
}

/// Convert a compiled firmware artifact (`.hex` or `.elf`) to Intel `.hex` using the
/// architecture-appropriate objcopy/bin2hex tool, or pass `.hex` directly.
pub fn elf_to_hex_for_device(elf_path: &Path, device: &str) -> Result<PathBuf, String> {
    if elf_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("hex"))
    {
        return Ok(elf_path.to_path_buf());
    }

    let hex_path = elf_path.with_extension("hex");
    let d = device.trim().to_ascii_lowercase();
    // XC8 (PIC16/PIC18) emits a sibling `.hex` next to `.elf` directly during compilation.
    if (d.starts_with("pic16") || d.starts_with("pic18") || d.starts_with("pic12") || d.starts_with("pic10"))
        && hex_path.is_file()
    {
        return Ok(hex_path);
    }

    let Some((tool, bin_dir, is_bin2hex)) = find_objcopy_for_device(device) else {
        if hex_path.is_file() {
            return Ok(hex_path);
        }
        return Err(format!(
            "No objcopy/bin2hex found for device '{}' (and no sibling .hex present)",
            if device.is_empty() { "ARM" } else { device }
        ));
    };
    let mut cmd = Command::new(&tool);
    if let Some(bd) = bin_dir {
        let cur = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![bd];
        paths.extend(std::env::split_paths(&cur));
        if let Ok(joined) = std::env::join_paths(paths) {
            cmd.env("PATH", joined);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    if is_bin2hex {
        cmd.arg(elf_path);
    } else {
        cmd.args(["-O", "ihex"]).arg(elf_path).arg(&hex_path);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("Failed to run {}: {e}", tool.display()))?;
    if !out.status.success() || !hex_path.is_file() {
        if hex_path.is_file() {
            return Ok(hex_path);
        }
        return Err(format!(
            "{} failed: {}",
            tool.file_name().and_then(|s| s.to_str()).unwrap_or("objcopy"),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(hex_path)
}

/// Safely flash a compiled `.elf` or `.hex` onto a real plugged-in Microchip board.
///
/// Prefers Curiosity Nano drag-and-drop (`KIT-INFO.TXT` drive) when mounted, otherwise
/// invokes MPLAB `ipecmd.exe -P<part> -TP<tool> -F<hex> -MP -OL` (main flash ONLY,
/// never touches configuration/calibration user row, releases reset automatically).
pub fn flash_elf_to_hardware(
    elf_path: &Path,
    device: &str,
    inv: &HardwareInventory,
) -> Result<String, String> {
    let hex_path = elf_to_hex_for_device(elf_path, device)?;

    // Path A: Curiosity Nano drag-and-drop programming (1-2s, zero programmer config)
    if let Some(nano) = inv.nano_drives.first() {
        let fname = hex_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("firmware.hex");
        let dest = nano.drive.join(fname);
        std::fs::copy(&hex_path, &dest)
            .map_err(|e| format!("Failed to copy {} to {}: {e}", fname, dest.display()))?;
        return Ok(format!(
            "Flashed {} to real {} ({})",
            fname,
            nano.device,
            nano.drive.display()
        ));
    }

    // Path B: MPLAB IPECMD (Curiosity Pro EDBG / nEDBG / PKOB4 / PICkit)
    let Some(ref ipecmd) = inv.ipecmd_path else {
        return Err(
            "No Curiosity Nano drive mounted and MPLAB ipecmd.exe not found. Plug in a board or install MPLAB X IPE.".into(),
        );
    };
    let tool = if inv.ports.iter().any(|p| p.kind == "nEDBG") {
        "NEDBG"
    } else if inv.ports.iter().any(|p| p.kind == "mEDBG") {
        "MEDBG"
    } else {
        "EDBG"
    };
    let part = ipecmd_part_name(device);
    let mut cmd = Command::new(ipecmd);
    cmd.args([
        format!("-P{part}"),
        format!("-TP{tool}"),
        format!("-F{}", hex_path.display()),
        "-MP".into(), // Program main flash only (never overwrite user row / calibration!)
        "-OL".into(), // Release from reset when done
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("Failed to launch ipecmd.exe: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() && !stdout.to_ascii_lowercase().contains("programming failed") {
        Ok(format!("Flashed real {part} via {tool} (IPECMD)"))
    } else {
        Err(format!(
            "IPECMD ({tool} / {part}) failed:\n{}\n{}",
            stderr.trim(),
            stdout.trim()
        ))
    }
}

/// Live bidirectional USB serial UART reader/writer (`115200 8N1`, DTR asserted for EDBG/nEDBG).
/// Runs inside a dedicated `ProcessJob` so switching back to Sim or closing JAC always closes the COM port cleanly.
pub struct HwSerialBridge {
    pub port_name: String,
    _job: Option<ProcessJob>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    pub rx: Receiver<String>,
}

impl HwSerialBridge {
    pub fn open(port_name: &str, baud: u32, egui_ctx: egui::Context) -> Result<Self, String> {
        let script = r#"
import sys, threading, serial
port, baud = sys.argv[1], int(sys.argv[2])
ser = serial.Serial(port, baud, timeout=0.1)
ser.dtr = True
ser.rts = False

def writer():
    for line in sys.stdin.buffer:
        try:
            ser.write(line)
            ser.flush()
        except Exception:
            break

threading.Thread(target=writer, daemon=True).start()
while True:
    try:
        chunk = ser.read(256)
        if chunk:
            sys.stdout.buffer.write(chunk)
            sys.stdout.buffer.flush()
    except Exception:
        break
"#;
        let mut cmd = Command::new(find_py312());
        cmd.args(["-u", "-c", script, port_name, &baud.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to open COM bridge on {port_name}: {e}"))?;
        let job = ProcessJob::new();
        if let Some(ref j) = job {
            j.assign_pid(child.id());
        }
        let stdin = Arc::new(Mutex::new(child.stdin.take()));
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Missing serial bridge stdout".to_string())?;
        let (tx, rx): (Sender<String>, Receiver<String>) = unbounded();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            while let Ok(n) = reader.read_line(&mut line) {
                if n == 0 {
                    break;
                }
                let _ = tx.send(line.clone());
                line.clear();
                egui_ctx.request_repaint();
            }
        });
        Ok(Self {
            port_name: port_name.to_string(),
            _job: job,
            stdin,
            rx,
        })
    }

    pub fn send(&self, data: &str) {
        if let Ok(mut guard) = self.stdin.lock() {
            if let Some(ref mut sin) = *guard {
                let _ = sin.write_all(data.as_bytes());
                let _ = sin.flush();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kit_info_and_ipecmd_part_name() {
        let sample = "Kit name:              AVR64EA48 Curiosity Nano\n\
                      Device:                AVR64EA48\n\
                      Kit USB serial number: MCHP3354021800001234\n";
        let (kit, dev, ser) = parse_kit_info(sample);
        assert_eq!(kit, "AVR64EA48 Curiosity Nano");
        assert_eq!(dev, "AVR64EA48");
        assert_eq!(ser, "MCHP3354021800001234");
        assert_eq!(ipecmd_part_name("pic32cm1216mc00048"), "32CM1216MC00048");
        assert_eq!(ipecmd_part_name("ATSAMD21J18A"), "ATSAMD21J18A");
    }

    #[test]
    fn inventory_prefers_debugger_port_over_generic_usb() {
        let inv = HardwareInventory {
            ports: vec![
                DetectedPort {
                    port: "COM3".into(),
                    kind: "USB-UART".into(),
                    serial: "111".into(),
                    description: "FTDI".into(),
                    is_debugger: false,
                },
                DetectedPort {
                    port: "COM5".into(),
                    kind: "EDBG".into(),
                    serial: "ATML123".into(),
                    description: "EDBG Virtual COM Port".into(),
                    is_debugger: true,
                },
            ],
            nano_drives: Vec::new(),
            ipecmd_path: None,
            objcopy_path: None,
            scanned: true,
        };
        assert!(inv.has_board());
        assert_eq!(inv.preferred_port().as_deref(), Some("COM5"));
        assert_eq!(inv.primary_label(), "EDBG (COM5)");
    }
}
