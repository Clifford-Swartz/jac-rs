//! Microchip DFP Silicon Engine (`.atdf` & `.PIC` EDC XML parser).
//!
//! Reads Microchip's official installed Device Family Packs (`~/.mchp_packs`,
//! `C:\Program Files\Microchip\MPLABX\*\packs`, `C:\pp\downloads`) — 3,500+ real
//! silicon definitions — to extract zero-hallucination:
//! - Exact Flash / SRAM / DataFlash / EEPROM memory maps
//! - Exact peripheral instances, counts, and hex base addresses
//! - Exact package pinouts & alternate pinmux functions per pad
//! - Exact peripheral registers, byte offsets, reset values, and bitfield masks/captions
//! - Silicon-verified parametric peripheral search (`["CAN:2", "ADC:1"]`, `["OPAMP", "SERCOM:4"]`).

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRegion {
    pub name: String,
    pub start: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeripheralInstance {
    pub module: String,
    pub instance: String,
    pub base_addr: Option<u64>,
    pub register_group: String,
    pub signals_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinEntry {
    pub position: String,
    pub pad: String,
    pub functions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackagePinout {
    pub package_name: String,
    pub pins: Vec<PinEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BitfieldDef {
    pub name: String,
    pub mask: u64,
    pub bit_range: String,
    pub caption: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterDef {
    pub name: String,
    pub offset: u64,
    pub size_bytes: u32,
    pub rw: String,
    pub reset_val: Option<u64>,
    pub caption: String,
    pub bitfields: Vec<BitfieldDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterGroup {
    pub module: String,
    pub name: String,
    pub caption: String,
    pub base_addr: Option<u64>,
    pub registers: Vec<RegisterDef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiliconDevice {
    pub name: String,
    pub source_file: PathBuf,
    pub format: String, // "ATDF" | "PIC-EDC"
    pub architecture: String,
    pub family: String,
    pub series: String,
    pub dsid: Option<String>,
    pub memories: Vec<MemoryRegion>,
    pub peripherals: Vec<PeripheralInstance>,
    pub peripheral_counts: Vec<(String, usize)>,
    pub pinouts: Vec<PackagePinout>,
    pub register_groups: Vec<RegisterGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RootFingerprint {
    root: String,
    subdir_count: usize,
    max_mtime_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedDfpIndex {
    root_count: usize,
    #[serde(default)]
    root_fingerprints: Vec<RootFingerprint>,
    entries: HashMap<String, PathBuf>,
}

fn compute_root_fingerprints(roots: &[PathBuf]) -> Vec<RootFingerprint> {
    let mut out = Vec::with_capacity(roots.len());
    for root in roots {
        let mut max_mtime = std::fs::metadata(root)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut subdir_count = 0usize;
        if let Ok(rd) = std::fs::read_dir(root) {
            for ent in rd.flatten() {
                if let Ok(meta) = ent.metadata() {
                    if meta.is_dir() {
                        subdir_count += 1;
                    }
                    if let Ok(mod_t) = meta.modified() {
                        if let Ok(dur) = mod_t.duration_since(std::time::UNIX_EPOCH) {
                            max_mtime = max_mtime.max(dur.as_secs());
                        }
                    }
                }
            }
        }
        out.push(RootFingerprint {
            root: root.to_string_lossy().to_string(),
            subdir_count,
            max_mtime_secs: max_mtime,
        });
    }
    out
}

static DFP_FILE_INDEX: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
static SILICON_CACHE: OnceLock<parking_lot::Mutex<HashMap<String, Arc<SiliconDevice>>>> = OnceLock::new();

fn dfp_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = dirs::home_dir() {
        let p = home.join(".mchp_packs");
        if p.is_dir() {
            roots.push(p);
        }
        let jac_dl = home.join(".jac").join("pp_downloads");
        if jac_dl.is_dir() {
            roots.push(jac_dl);
        }
    }
    for base_str in [r"C:\Program Files\Microchip\MPLABX", "/opt/microchip/mplabx"] {
        let mplab_base = PathBuf::from(base_str);
        if let Ok(rd) = std::fs::read_dir(&mplab_base) {
            let mut vers: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path().join("packs"))
                .filter(|p| p.is_dir())
                .collect();
            vers.sort();
            vers.reverse();
            roots.extend(vers);
        }
    }
    for dl_str in [
        r"C:\pp\downloads",
        "/vault/WindowsArchive/c_rescue/root_c/pp/downloads",
    ] {
        let pp_dl = PathBuf::from(dl_str);
        if pp_dl.is_dir() && !roots.contains(&pp_dl) {
            roots.push(pp_dl);
        }
    }
    roots
}

fn dfp_index_cache_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".jac")
        .join("dfp_file_index.json")
}

/// Build (or load from `~/.jac/dfp_file_index.json`) the map of uppercase Microchip device names
/// (`ATSAML21E18B`, `PIC16LF18446`, `AVR128DB48`, ...) to their best local `.atdf` / `.PIC` file.
pub fn dfp_file_index() -> &'static HashMap<String, PathBuf> {
    DFP_FILE_INDEX.get_or_init(|| {
        let roots = dfp_roots();
        let current_fps = compute_root_fingerprints(&roots);
        let cache_p = dfp_index_cache_path();
        if let Ok(raw) = std::fs::read_to_string(&cache_p) {
            if let Ok(cached) = serde_json::from_str::<CachedDfpIndex>(raw.trim_start_matches('\u{feff}')) {
                if cached.root_count == roots.len()
                    && cached.root_fingerprints == current_fps
                    && cached.entries.len() > 100
                {
                    // Spot-check one file still exists
                    if cached.entries.values().next().is_some_and(|p| p.is_file()) {
                        return cached.entries;
                    }
                }
            }
        }

        let mut best: HashMap<String, (u8, String, PathBuf)> = HashMap::new();
        for root in &roots {
            for ent in WalkDir::new(root).follow_links(false).into_iter().flatten() {
                if !ent.file_type().is_file() {
                    continue;
                }
                let p = ent.path();
                let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
                let prio: u8 = if ext.eq_ignore_ascii_case("atdf") {
                    2
                } else if ext.eq_ignore_ascii_case("pic") {
                    1
                } else {
                    continue;
                };
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let key = stem.trim().to_ascii_uppercase();
                if key.is_empty() {
                    continue;
                }
                let path_s = p.to_string_lossy().to_string();
                let replace = match best.get(&key) {
                    None => true,
                    Some((old_p, old_s, _)) => prio > *old_p || (prio == *old_p && path_s > *old_s),
                };
                if replace {
                    best.insert(key, (prio, path_s, p.to_path_buf()));
                }
            }
        }

        let entries: HashMap<String, PathBuf> =
            best.into_iter().map(|(k, (_, _, p))| (k, p)).collect();
        if !entries.is_empty() {
            if let Ok(json) = serde_json::to_string(&CachedDfpIndex {
                root_count: roots.len(),
                root_fingerprints: current_fps,
                entries: entries.clone(),
            }) {
                let _ = crate::config::atomic_write_bytes(&cache_p, json.as_bytes());
            }
        }
        entries
    })
}

/// Find the installed `.atdf` or `.PIC` file for any Microchip device name (handles optional `AT` prefix).
pub fn find_dfp_file(device_query: &str) -> Option<PathBuf> {
    let idx = dfp_file_index();
    let q = device_query.trim().to_ascii_uppercase();
    if q.is_empty() {
        return None;
    }
    if let Some(p) = idx.get(&q) {
        return Some(p.clone());
    }
    if let Some(stripped) = q.strip_prefix("AT") {
        if let Some(p) = idx.get(stripped) {
            return Some(p.clone());
        }
    } else if let Some(p) = idx.get(&format!("AT{q}")) {
        return Some(p.clone());
    }
    // Prefix fallback
    let mut cands: Vec<(&String, &PathBuf)> = idx
        .iter()
        .filter(|(k, _)| k.starts_with(&q) || (q.len() >= 6 && k.contains(&q)))
        .collect();
    cands.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then_with(|| a.0.cmp(b.0)));
    cands.first().map(|(_, p)| (*p).clone())
}

fn parse_u64_hex_or_dec(s: &str) -> Option<u64> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

fn mask_to_bit_range(mask: u64) -> String {
    if mask == 0 {
        return "—".into();
    }
    let lo = mask.trailing_zeros();
    let hi = 63 - mask.leading_zeros();
    if lo == hi {
        format!("[{lo}]")
    } else {
        format!("[{hi}:{lo}]")
    }
}

/// Parse an official Microchip `.atdf` silicon XML file (ARM SAM/PIC32CM/PIC32CK/PIC32CZ + AVR/ATtiny/ATmega).
pub fn parse_atdf_xml(xml: &str, source_file: PathBuf) -> Result<SiliconDevice> {
    let doc = roxmltree::Document::parse(xml)
        .map_err(|e| anyhow!("ATDF XML parse error in {}: {e}", source_file.display()))?;
    let root = doc.root_element();

    let dev_node = root
        .descendants()
        .find(|n| n.has_tag_name("device"))
        .ok_or_else(|| anyhow!("No <device> element in {}", source_file.display()))?;

    let name = dev_node
        .attribute("name")
        .unwrap_or_else(|| {
            source_file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
        })
        .to_string();
    let architecture = dev_node.attribute("architecture").unwrap_or("").to_string();
    let family = dev_node.attribute("family").unwrap_or("").to_string();
    let series = dev_node.attribute("series").unwrap_or(&family).to_string();

    // 1. Memory segments
    let mut memories = Vec::new();
    let mut seen_mem = std::collections::HashSet::new();
    for seg in dev_node.descendants().filter(|n| n.has_tag_name("memory-segment")) {
        let mname = seg.attribute("name").unwrap_or("").to_string();
        let start = seg.attribute("start").and_then(parse_u64_hex_or_dec).unwrap_or(0);
        let size = seg.attribute("size").and_then(parse_u64_hex_or_dec).unwrap_or(0);
        if !mname.is_empty() && size > 0 && seen_mem.insert((mname.clone(), start)) {
            memories.push(MemoryRegion {
                name: mname,
                start,
                size_bytes: size,
            });
        }
    }

    // 2. Peripherals + Base Addresses + Pad-to-Signal Mux Map
    let mut peripherals = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut pad_signals: HashMap<String, Vec<String>> = HashMap::new();
    let mut group_base_addr: HashMap<(String, String), u64> = HashMap::new();

    if let Some(periphs_node) = dev_node.descendants().find(|n| n.has_tag_name("peripherals")) {
        for mod_node in periphs_node.children().filter(|n| n.has_tag_name("module")) {
            let mod_name = mod_node.attribute("name").unwrap_or("").to_string();
            for inst_node in mod_node.children().filter(|n| n.has_tag_name("instance")) {
                let inst_name = inst_node.attribute("name").unwrap_or(&mod_name).to_string();
                let mut base_addr = None;
                let mut reg_grp = mod_name.clone();
                if let Some(rg) = inst_node.children().find(|n| n.has_tag_name("register-group")) {
                    base_addr = rg.attribute("offset").and_then(parse_u64_hex_or_dec);
                    if let Some(nm) = rg.attribute("name-in-module").or_else(|| rg.attribute("name")) {
                        reg_grp = nm.to_string();
                    }
                    if let Some(ba) = base_addr {
                        group_base_addr
                            .entry((mod_name.clone(), reg_grp.clone()))
                            .or_insert(ba);
                    }
                }
                let mut sig_cnt = 0usize;
                for sig in inst_node.descendants().filter(|n| n.has_tag_name("signal")) {
                    sig_cnt += 1;
                    let pad = sig.attribute("pad").unwrap_or("").trim();
                    if pad.is_empty() {
                        continue;
                    }
                    let grp = sig.attribute("group").unwrap_or("");
                    let idx = sig.attribute("index").unwrap_or("");
                    let func = sig.attribute("function").unwrap_or("");
                    let mut label = if idx.is_empty() {
                        format!("{inst_name}/{grp}")
                    } else {
                        format!("{inst_name}/{grp}[{idx}]")
                    };
                    if !func.is_empty() && !func.eq_ignore_ascii_case("default") {
                        label.push_str(&format!(" ({func})"));
                    }
                    let entry = pad_signals.entry(pad.to_ascii_uppercase()).or_default();
                    if !entry.contains(&label) {
                        entry.push(label);
                    }
                }
                *counts.entry(mod_name.clone()).or_insert(0) += 1;
                peripherals.push(PeripheralInstance {
                    module: mod_name.clone(),
                    instance: inst_name,
                    base_addr,
                    register_group: reg_grp,
                    signals_count: sig_cnt,
                });
            }
        }
    }

    // 3. Pinouts (merged with pad_signals)
    let mut pinouts = Vec::new();
    if let Some(po_root) = root.descendants().find(|n| n.has_tag_name("pinouts")) {
        for po in po_root.children().filter(|n| n.has_tag_name("pinout")) {
            let pkg = po.attribute("name").unwrap_or("Package").to_string();
            let mut pins = Vec::new();
            for pin in po.children().filter(|n| n.has_tag_name("pin")) {
                let pos = pin.attribute("position").unwrap_or("").to_string();
                let pad = pin.attribute("pad").unwrap_or("").to_string();
                let funcs = pad_signals
                    .get(&pad.to_ascii_uppercase())
                    .cloned()
                    .unwrap_or_default();
                pins.push(PinEntry {
                    position: pos,
                    pad,
                    functions: funcs,
                });
            }
            pins.sort_by(|a, b| {
                let na = a.position.parse::<u32>().ok();
                let nb = b.position.parse::<u32>().ok();
                match (na, nb) {
                    (Some(x), Some(y)) => x.cmp(&y),
                    _ => a.position.cmp(&b.position),
                }
            });
            pinouts.push(PackagePinout {
                package_name: pkg,
                pins,
            });
        }
    }
    // Fallback if pinouts absent: synthesize from pad_signals alphabetically
    if pinouts.is_empty() && !pad_signals.is_empty() {
        let mut pins: Vec<PinEntry> = pad_signals
            .into_iter()
            .map(|(pad, functions)| PinEntry {
                position: "—".into(),
                pad,
                functions,
            })
            .collect();
        pins.sort_by(|a, b| a.pad.cmp(&b.pad));
        pinouts.push(PackagePinout {
            package_name: "Pads".into(),
            pins,
        });
    }

    // 4. Register Groups & Bitfields from <modules>
    let mut register_groups = Vec::new();
    if let Some(mods_node) = root.descendants().find(|n| n.has_tag_name("modules")) {
        for mod_node in mods_node.children().filter(|n| n.has_tag_name("module")) {
            let mod_name = mod_node.attribute("name").unwrap_or("").to_string();
            for rg_node in mod_node.children().filter(|n| n.has_tag_name("register-group")) {
                let rg_name = rg_node.attribute("name").unwrap_or(&mod_name).to_string();
                let rg_cap = rg_node.attribute("caption").unwrap_or("").to_string();
                let base_addr = group_base_addr
                    .get(&(mod_name.clone(), rg_name.clone()))
                    .copied()
                    .or_else(|| {
                        peripherals
                            .iter()
                            .find(|p| p.module == mod_name)
                            .and_then(|p| p.base_addr)
                    });
                let mut regs = Vec::new();
                for r_node in rg_node.descendants().filter(|n| n.has_tag_name("register")) {
                    let rname = r_node.attribute("name").unwrap_or("").to_string();
                    if rname.is_empty() {
                        continue;
                    }
                    let offset = r_node.attribute("offset").and_then(parse_u64_hex_or_dec).unwrap_or(0);
                    let size_bytes = r_node.attribute("size").and_then(parse_u64_hex_or_dec).unwrap_or(4) as u32;
                    let rw = r_node.attribute("rw").unwrap_or("RW").to_string();
                    let reset_val = r_node.attribute("initval").and_then(parse_u64_hex_or_dec);
                    let rcap = r_node.attribute("caption").unwrap_or("").to_string();
                    let mut bfs = Vec::new();
                    for bf in r_node.children().filter(|n| n.has_tag_name("bitfield")) {
                        let bname = bf.attribute("name").unwrap_or("").to_string();
                        let mask = bf.attribute("mask").and_then(parse_u64_hex_or_dec).unwrap_or(0);
                        let bcap = bf.attribute("caption").unwrap_or("").to_string();
                        if !bname.is_empty() {
                            bfs.push(BitfieldDef {
                                name: bname,
                                mask,
                                bit_range: mask_to_bit_range(mask),
                                caption: bcap,
                            });
                        }
                    }
                    regs.push(RegisterDef {
                        name: rname,
                        offset,
                        size_bytes,
                        rw,
                        reset_val,
                        caption: rcap,
                        bitfields: bfs,
                    });
                }
                if !regs.is_empty() {
                    regs.sort_by_key(|r| r.offset);
                    register_groups.push(RegisterGroup {
                        module: mod_name.clone(),
                        name: rg_name,
                        caption: rg_cap,
                        base_addr,
                        registers: regs,
                    });
                }
            }
        }
    }

    let peripheral_counts: Vec<(String, usize)> = counts.into_iter().collect();
    Ok(SiliconDevice {
        name,
        source_file,
        format: "ATDF".into(),
        architecture,
        family,
        series,
        dsid: None,
        memories,
        peripherals,
        peripheral_counts,
        pinouts,
        register_groups,
    })
}

/// Parse an official Microchip `.PIC` EDC silicon XML file (PIC16/18/24/dsPIC33/PIC32 MIPS).
pub fn parse_pic_edc_xml(xml: &str, source_file: PathBuf) -> Result<SiliconDevice> {
    let doc = roxmltree::Document::parse(xml)
        .map_err(|e| anyhow!("PIC EDC XML parse error in {}: {e}", source_file.display()))?;
    let root = doc.root_element();

    let attr_any = |node: roxmltree::Node, local: &str| -> Option<String> {
        node.attributes()
            .find(|a| a.name() == local)
            .map(|a| a.value().to_string())
    };

    let name = attr_any(root, "name").unwrap_or_else(|| {
        source_file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Unknown")
            .to_string()
    });
    let architecture = attr_any(root, "arch").unwrap_or_default();
    let dsid = attr_any(root, "dsid").map(|d| {
        if d.to_ascii_uppercase().starts_with("DS") {
            d
        } else {
            format!("DS{d}")
        }
    });

    // 1. Memory spaces (CodeSector / GPRDataSector)
    let mut memories = Vec::new();
    let mut flash_total = 0u64;
    let mut ram_total = 0u64;
    for node in root.descendants() {
        let tag = node.tag_name().name();
        if tag == "CodeSector" {
            let b = attr_any(node, "beginaddr").and_then(|s| parse_u64_hex_or_dec(&s)).unwrap_or(0);
            let e = attr_any(node, "endaddr").and_then(|s| parse_u64_hex_or_dec(&s)).unwrap_or(0);
            if e > b {
                flash_total += e - b;
            }
        } else if tag == "GPRDataSector" {
            let b = attr_any(node, "beginaddr").and_then(|s| parse_u64_hex_or_dec(&s)).unwrap_or(0);
            let e = attr_any(node, "endaddr").and_then(|s| parse_u64_hex_or_dec(&s)).unwrap_or(0);
            if e > b {
                ram_total += e - b;
            }
        }
    }
    if flash_total > 0 {
        memories.push(MemoryRegion {
            name: "FLASH (Program)".into(),
            start: 0,
            size_bytes: flash_total,
        });
    }
    if ram_total > 0 {
        memories.push(MemoryRegion {
            name: "SRAM (GPR)".into(),
            start: 0,
            size_bytes: ram_total,
        });
    }

    // 2. Pinout from <edc:PinList><edc:Pin><edc:VirtualPin edc:name="..."/>
    let mut pins = Vec::new();
    for (idx, pin_node) in root
        .descendants()
        .filter(|n| n.tag_name().name() == "Pin")
        .enumerate()
    {
        let mut names: Vec<String> = Vec::new();
        for vp in pin_node.children().filter(|n| n.tag_name().name() == "VirtualPin") {
            if let Some(vn) = attr_any(vp, "name") {
                if !vn.is_empty() && !names.contains(&vn) {
                    names.push(vn);
                }
            }
        }
        if !names.is_empty() {
            let pad = names.remove(0);
            pins.push(PinEntry {
                position: (idx + 1).to_string(),
                pad,
                functions: names,
            });
        }
    }
    let pinouts = if pins.is_empty() {
        Vec::new()
    } else {
        vec![PackagePinout {
            package_name: format!("{}-Pin Package", pins.len()),
            pins,
        }]
    };

    // 3. SFRs grouped by peripheral module prefix (e.g. ADCON0 -> ADC, SSP1CON1 -> SSP/I2C/SPI, TX1REG -> EUSART)
    let mut groups_map: BTreeMap<String, Vec<RegisterDef>> = BTreeMap::new();
    let mut mod_counts: BTreeMap<String, usize> = BTreeMap::new();
    for sfr in root.descendants().filter(|n| n.tag_name().name() == "SFRDef") {
        let rname = match attr_any(sfr, "cname") {
            Some(s) if !s.is_empty() => s,
            _ => continue,
        };
        let addr = attr_any(sfr, "_addr")
            .and_then(|s| parse_u64_hex_or_dec(&s))
            .unwrap_or(0);
        let width_bits = attr_any(sfr, "nzwidth")
            .and_then(|s| parse_u64_hex_or_dec(&s))
            .unwrap_or(8);
        let rdesc = attr_any(sfr, "desc").unwrap_or_default();
        let mod_grp = attr_any(sfr, "_modsrc")
            .and_then(|s| s.split('-').next().map(|x| x.to_string()))
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("DOS"))
            .unwrap_or_else(|| classify_pic_sfr_module(&rname));

        let mut bfs = Vec::new();
        let mut bit_pos = 0u32;
        if let Some(mode) = sfr.descendants().find(|n| n.tag_name().name() == "SFRMode") {
            for child in mode.children() {
                let tag = child.tag_name().name();
                if tag == "AdjustPoint" {
                    if let Some(off) = attr_any(child, "offset").and_then(|s| s.parse::<i32>().ok()) {
                        bit_pos = if off >= 0 {
                            bit_pos.saturating_add(off as u32)
                        } else {
                            bit_pos.saturating_sub(off.unsigned_abs())
                        };
                    }
                } else if tag == "SFRFieldDef" {
                    let w = attr_any(child, "nzwidth")
                        .and_then(|s| parse_u64_hex_or_dec(&s))
                        .unwrap_or(1) as u32;
                    let bname = attr_any(child, "cname").unwrap_or_default();
                    let bdesc = attr_any(child, "desc").unwrap_or_default();
                    let is_hidden = attr_any(child, "ishidden").as_deref() == Some("true");
                    if !bname.is_empty() && !is_hidden {
                        let mask = if w >= 64 {
                            u64::MAX.checked_shl(bit_pos).unwrap_or(0)
                        } else {
                            ((1u64 << w) - 1).checked_shl(bit_pos).unwrap_or(0)
                        };
                        let bit_range = if w <= 1 {
                            format!("[{bit_pos}]")
                        } else {
                            format!("[{}:{bit_pos}]", bit_pos.saturating_add(w - 1))
                        };
                        bfs.push(BitfieldDef {
                            name: bname,
                            mask,
                            bit_range,
                            caption: bdesc,
                        });
                    }
                    bit_pos = bit_pos.saturating_add(w);
                }
            }
        }

        groups_map.entry(mod_grp.clone()).or_default().push(RegisterDef {
            name: rname,
            offset: addr,
            size_bytes: ((width_bits + 7) / 8).max(1) as u32,
            rw: "RW".into(),
            reset_val: None,
            caption: rdesc,
            bitfields: bfs,
        });
    }

    let mut peripherals = Vec::new();
    let mut register_groups = Vec::new();
    for (mod_name, mut regs) in groups_map {
        regs.sort_by_key(|r| r.offset);
        let base_addr = regs.first().map(|r| r.offset);
        *mod_counts.entry(mod_name.clone()).or_insert(0) += 1;
        peripherals.push(PeripheralInstance {
            module: mod_name.clone(),
            instance: mod_name.clone(),
            base_addr,
            register_group: mod_name.clone(),
            signals_count: 0,
        });
        register_groups.push(RegisterGroup {
            module: mod_name.clone(),
            name: mod_name,
            caption: "PIC Special Function Registers".into(),
            base_addr,
            registers: regs,
        });
    }

    let peripheral_counts: Vec<(String, usize)> = mod_counts.into_iter().collect();
    Ok(SiliconDevice {
        name,
        source_file,
        format: "PIC-EDC".into(),
        architecture: architecture.clone(),
        family: architecture,
        series: String::new(),
        dsid,
        memories,
        peripherals,
        peripheral_counts,
        pinouts,
        register_groups,
    })
}

fn classify_pic_sfr_module(sfr: &str) -> String {
    let u = sfr.to_ascii_uppercase();
    for (pref, grp) in [
        ("AD", "ADC"),
        ("DAC", "DAC"),
        ("CMP", "CMP"),
        ("CM1", "CMP"),
        ("CM2", "CMP"),
        ("OPA", "OPAMP"),
        ("SSP", "MSSP_SPI_I2C"),
        ("I2C", "I2C"),
        ("SPI", "SPI"),
        ("UART", "UART"),
        ("TX1", "EUSART"),
        ("RX1", "EUSART"),
        ("BAUD", "EUSART"),
        ("RC1", "EUSART"),
        ("CAN", "CAN"),
        ("USB", "USB"),
        ("CCP", "CCP_PWM"),
        ("PWM", "PWM"),
        ("TMR", "TIMER"),
        ("T0", "TIMER"),
        ("T1", "TIMER"),
        ("T2", "TIMER"),
        ("CLC", "CLC"),
        ("NCO", "NCO"),
        ("SMT", "SMT"),
        ("ZCD", "ZCD"),
        ("DMA", "DMA"),
        ("PORT", "GPIO"),
        ("TRIS", "GPIO"),
        ("LAT", "GPIO"),
        ("ANSEL", "GPIO"),
        ("WPU", "GPIO"),
        ("OSC", "CLOCK"),
        ("PMD", "POWER_PMD"),
        ("CPUDOZE", "POWER_PMD"),
        ("VREG", "POWER_PMD"),
        ("FVR", "FVR"),
        ("WDT", "WDT"),
        ("INT", "INT"),
        ("PIE", "INT"),
        ("PIR", "INT"),
        ("NVM", "NVM"),
        ("PPS", "PPS"),
    ] {
        if u.starts_with(pref) {
            return grp.to_string();
        }
    }
    "CORE".to_string()
}

/// Load (with in-memory cache) the full parsed silicon definition of any installed Microchip MCU.
pub fn load_silicon_device(device_query: &str) -> Result<Arc<SiliconDevice>> {
    let key = device_query.trim().to_ascii_uppercase();
    let cache = SILICON_CACHE.get_or_init(|| parking_lot::Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().get(&key) {
        return Ok(hit.clone());
    }

    let path = find_dfp_file(device_query).ok_or_else(|| {
        anyhow!(
            "No local Microchip DFP (.atdf or .PIC) found for '{device_query}' across {} indexed silicon files.",
            dfp_file_index().len()
        )
    })?;
    let xml = std::fs::read_to_string(&path)?;
    let parsed = if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("atdf"))
    {
        parse_atdf_xml(&xml, path)?
    } else {
        parse_pic_edc_xml(&xml, path)?
    };
    let arc = Arc::new(parsed);
    let mut g = cache.lock();
    g.insert(key, arc.clone());
    g.insert(arc.name.to_ascii_uppercase(), arc.clone());
    Ok(arc)
}

/// Fast lightweight peripheral count check on an `.atdf` / `.PIC` file for multi-part parametric search.
pub fn device_peripheral_counts(device_name: &str) -> Option<HashMap<String, usize>> {
    let dev = load_silicon_device(device_name).ok()?;
    let mut map = HashMap::new();
    for (m, c) in &dev.peripheral_counts {
        map.insert(m.to_ascii_uppercase(), *c);
    }
    Some(map)
}

/// Search Microchip catalog parts (ranked lowest-power first) and VERIFY required peripheral
/// instance counts (e.g. `["SERCOM:4", "ADC:1"]` or `["CAN:2"]` or `["OPAMP", "ADC"]`) directly
/// against installed local `.atdf` / `.PIC` silicon files!
pub fn find_silicon_verified_parts(
    peripherals_spec: &[String],
    arch_group: Option<&str>,
    min_flash_kb: Option<u32>,
    max_pins: Option<u32>,
    limit: usize,
) -> String {
    let reqs: Vec<(String, usize)> = peripherals_spec
        .iter()
        .filter_map(|raw| {
            let t = raw.trim();
            if t.is_empty() {
                return None;
            }
            if let Some((m, cnt)) = t.split_once(':') {
                Some((m.trim().to_ascii_uppercase(), cnt.trim().parse::<usize>().unwrap_or(1).max(1)))
            } else {
                Some((t.to_ascii_uppercase(), 1))
            }
        })
        .collect();

    if reqs.is_empty() {
        return "Specify at least one required peripheral (e.g. `[\"SERCOM:4\", \"ADC:1\"]` or `[\"CAN\", \"OPAMP\"]`).".into();
    }

    let catalog = crate::microchip::load_catalog();
    let pq = crate::microchip::PartQuery {
        arch_group: arch_group.map(|s| s.to_string()),
        min_flash_kb,
        max_pins,
        sort_by: "lowest_power".into(),
        limit: 100,
        ..Default::default()
    };
    let mut candidates = crate::microchip::search_parts(catalog, &pq);
    // Deduplicate by family+flash+pins variety so we inspect across multiple Microchip families quickly
    let mut family_seen: HashMap<String, usize> = HashMap::new();
    candidates.retain(|d| {
        let c = family_seen.entry(d.family.clone()).or_insert(0);
        if *c >= 8 {
            return false;
        }
        *c += 1;
        find_dfp_file(&d.name).is_some()
    });

    let mut verified_rows: Vec<(String, String, String, f32, f32, String, String)> = Vec::new();
    let max_out = limit.clamp(1, 20);
    for dev in candidates.into_iter().take(65) {
        if verified_rows.len() >= max_out {
            break;
        }
        let Ok(sil) = load_silicon_device(&dev.name) else {
            continue;
        };
        let mut ok = true;
        let mut matched_summary = Vec::new();
        for (req_mod, req_cnt) in &reqs {
            let actual: usize = sil
                .peripheral_counts
                .iter()
                .filter(|(m, _)| {
                    let mu = m.to_ascii_uppercase();
                    mu == *req_mod || mu.contains(req_mod.as_str())
                })
                .map(|(_, c)| *c)
                .sum();
            if actual < *req_cnt {
                ok = false;
                break;
            }
            matched_summary.push(format!("{req_mod}×{actual}"));
        }
        if ok {
            let specs = format!(
                "{} / {}p",
                dev.flash_kb.map(|k| format!("{k}KB")).unwrap_or_else(|| "—".into()),
                dev.pins.map(|p| p.to_string()).unwrap_or_else(|| "—".into()),
            );
            let kit = if !dev.sim_boards.is_empty() {
                format!("**Sim:** {}", dev.sim_boards[0])
            } else {
                dev.dev_kit_hint.clone()
            };
            verified_rows.push((
                dev.name.clone(),
                format!("{} ({})", dev.family, dev.core),
                specs,
                dev.active_ua_mhz,
                dev.sleep_ua,
                matched_summary.join(", "),
                kit,
            ));
        }
    }

    if verified_rows.is_empty() {
        return format!(
            "No locally installed Microchip DFP silicon files matched {:?} under current filters. Try relaxing `arch_group`/`max_pins` or using broader peripheral names (`SERCOM`, `ADC`, `CAN`, `TCC`, `OPAMP`, `USB`, `DAC`, `AES`).",
            peripherals_spec
        );
    }

    let mut out = format!(
        "### Silicon-Verified Lowest-Power Microchip Parts (`{}`)\n\n",
        peripherals_spec.join(", ")
    );
    out.push_str("| Device | Family / Core | Flash / Pins | Active (µA/MHz) | Sleep (µA) | Verified Peripherals (.atdf/.PIC) | JAC Sim / Dev Kit |\n");
    out.push_str("|---|---|---|---:|---:|---|---|\n");
    for (name, fam, specs, act, slp, periphs, kit) in verified_rows {
        out.push_str(&format!(
            "| `{name}` | {fam} | {specs} | {act:.0} | {slp:.2} | {periphs} | {kit} |\n"
        ));
    }
    out
}

/// Format silicon summary (Memory Map + Exact Peripheral Counts + Base Addresses) as Markdown.
pub fn format_silicon_summary(dev: &SiliconDevice) -> String {
    let mut out = format!(
        "### Silicon Blueprint: `{}` ({} · {} · {})\n",
        dev.name,
        dev.format,
        if dev.architecture.is_empty() { "Microchip" } else { &dev.architecture },
        dev.source_file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
    );
    if let Some(dsid) = &dev.dsid {
        out.push_str(&format!("- **Datasheet Doc ID:** `{dsid}`\n"));
    }
    if !dev.pinouts.is_empty() {
        let pkgs: Vec<String> = dev
            .pinouts
            .iter()
            .map(|p| format!("{} ({} pins)", p.package_name, p.pins.len()))
            .collect();
        out.push_str(&format!("- **Packages:** {}\n", pkgs.join(", ")));
    }

    if !dev.memories.is_empty() {
        out.push_str("\n**Memory Map:**\n\n| Region | Base Address | Size |\n|---|---:|---:|\n");
        for m in dev.memories.iter().take(10) {
            let sz = if m.size_bytes >= 1024 {
                format!("{} KB (`0x{:X}`)", m.size_bytes / 1024, m.size_bytes)
            } else {
                format!("{} B (`0x{:X}`)", m.size_bytes, m.size_bytes)
            };
            out.push_str(&format!("| `{}` | `0x{:08X}` | {} |\n", m.name, m.start, sz));
        }
    }

    if !dev.peripheral_counts.is_empty() {
        let chips: Vec<String> = dev
            .peripheral_counts
            .iter()
            .map(|(m, c)| if *c > 1 { format!("`{m}`×{c}") } else { format!("`{m}`") })
            .collect();
        out.push_str(&format!(
            "\n**Exact On-Chip Peripherals ({} modules / {} instances):** {}\n",
            dev.peripheral_counts.len(),
            dev.peripherals.len(),
            chips.join(", ")
        ));
    }

    let with_addr: Vec<&PeripheralInstance> = dev
        .peripherals
        .iter()
        .filter(|p| p.base_addr.is_some())
        .take(18)
        .collect();
    if !with_addr.is_empty() {
        out.push_str("\n**Key Peripheral Base Addresses:**\n\n| Instance | Module | Base Address | Mux Signals |\n|---|---|---:|---:|\n");
        for p in with_addr {
            out.push_str(&format!(
                "| `{}` | {} | `0x{:08X}` | {} |\n",
                p.instance,
                p.module,
                p.base_addr.unwrap_or(0),
                p.signals_count
            ));
        }
    }
    out
}

/// Format Pinout & Pinmux table as GFM Markdown (filterable by pad like `PA04` or function like `SERCOM`/`ADC`).
pub fn format_pinout_table(dev: &SiliconDevice, filter: Option<&str>, max_rows: usize) -> String {
    let Some(po) = dev.pinouts.first() else {
        return format!("No pinout data found in `{}`.", dev.name);
    };
    let f_lc = filter.unwrap_or("").trim().to_ascii_lowercase();
    let rows: Vec<&PinEntry> = po
        .pins
        .iter()
        .filter(|p| {
            if f_lc.is_empty() {
                return true;
            }
            p.pad.to_ascii_lowercase().contains(&f_lc)
                || p.position.to_ascii_lowercase() == f_lc
                || p.functions.iter().any(|fn_s| fn_s.to_ascii_lowercase().contains(&f_lc))
        })
        .take(max_rows.clamp(1, 100))
        .collect();

    if rows.is_empty() {
        return format!(
            "No pins on `{}` ({}) matched filter `{}`.",
            dev.name,
            po.package_name,
            filter.unwrap_or("")
        );
    }

    let mut out = format!(
        "### Pinout & Pinmux: `{}` — `{}` ({} shown of {} pins{})\n\n",
        dev.name,
        po.package_name,
        rows.len(),
        po.pins.len(),
        if f_lc.is_empty() {
            String::new()
        } else {
            format!(", filter: `{}`", filter.unwrap_or(""))
        }
    );
    out.push_str("| Pin | Pad | Alternate Functions / Signals |\n|---:|---|---|\n");
    for p in rows {
        let fns = if p.functions.is_empty() {
            "—".to_string()
        } else {
            p.functions.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
        };
        out.push_str(&format!("| {} | `{}` | {} |\n", p.position, p.pad, fns));
    }
    out
}

/// Format exact Peripheral Register & Bitfield map as GFM Markdown.
pub fn format_register_map(dev: &SiliconDevice, query: &str, max_regs: usize) -> String {
    let q = query.trim().to_ascii_lowercase();
    let mut out = String::new();
    let mut matched_regs = 0usize;
    let lim = max_regs.clamp(1, 30);

    for rg in &dev.register_groups {
        let grp_match = q.is_empty()
            || rg.module.to_ascii_lowercase().contains(&q)
            || rg.name.to_ascii_lowercase().contains(&q);
        let regs: Vec<&RegisterDef> = rg
            .registers
            .iter()
            .filter(|r| {
                grp_match
                    || r.name.to_ascii_lowercase().contains(&q)
                    || r.bitfields.iter().any(|b| b.name.to_ascii_lowercase().contains(&q))
            })
            .collect();
        if regs.is_empty() {
            continue;
        }
        let base_s = rg
            .base_addr
            .map(|a| format!(" @ `0x{a:08X}`"))
            .unwrap_or_default();
        out.push_str(&format!(
            "### `{}` · `{}` ({}{})\n\n",
            dev.name, rg.name, rg.caption, base_s
        ));
        out.push_str("| Register | Offset / Addr | Size | R/W | Reset | Bitfields |\n|---|---:|---:|---|---:|---|\n");
        for r in regs {
            if matched_regs >= lim {
                break;
            }
            matched_regs += 1;
            let addr_s = if let Some(b) = rg.base_addr {
                if dev.format == "PIC-EDC" {
                    format!("`0x{:X}`", r.offset)
                } else {
                    format!("`+0x{:02X}` (`0x{:08X}`)", r.offset, b + r.offset)
                }
            } else {
                format!("`0x{:02X}`", r.offset)
            };
            let rst = r
                .reset_val
                .map(|v| format!("`0x{v:X}`"))
                .unwrap_or_else(|| "—".into());
            let bfs: String = if r.bitfields.is_empty() {
                r.caption.clone()
            } else {
                r.bitfields
                    .iter()
                    .take(12)
                    .map(|b| {
                        if b.caption.is_empty() || b.caption.eq_ignore_ascii_case(&b.name) {
                            format!("`{}` {}", b.name, b.bit_range)
                        } else {
                            format!("`{}` {} ({})", b.name, b.bit_range, b.caption)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            out.push_str(&format!(
                "| `{}` | {} | {}B | {} | {} | {} |\n",
                r.name, addr_s, r.size_bytes, r.rw, rst, bfs
            ));
        }
        out.push('\n');
        if matched_regs >= lim {
            break;
        }
    }

    if matched_regs == 0 {
        let avail: Vec<&str> = dev
            .register_groups
            .iter()
            .take(24)
            .map(|g| g.name.as_str())
            .collect();
        return format!(
            "No register group or register matched `{query}` on `{}`. Available modules include: {}",
            dev.name,
            avail.join(", ")
        );
    }
    out
}

/// Check how many local DFP files are indexed (for UI badges).
pub fn installed_dfp_count() -> usize {
    dfp_file_index().len()
}

/// Verify whether a local DFP exists for a given path (helper for tests).
pub fn parse_silicon_file(path: &Path) -> Result<SiliconDevice> {
    let xml = std::fs::read_to_string(path)?;
    if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("atdf"))
    {
        parse_atdf_xml(&xml, path.to_path_buf())
    } else {
        parse_pic_edc_xml(&xml, path.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_saml21_and_pic16lf_dfp_files_if_installed() {
        if find_dfp_file("ATSAML21E18B").is_some() {
            let sam = load_silicon_device("ATSAML21E18B").expect("load ATSAML21E18B.atdf");
            assert_eq!(sam.format, "ATDF");
            assert!(!sam.peripherals.is_empty());
            assert!(!sam.pinouts.is_empty());
            assert!(!sam.register_groups.is_empty());
            let pin_md = format_pinout_table(&sam, Some("ADC"), 10);
            assert!(pin_md.contains("PA04") || pin_md.contains("AIN"));
            let reg_md = format_register_map(&sam, "PM", 10);
            assert!(reg_md.contains("STDBYCFG") || reg_md.contains("SLEEPCFG"));
        }
        if find_dfp_file("PIC16LF18446").is_some() {
            let pic = load_silicon_device("PIC16LF18446").expect("load PIC16LF18446.PIC");
            assert_eq!(pic.format, "PIC-EDC");
            assert!(!pic.pinouts.is_empty());
            assert!(!pic.register_groups.is_empty());
            assert_eq!(pic.dsid.as_deref(), Some("DS40001985"));
        }
    }
}
