//! Microchip Parametric Catalog & Lowest-Power Device Advisor for JAC.
//!
//! Indexes all ~3,790 official Microchip devices from `~/.mchp_packs/index.idx`
//! (cached to `~/.jac/microchip_catalog_cache.json`), enriches each device with:
//! - Parsed Flash/SRAM/MHz/Pin counts & peripheral keywords
//! - Official Microchip Low-Power Family profiles (Active µA/MHz, Sleep/Standby µA,
//!   Deep Sleep/Backup nA, Vdd range, low-power tech like nanoWatt XLP / picoPower / SleepWalking)
//! - Drop-in & family-level lower-power migration recommendations
//! - Cross-links to JAC's 90 live Renode-simulated Microchip dev boards + direct PDF datasheets.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FamilyPowerProfile {
    pub family_label: String,
    pub arch_group: String,
    pub active_ua_mhz: f32,
    pub sleep_ua: f32,
    pub deep_sleep_na: f32,
    pub vdd_min: f32,
    pub vdd_max: f32,
    pub max_mhz_typical: u32,
    pub low_power_tech: String,
    pub dev_kit_hint: String,
    pub lower_power_families: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MicrochipDevice {
    pub name: String,
    pub family: String,
    pub core: String,
    pub arch_group: String,
    pub flash_kb: Option<u32>,
    pub sram_kb: Option<u32>,
    pub mhz: Option<u32>,
    pub pins: Option<u32>,
    pub description: String,
    pub datasheet_url: Option<String>,
    pub toolchains: Vec<String>,
    pub active_ua_mhz: f32,
    pub sleep_ua: f32,
    pub deep_sleep_na: f32,
    pub vdd_range: String,
    pub low_power_tech: String,
    pub dev_kit_hint: String,
    pub sim_boards: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PartQuery {
    pub query: String,
    pub arch_group: Option<String>,
    pub min_flash_kb: Option<u32>,
    pub min_sram_kb: Option<u32>,
    pub min_pins: Option<u32>,
    pub max_pins: Option<u32>,
    pub peripherals: Vec<String>,
    pub sort_by: String, // "lowest_power" | "flash" | "speed" | "name"
    pub only_sim_ready: bool,
    pub only_ultra_low_power: bool,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedCatalog {
    index_size_bytes: u64,
    sim_board_count: usize,
    devices: Vec<MicrochipDevice>,
}

static CATALOG_MEM: OnceLock<Vec<MicrochipDevice>> = OnceLock::new();

/// Official Microchip family power profiles grounded in Microchip datasheets.
pub fn power_profile_for(family: &str, name: &str, core: &str) -> FamilyPowerProfile {
    let f = family.to_ascii_uppercase();
    let n = name.to_ascii_uppercase();
    let c = core.to_ascii_uppercase();

    let is_lf = (n.starts_with("PIC16LF") || n.starts_with("PIC18LF") || n.starts_with("PIC12LF"))
        || n.contains("XLP");

    // 1. Ultra-low-power ARM Cortex-M23 / M0+ (picoPower)
    if f.starts_with("SAML10") || f.starts_with("SAML11") {
        return FamilyPowerProfile {
            family_label: "SAM L10/L11 (picoPower Cortex-M23)".into(),
            arch_group: "ARM".into(),
            active_ua_mhz: 25.0,
            sleep_ua: 0.5,
            deep_sleep_na: 100.0,
            vdd_min: 1.62,
            vdd_max: 3.63,
            max_mhz_typical: 32,
            low_power_tech: "picoPower, SleepWalking, TrustZone (L11), PTC Touch".into(),
            dev_kit_hint: "SAM L10 / L11 Xplained Pro (DM320204 / DM320205)".into(),
            lower_power_families: vec!["PIC16F1xxxx".into(), "SAML10".into()],
        };
    }
    if f.starts_with("SAML21") {
        return FamilyPowerProfile {
            family_label: "SAM L21 (picoPower Cortex-M0+)".into(),
            arch_group: "ARM".into(),
            active_ua_mhz: 35.0,
            sleep_ua: 0.8,
            deep_sleep_na: 200.0,
            vdd_min: 1.62,
            vdd_max: 3.63,
            max_mhz_typical: 48,
            low_power_tech: "picoPower, SleepWalking, Performance Levels PL0/PL2, OpAmps".into(),
            dev_kit_hint: "SAM L21 Xplained Pro (ATSAML21-XPRO-B)".into(),
            lower_power_families: vec!["SAML10".into(), "SAML11".into(), "PIC16F1xxxx".into()],
        };
    }
    if f.starts_with("SAML22") {
        return FamilyPowerProfile {
            family_label: "SAM L22 (picoPower Segment LCD Cortex-M0+)".into(),
            arch_group: "ARM".into(),
            active_ua_mhz: 39.0,
            sleep_ua: 0.9,
            deep_sleep_na: 400.0,
            vdd_min: 1.62,
            vdd_max: 3.63,
            max_mhz_typical: 32,
            low_power_tech: "picoPower, SleepWalking, Low-Power Segment LCD Controller".into(),
            dev_kit_hint: "SAM L22 Xplained Pro (ATSAML22-XPRO-B)".into(),
            lower_power_families: vec!["SAML21".into(), "SAML10".into()],
        };
    }
    if f.starts_with("PIC32CM-LE") || f.starts_with("PIC32CM-LS") {
        return FamilyPowerProfile {
            family_label: "PIC32CM LE00/LS00 (Ultra-Low-Power Cortex-M23)".into(),
            arch_group: "ARM".into(),
            active_ua_mhz: 41.0,
            sleep_ua: 1.2,
            deep_sleep_na: 400.0,
            vdd_min: 1.62,
            vdd_max: 3.63,
            max_mhz_typical: 48,
            low_power_tech: "picoPower, SleepWalking, Event System, TrustZone (LS), PTC".into(),
            dev_kit_hint: "PIC32CM LE00 / LS00 Curiosity Pro (EV80P12A / EV23M25A)".into(),
            lower_power_families: vec!["SAML10".into(), "SAML21".into()],
        };
    }
    if f.starts_with("SAMR30") || f.starts_with("SAMR34") || f.starts_with("SAMR35") || f.starts_with("WLR089") {
        return FamilyPowerProfile {
            family_label: "SAM R34/R35 / WLR089 (Sub-GHz LoRa + SAML21)".into(),
            arch_group: "Wireless".into(),
            active_ua_mhz: 42.0,
            sleep_ua: 0.85,
            deep_sleep_na: 790.0,
            vdd_min: 1.8,
            vdd_max: 3.6,
            max_mhz_typical: 48,
            low_power_tech: "SAML21 picoPower MCU + Integrated Sub-GHz LoRa Transceiver".into(),
            dev_kit_hint: "SAM R34 Xplained Pro / WLR089 Xplained Pro".into(),
            lower_power_families: vec!["SAML21".into(), "SAML10".into()],
        };
    }
    if f.starts_with("SAMD") || f.starts_with("SAMHA") || f.starts_with("SAMR21") {
        if f.starts_with("SAMD51") {
            return FamilyPowerProfile {
                family_label: "SAM D51 (120 MHz Cortex-M4F)".into(),
                arch_group: "ARM".into(),
                active_ua_mhz: 65.0,
                sleep_ua: 3.5,
                deep_sleep_na: 600.0,
                vdd_min: 1.71,
                vdd_max: 3.63,
                max_mhz_typical: 120,
                low_power_tech: "SleepWalking, Backup RAM Retention, Hardware Crypto".into(),
                dev_kit_hint: "SAM D51 Curiosity Nano / SAM E54 Xplained Pro".into(),
                lower_power_families: vec!["PIC32CK-GC".into(), "PIC32CM-LE".into(), "SAML21".into()],
            };
        }
        return FamilyPowerProfile {
            family_label: "SAM D21/D20/D11 (General-Purpose Cortex-M0+)".into(),
            arch_group: if f.starts_with("SAMR") { "Wireless".into() } else { "ARM".into() },
            active_ua_mhz: 70.0,
            sleep_ua: 2.8,
            deep_sleep_na: 2800.0,
            vdd_min: 1.62,
            vdd_max: 3.63,
            max_mhz_typical: 48,
            low_power_tech: "Idle/Standby Sleep, Event System, SERCOM".into(),
            dev_kit_hint: "SAM D21 Xplained Pro / SAM D21 Curiosity Nano (DM320119)".into(),
            lower_power_families: vec!["SAML21".into(), "SAML10".into(), "PIC32CM-LE".into()],
        };
    }
    if f.starts_with("SAMC2") || f.starts_with("PIC32CM-JH") || f.starts_with("PIC32CM-MC") || f.starts_with("PIC32CM-GC") || f.starts_with("PIC32CM-GV") || f.starts_with("PIC32CM-PL") || f.starts_with("PIC32CM-SG") {
        return FamilyPowerProfile {
            family_label: "PIC32CM / SAM C21 (5V Industrial / Motor Cortex-M0+)".into(),
            arch_group: "ARM".into(),
            active_ua_mhz: 74.0,
            sleep_ua: 4.5,
            deep_sleep_na: 4500.0,
            vdd_min: 2.7,
            vdd_max: 5.5,
            max_mhz_typical: 48,
            low_power_tech: "5V Noise Immunity, SleepWalking, CAN-FD/Motor PWM/SDADC".into(),
            dev_kit_hint: "PIC32CM MC00 Curiosity Pro / PIC32CM JH01 Curiosity Nano+ Touch".into(),
            lower_power_families: vec!["PIC32CM-LE".into(), "SAML21".into(), "AVR-Dx".into()],
        };
    }
    if f.starts_with("PIC32CK") {
        return FamilyPowerProfile {
            family_label: "PIC32CK (120 MHz Cortex-M33 + HSM)".into(),
            arch_group: "ARM".into(),
            active_ua_mhz: 58.0,
            sleep_ua: 2.5,
            deep_sleep_na: 500.0,
            vdd_min: 1.71,
            vdd_max: 3.63,
            max_mhz_typical: 120,
            low_power_tech: "Cortex-M33 TrustZone, HSM, SleepWalking".into(),
            dev_kit_hint: "PIC32CK SG01 / GC01 Curiosity Ultra".into(),
            lower_power_families: vec!["PIC32CM-LE".into(), "SAML21".into(), "SAML11".into()],
        };
    }
    if f.starts_with("SAME5") {
        return FamilyPowerProfile {
            family_label: "SAM E51/E53/E54 (120 MHz Cortex-M4F + CAN-FD/Ethernet)".into(),
            arch_group: "ARM".into(),
            active_ua_mhz: 65.0,
            sleep_ua: 3.8,
            deep_sleep_na: 650.0,
            vdd_min: 1.71,
            vdd_max: 3.63,
            max_mhz_typical: 120,
            low_power_tech: "SleepWalking, Backup Mode, Hardware Crypto".into(),
            dev_kit_hint: "SAM E54 Xplained Pro / SAM E51 Integrated Graphics Nano".into(),
            lower_power_families: vec!["PIC32CK-GC".into(), "SAML21".into(), "PIC32CM-LE".into()],
        };
    }
    if f.starts_with("PIC32CX-BZ") || f.starts_with("PIC32MZ-W") || f.starts_with("PIC32WM") || f.starts_with("PIC32WK") {
        return FamilyPowerProfile {
            family_label: "PIC32CX-BZ / PIC32W (BLE / Zigbee / Wi-Fi Wireless MCU)".into(),
            arch_group: "Wireless".into(),
            active_ua_mhz: 65.0,
            sleep_ua: 1.4,
            deep_sleep_na: 1400.0,
            vdd_min: 1.9,
            vdd_max: 3.6,
            max_mhz_typical: 64,
            low_power_tech: "Deep Sleep RF Retention, BLE 5.2 / Thread / Zigbee".into(),
            dev_kit_hint: "WBZ451 Curiosity Board / WBZ351 Curiosity Board".into(),
            lower_power_families: vec!["SAMR34".into(), "SAML21".into()],
        };
    }
    if f.starts_with("SAME7") || f.starts_with("SAMS7") || f.starts_with("SAMV7") || f.starts_with("PIC32CZ") || f.starts_with("SAMRH") {
        return FamilyPowerProfile {
            family_label: "SAM E70/V71 / PIC32CZ (300 MHz Cortex-M7)".into(),
            arch_group: "ARM".into(),
            active_ua_mhz: 135.0,
            sleep_ua: 12.0,
            deep_sleep_na: 1100.0,
            vdd_min: 1.7,
            vdd_max: 3.6,
            max_mhz_typical: 300,
            low_power_tech: "Wait/Backup Mode, TCM, Dual CAN-FD, Ethernet".into(),
            dev_kit_hint: "SAM E70 Xplained Ultra / PIC32CZ CA80 Curiosity Ultra".into(),
            lower_power_families: vec!["PIC32CK-GC".into(), "SAME54".into(), "SAML21".into()],
        };
    }
    if f.starts_with("SAMG") {
        return FamilyPowerProfile {
            family_label: "SAM G55 (120 MHz Sensor Hub Cortex-M4F)".into(),
            arch_group: "ARM".into(),
            active_ua_mhz: 95.0,
            sleep_ua: 3.2,
            deep_sleep_na: 2200.0,
            vdd_min: 1.62,
            vdd_max: 3.6,
            max_mhz_typical: 120,
            low_power_tech: "Fast Wakeup Sensor Hub, Flexcom".into(),
            dev_kit_hint: "SAM G55 Xplained Pro".into(),
            lower_power_families: vec!["SAML21".into(), "SAML10".into()],
        };
    }
    if f.starts_with("SAMA5") || f.starts_with("SAMA7") || f.starts_with("SAM9X") {
        return FamilyPowerProfile {
            family_label: "SAM9X / SAMA5 / SAMA7 (Embedded Linux MPU)".into(),
            arch_group: "Linux MPU".into(),
            active_ua_mhz: 550.0,
            sleep_ua: 160.0,
            deep_sleep_na: 120_000.0,
            vdd_min: 1.8,
            vdd_max: 3.3,
            max_mhz_typical: 600,
            low_power_tech: "ULP0/ULP1 Linux Suspend-to-RAM, DDR Self-Refresh".into(),
            dev_kit_hint: "SAM9X60 Curiosity / SAMA5D27-SOM1-EK / SAMA7G54-EK".into(),
            lower_power_families: vec!["PIC32CZ-CA80".into(), "SAME54".into()],
        };
    }

    // 2. PIC 8-bit (nanoWatt XLP champions!)
    if f.starts_with("PIC10") || f.starts_with("PIC12") || f.starts_with("PIC16") {
        return FamilyPowerProfile {
            family_label: if is_lf {
                "PIC16LF (nanoWatt XLP 1.8V-3.6V 8-bit)".into()
            } else {
                "PIC16F (nanoWatt XLP 1.8V-5.5V 8-bit)".into()
            },
            arch_group: "PIC8".into(),
            active_ua_mhz: if is_lf { 30.0 } else { 36.0 },
            sleep_ua: if is_lf { 0.05 } else { 0.065 },
            deep_sleep_na: if is_lf { 20.0 } else { 30.0 },
            vdd_min: 1.8,
            vdd_max: if is_lf { 3.6 } else { 5.5 },
            max_mhz_typical: 32,
            low_power_tech: "nanoWatt XLP (20-50 nA Sleep), Core Independent Peripherals (CIP), Doze/Idle".into(),
            dev_kit_hint: "PIC16F18446 / PIC16F17146 Curiosity Nano (DM164144)".into(),
            lower_power_families: vec!["PIC16F1xxxx".into(), "ATtiny".into(), "SAML10".into()],
        };
    }
    if f.starts_with("PIC18") {
        return FamilyPowerProfile {
            family_label: if is_lf {
                "PIC18LF (nanoWatt XLP 1.8V-3.6V 8-bit)".into()
            } else {
                "PIC18F-Q/K (XLP + CIP + DMA 8-bit)".into()
            },
            arch_group: "PIC8".into(),
            active_ua_mhz: if is_lf { 42.0 } else { 50.0 },
            sleep_ua: if is_lf { 0.45 } else { 0.6 },
            deep_sleep_na: if is_lf { 45.0 } else { 60.0 },
            vdd_min: 1.8,
            vdd_max: if is_lf { 3.6 } else { 5.5 },
            max_mhz_typical: 64,
            low_power_tech: "nanoWatt XLP, Core Independent Peripherals (CIP), Vectored Interrupts, DMA".into(),
            dev_kit_hint: "PIC18F57Q43 / PIC18F47Q10 Curiosity Nano (DM164150)".into(),
            lower_power_families: vec!["PIC16F1xxxx".into(), "AVR-Ex".into(), "SAML10".into()],
        };
    }

    // 3. AVR (tinyAVR 2 / AVR-Dx / AVR-Ex picoPower!)
    if f.starts_with("ATTINY") {
        return FamilyPowerProfile {
            family_label: "tinyAVR 0/1/2-Series (picoPower 8-bit)".into(),
            arch_group: "AVR".into(),
            active_ua_mhz: 110.0,
            sleep_ua: 0.1,
            deep_sleep_na: 100.0,
            vdd_min: 1.8,
            vdd_max: 5.5,
            max_mhz_typical: 20,
            low_power_tech: "picoPower (100 nA Power-Down), Event System, 12-bit Diff ADC".into(),
            dev_kit_hint: "ATtiny1627 / ATtiny3227 Curiosity Nano (DM080104)".into(),
            lower_power_families: vec!["PIC16F1xxxx".into(), "AVR-Ex".into(), "SAML10".into()],
        };
    }
    if f.starts_with("AVR-EX") || f.starts_with("AVR-LX") || n.starts_with("AVR") && (n.contains("DD") || n.contains("DU") || n.contains("EA") || n.contains("EB")) {
        return FamilyPowerProfile {
            family_label: "AVR DD/EA/EB (Low-Power MVIO picoPower)".into(),
            arch_group: "AVR".into(),
            active_ua_mhz: 145.0,
            sleep_ua: 0.55,
            deep_sleep_na: 550.0,
            vdd_min: 1.8,
            vdd_max: 5.5,
            max_mhz_typical: 24,
            low_power_tech: "picoPower, Multi-Voltage I/O (MVIO), Event System, CCL".into(),
            dev_kit_hint: "AVR64DD32 / AVR64EA48 Curiosity Nano (EV72Y42A)".into(),
            lower_power_families: vec!["ATtiny".into(), "PIC16F1xxxx".into(), "SAML10".into()],
        };
    }
    if f.starts_with("AVR-DX") || f.starts_with("AVR-SX") {
        return FamilyPowerProfile {
            family_label: "AVR DA/DB (MVIO + OpAmps + 128KB Flash)".into(),
            arch_group: "AVR".into(),
            active_ua_mhz: 190.0,
            sleep_ua: 0.7,
            deep_sleep_na: 700.0,
            vdd_min: 1.8,
            vdd_max: 5.5,
            max_mhz_typical: 24,
            low_power_tech: "MVIO, Integrated OpAmps, Event System, PTC Touch".into(),
            dev_kit_hint: "AVR128DA48 / AVR128DB48 Curiosity Nano (DM164151 / EV35L43A)".into(),
            lower_power_families: vec!["AVR-Ex".into(), "ATtiny".into(), "SAML21".into()],
        };
    }
    if f.starts_with("ATMEGA") || f.starts_with("XMEGA") || c.starts_with("AVR") {
        return FamilyPowerProfile {
            family_label: "ATmega / megaAVR 0-Series (Legacy / picoPower)".into(),
            arch_group: "AVR".into(),
            active_ua_mhz: 230.0,
            sleep_ua: 1.2,
            deep_sleep_na: 600.0,
            vdd_min: 1.8,
            vdd_max: 5.5,
            max_mhz_typical: 20,
            low_power_tech: "picoPower (P-suffix), Power-Down Sleep".into(),
            dev_kit_hint: "ATmega4809 Curiosity Nano (DM320115)".into(),
            lower_power_families: vec!["AVR-Ex".into(), "AVR-Dx".into(), "ATtiny".into(), "SAML21".into()],
        };
    }

    // 4. PIC24F (16-bit eXtreme Low Power!)
    if f.starts_with("PIC24") {
        return FamilyPowerProfile {
            family_label: "PIC24FJ (16-bit eXtreme Low Power XLP)".into(),
            arch_group: "PIC16".into(),
            active_ua_mhz: 140.0,
            sleep_ua: 0.4,
            deep_sleep_na: 18.0,
            vdd_min: 1.8,
            vdd_max: 3.6,
            max_mhz_typical: 32,
            low_power_tech: "eXtreme Low Power (18 nA Deep Sleep), Retention Sleep, LCD/USB/Crypto".into(),
            dev_kit_hint: "PIC24FJ64GU205 / PIC24FJ256GA7 Curiosity Nano".into(),
            lower_power_families: vec!["PIC16F1xxxx".into(), "SAML10".into(), "SAML21".into()],
        };
    }

    // 5. dsPIC33 (16-bit / 32-bit Digital Signal Controllers)
    if f.starts_with("DSPIC") || f.starts_with("PIC32AK") {
        return FamilyPowerProfile {
            family_label: "dsPIC33 / PIC32AK (Digital Signal Controller)".into(),
            arch_group: "dsPIC".into(),
            active_ua_mhz: 220.0,
            sleep_ua: 8.0,
            deep_sleep_na: 8000.0,
            vdd_min: 3.0,
            vdd_max: 3.6,
            max_mhz_typical: 100,
            low_power_tech: "High-Speed Motor Control PWM, Fast ADC, Idle/Sleep".into(),
            dev_kit_hint: "dsPIC33CK256MP508 / dsPIC33AK Curiosity Platform".into(),
            lower_power_families: vec!["PIC24F-GA-GB".into(), "PIC32CM-MC".into(), "SAML21".into()],
        };
    }

    // 6. PIC32MM (Ultra-Low-Power MIPS32 XLP) vs PIC32MX/MK/MZ
    if f.starts_with("PIC32MM") {
        return FamilyPowerProfile {
            family_label: "PIC32MM (XLP Low-Power 32-bit MIPS)".into(),
            arch_group: "PIC32 MIPS".into(),
            active_ua_mhz: 130.0,
            sleep_ua: 0.55,
            deep_sleep_na: 500.0,
            vdd_min: 2.0,
            vdd_max: 3.6,
            max_mhz_typical: 25,
            low_power_tech: "XLP 500 nA Retention Sleep, CIPs, microAptiv Compact Code".into(),
            dev_kit_hint: "PIC32MM USB Curiosity Development Board (DM320107)".into(),
            lower_power_families: vec!["SAML10".into(), "SAML21".into(), "PIC24F-GA-GB".into()],
        };
    }
    if f.starts_with("PIC32MX") || f.starts_with("PIC32MK") || f.starts_with("PIC32MZ") {
        return FamilyPowerProfile {
            family_label: "PIC32MX/MK/MZ (High-Performance MIPS32)".into(),
            arch_group: "PIC32 MIPS".into(),
            active_ua_mhz: if f.starts_with("PIC32MX") { 280.0 } else { 420.0 },
            sleep_ua: if f.starts_with("PIC32MX") { 18.0 } else { 42.0 },
            deep_sleep_na: 18_000.0,
            vdd_min: 2.3,
            vdd_max: 3.6,
            max_mhz_typical: if f.starts_with("PIC32MZ") { 200 } else { 80 },
            low_power_tech: "Sleep/Idle Mode, USB/CAN/Ethernet/Graphics".into(),
            dev_kit_hint: "PIC32MX / PIC32MZ EF Curiosity 2.0 (DM320209)".into(),
            lower_power_families: vec!["PIC32MM-GPM-0XX".into(), "SAML21".into(), "PIC32CM-LE".into()],
        };
    }

    // Default fallback
    let arch = if c.contains("CORTEX") || c.contains("ARM") {
        "ARM"
    } else if c.contains("AVR") {
        "AVR"
    } else if c.contains("32") {
        "PIC32 MIPS"
    } else if c.contains("24") {
        "PIC16"
    } else {
        "PIC8"
    };
    FamilyPowerProfile {
        family_label: family.to_string(),
        arch_group: arch.into(),
        active_ua_mhz: 160.0,
        sleep_ua: 5.0,
        deep_sleep_na: 5000.0,
        vdd_min: 1.8,
        vdd_max: 3.6,
        max_mhz_typical: 48,
        low_power_tech: "Standard Sleep/Idle".into(),
        dev_kit_hint: "MPLAB X Curiosity / Xplained Ecosystem".into(),
        lower_power_families: vec!["SAML21".into(), "SAML10".into(), "PIC16F1xxxx".into()],
    }
}

/// Lower score = lower power (prioritizes Sleep/Standby µA, Deep Sleep nA, and Active µA/MHz).
pub fn power_rank_score(dev: &MicrochipDevice) -> f32 {
    // Weighted composite for battery/IoT duty-cycled workloads:
    // Sleep current dominates battery life, active µA/MHz governs wake bursts,
    // deep sleep nA breaks ties among XLP/picoPower champions.
    dev.sleep_ua * 40.0 + dev.active_ua_mhz * 0.65 + (dev.deep_sleep_na / 1000.0) * 12.0
}

fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

struct SpecRegexes {
    flash_kb: Regex,
    flash_mb: Regex,
    sram_kb: Regex,
    mhz: Regex,
    pins: Regex,
    avr_dx: Regex,
    pic32cm: Regex,
    sam: Regex,
    pic24: Regex,
    attiny: Regex,
}

fn spec_regexes() -> &'static SpecRegexes {
    static RE: OnceLock<SpecRegexes> = OnceLock::new();
    RE.get_or_init(|| SpecRegexes {
        flash_kb: Regex::new(r"(?i)(\d+)\s*KB?\s+(?:of\s+)?(?:ECC\s+)?(?:Program\s+)?Flash").unwrap(),
        flash_mb: Regex::new(r"(?i)(\d+)\s*MB\s+Flash").unwrap(),
        sram_kb: Regex::new(r"(?i)(\d+)\s*KB?\s+(?:of\s+)?(?:S?RAM)").unwrap(),
        mhz: Regex::new(r"(?i)(\d+)\s*MHz").unwrap(),
        pins: Regex::new(r"(?i)(\d+)[\s-]pin").unwrap(),
        avr_dx: Regex::new(r"^AVR(\d{2,3})[A-Z]{2}(\d{2})").unwrap(),
        pic32cm: Regex::new(r"^PIC32CM(\d{2})(\d{2})[A-Z]{2}\d{2}(\d{3})").unwrap(),
        sam: Regex::new(r"^(?:AT)?SAM[DLCER]\d{2}([CEGJN])(\d{2})").unwrap(),
        pic24: Regex::new(r"^PIC24[A-Z]+(\d{2,3})[A-Z]").unwrap(),
        attiny: Regex::new(r"^ATTINY(\d{1,2})\d{2}").unwrap(),
    })
}

fn decode_specs(name: &str, desc: &str, profile: &FamilyPowerProfile) -> (Option<u32>, Option<u32>, Option<u32>, Option<u32>) {
    let re = spec_regexes();
    let mut flash_kb: Option<u32> = None;
    let mut sram_kb: Option<u32> = None;
    let mut mhz: Option<u32> = None;
    let mut pins: Option<u32> = None;

    if !desc.is_empty() {
        if let Some(c) = re.flash_kb.captures(desc) {
            flash_kb = c[1].parse().ok();
        } else if let Some(c) = re.flash_mb.captures(desc) {
            flash_kb = c[1].parse::<u32>().ok().map(|m| m * 1024);
        }
        if let Some(c) = re.sram_kb.captures(desc) {
            sram_kb = c[1].parse().ok();
        }
        if let Some(c) = re.mhz.captures(desc) {
            mhz = c[1].parse().ok();
        }
        if let Some(c) = re.pins.captures(desc) {
            pins = c[1].parse().ok();
        }
    }

    let u = name.to_ascii_uppercase();
    // 1. AVR-Dx/Ex: AVR128DB48 -> 128 KB Flash, 48 pins
    if let Some(c) = re.avr_dx.captures(&u) {
        if flash_kb.is_none() {
            flash_kb = c[1].parse().ok();
        }
        if pins.is_none() {
            pins = c[2].parse().ok();
        }
        if sram_kb.is_none() {
            sram_kb = flash_kb.map(|f| (f / 8).max(4));
        }
    }
    // 2. PIC32CMxxxxYY000PP: e.g. PIC32CM5164LE00100 (512KB/64KB/100pin), PIC32CM1216MC00048 (128KB/16KB/48pin)
    if let Some(c) = re.pic32cm.captures(&u) {
        if flash_kb.is_none() {
            flash_kb = match &c[1] {
                "51" => Some(512),
                "25" => Some(256),
                "12" => Some(128),
                "06" => Some(64),
                "03" => Some(32),
                _ => c[1].parse::<u32>().ok().map(|v| v * 10),
            };
        }
        if sram_kb.is_none() {
            sram_kb = c[2].parse().ok();
        }
        if pins.is_none() {
            pins = c[3].parse().ok();
        }
    }
    // 3. SAM D/L/C/E: ATSAMD21G18A -> G=48pin, 18=256KB (17=128KB, 16=64KB, 15=32KB, 14=16KB)
    if let Some(c) = re.sam.captures(&u) {
        if pins.is_none() {
            pins = match &c[1] {
                "C" => Some(14),
                "D" => Some(20),
                "E" => Some(32),
                "G" => Some(48),
                "J" => Some(64),
                "N" => Some(100),
                _ => None,
            };
        }
        if flash_kb.is_none() {
            flash_kb = match &c[2] {
                "13" => Some(8),
                "14" => Some(16),
                "15" => Some(32),
                "16" => Some(64),
                "17" => Some(128),
                "18" => Some(256),
                "19" => Some(512),
                "20" => Some(1024),
                _ => None,
            };
        }
        if sram_kb.is_none() {
            sram_kb = flash_kb.map(|f| (f / 8).max(4));
        }
    }
    // 4. PIC24FJ256GA705 -> 256 KB
    if let Some(c) = re.pic24.captures(&u) {
        if flash_kb.is_none() {
            flash_kb = c[1].parse().ok();
        }
    }
    // 5. ATtiny3227 / ATtiny1616 -> 32KB / 16KB
    if let Some(c) = re.attiny.captures(&u) {
        if flash_kb.is_none() {
            flash_kb = c[1].parse().ok();
        }
    }

    if mhz.is_none() {
        mhz = Some(profile.max_mhz_typical);
    }

    (flash_kb, sram_kb, mhz, pins)
}

fn insert_board_mapping(map: &mut HashMap<String, Vec<String>>, device: &str, label: &str) {
    let dev = device.trim().to_ascii_uppercase();
    if dev.is_empty() {
        return;
    }
    let mut push_unique = |k: String| {
        let entry = map.entry(k).or_default();
        if !entry.iter().any(|x| x == label) {
            entry.push(label.to_string());
        }
    };
    push_unique(dev.clone());
    // Also index without/with leading "AT" so SAMD21J18A and ATSAMD21J18A both match
    if let Some(stripped) = dev.strip_prefix("AT") {
        push_unique(stripped.to_string());
    } else if dev.starts_with("SAM") {
        push_unique(format!("AT{dev}"));
    }
}

pub(crate) fn scan_sim_board_map_in_repo(repo: &std::path::Path) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();

    // Primary layout: tools/pp_web/boards/*/board.json
    let pp_boards = repo.join("tools").join("pp_web").join("boards");
    if let Ok(rd) = std::fs::read_dir(&pp_boards) {
        for ent in rd.flatten() {
            let dir = ent.path();
            if !dir.is_dir() {
                continue;
            }
            let dir_id = dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let json_p = dir.join("board.json");
            let Ok(raw) = std::fs::read_to_string(&json_p) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim_start_matches('\u{feff}')) else {
                continue;
            };
            let board_id = v
                .get("id")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&dir_id);
            if board_id.is_empty() {
                continue;
            }
            let device = v
                .get("device")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim();
            if device.is_empty() {
                continue;
            }
            let label = match v
                .get("name")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(name) => format!("{name} [{board_id}]"),
                None => board_id.to_string(),
            };
            insert_board_mapping(&mut map, device, &label);
        }
        if !map.is_empty() {
            return map;
        }
    }

    // Legacy fallback: boards/*/board.mk
    let Ok(rd) = std::fs::read_dir(repo.join("boards")) else {
        return map;
    };
    for ent in rd.flatten() {
        let dir = ent.path();
        if !dir.is_dir() {
            continue;
        }
        let board_id = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if board_id.is_empty() {
            continue;
        }
        let mk_p = dir.join("board.mk");
        let Ok(txt) = std::fs::read_to_string(&mk_p) else {
            continue;
        };
        let mut device = String::new();
        let mut label = board_id.clone();
        for line in txt.lines() {
            let t = line.trim();
            if let Some(v) = t.strip_prefix("DEVICE").and_then(|r| r.split_once('=')).map(|(_, v)| v.trim()) {
                device = v.to_ascii_uppercase();
            } else if let Some(v) = t.strip_prefix("BOARD_NAME").and_then(|r| r.split_once('=')).map(|(_, v)| v.trim()) {
                label = format!("{v} [{board_id}]");
            }
        }
        insert_board_mapping(&mut map, &device, &label);
    }
    map
}

/// Scan JAC's Renode board repo (`tools/pp_web/boards/*/board.json`, with legacy `boards/*/board.mk`
/// fallback) so we can map every Microchip part to live simulated dev kits inside JAC's Simulator!
fn scan_sim_board_map() -> HashMap<String, Vec<String>> {
    let mut candidate_repos = Vec::new();
    let cfg = crate::config::JacConfig::load();
    if !cfg.sim_repo_path.trim().is_empty() {
        candidate_repos.push(PathBuf::from(&cfg.sim_repo_path));
    }
    if let Some(home) = dirs::home_dir() {
        candidate_repos.push(home.join("Projects").join("Peripheral Pretender"));
        candidate_repos.push(home.join("Desktop").join("Projects").join("Peripheral Pretender"));
    }
    candidate_repos.push(PathBuf::from("/vault/Projects/Peripheral Pretender"));
    candidate_repos.push(PathBuf::from(r"C:\Users\Black Mamba\Desktop\Projects\Peripheral Pretender"));
    candidate_repos.push(PathBuf::from(r"E:\pp-wt\jac-renode"));

    let Some(repo) = candidate_repos.into_iter().find(|p| {
        p.join("tools").join("pp_web").join("boards").is_dir() || p.join("boards").is_dir()
    }) else {
        return HashMap::new();
    };
    scan_sim_board_map_in_repo(&repo)
}

fn catalog_cache_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".jac")
        .join("microchip_catalog_cache.json")
}

/// Parse all `<atmel:device ... core="...">...</atmel:device>` entries from Microchip's `index.idx` XML.
pub fn parse_microchip_index_xml(xml: &str, sim_boards: &HashMap<String, Vec<String>>) -> Vec<MicrochipDevice> {
    let re_dev = Regex::new(
        r#"(?s)<atmel:device\b[^>]*name="([^"]+)"[^>]*family="([^"]+)"[^>]*core="([^"]+)"[^>]*>(.*?)</atmel:device>"#,
    )
    .expect("valid dev regex");
    let re_desc = Regex::new(r"(?s)<atmel:description>(.*?)</atmel:description>").expect("desc regex");
    let re_book = Regex::new(r#"<atmel:book\b[^>]*name="(https?://[^"]+)"[^>]*title="([^"]*)""#).expect("book regex");
    let re_tc = Regex::new(r#"<atmel:toolchain\b[^>]*component="([^"]+)""#).expect("tc regex");

    let mut by_name: HashMap<String, (u8, MicrochipDevice)> = HashMap::new();

    for cap in re_dev.captures_iter(xml) {
        let name = cap[1].trim().to_string();
        let family = cap[2].trim().to_string();
        let core = cap[3].trim().to_string();
        let body = &cap[4];

        // Skip generic ARM reference placeholders (`ARMCM0`, etc.)
        if family.starts_with("ARM Cortex ") || family.starts_with("ARM ") || family.starts_with("ARMv") {
            continue;
        }

        let desc = re_desc
            .captures(body)
            .map(|c| strip_html(&c[1]))
            .unwrap_or_default();

        // Pick best datasheet URL: direct https ww1.microchip.com .pdf > any .pdf > Datasheet page
        let mut best_url: Option<(u8, String)> = None;
        for bc in re_book.captures_iter(body) {
            let url = bc[1].to_string();
            let title_lc = bc[2].to_ascii_lowercase();
            let url_lc = url.to_ascii_lowercase();
            let rank = if url_lc.ends_with(".pdf") && url_lc.contains("ww1.microchip.com") && !title_lc.contains("errata") {
                4
            } else if url_lc.ends_with(".pdf") && !title_lc.contains("errata") {
                3
            } else if title_lc.contains("datasheet") || title_lc.contains("data sheet") {
                2
            } else if title_lc.contains("device page") {
                1
            } else {
                0
            };
            if rank > 0 && best_url.as_ref().map_or(true, |(r, _)| rank > *r) {
                best_url = Some((rank, url));
            }
        }

        let mut toolchains: Vec<String> = Vec::new();
        for tc in re_tc.captures_iter(body) {
            let s = tc[1].to_string();
            if !toolchains.contains(&s) {
                toolchains.push(s);
            }
        }

        let profile = power_profile_for(&family, &name, &core);
        let (flash_kb, sram_kb, mhz, pins) = decode_specs(&name, &desc, &profile);
        let key_u = name.to_ascii_uppercase();
        let boards = sim_boards.get(&key_u).cloned().unwrap_or_default();

        let quality: u8 = (if !desc.is_empty() { 2 } else { 0 })
            + best_url.as_ref().map(|(r, _)| *r).unwrap_or(0)
            + (if !toolchains.is_empty() { 1 } else { 0 });

        let dev = MicrochipDevice {
            name: name.clone(),
            family,
            core,
            arch_group: profile.arch_group.clone(),
            flash_kb,
            sram_kb,
            mhz,
            pins,
            description: desc,
            datasheet_url: best_url.map(|(_, u)| u),
            toolchains,
            active_ua_mhz: profile.active_ua_mhz,
            sleep_ua: profile.sleep_ua,
            deep_sleep_na: profile.deep_sleep_na,
            vdd_range: format!("{:.2}V–{:.2}V", profile.vdd_min, profile.vdd_max),
            low_power_tech: profile.low_power_tech.clone(),
            dev_kit_hint: profile.dev_kit_hint.clone(),
            sim_boards: boards,
        };

        let replace = by_name.get(&key_u).map_or(true, |(old_q, _)| quality > *old_q);
        if replace {
            by_name.insert(key_u, (quality, dev));
        }
    }

    let mut out: Vec<MicrochipDevice> = by_name.into_values().map(|(_, d)| d).collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Load (or build & cache) the complete Microchip device catalog (~3,790 parts).
pub fn load_catalog() -> &'static [MicrochipDevice] {
    CATALOG_MEM.get_or_init(|| {
        let sim_map = scan_sim_board_map();
        let sim_cnt = sim_map.len();
        let idx_path = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".mchp_packs")
            .join("index.idx");
        let idx_size = std::fs::metadata(&idx_path).map(|m| m.len()).unwrap_or(0);
        let cache_p = catalog_cache_path();

        if idx_size > 0 {
            if let Ok(raw) = std::fs::read_to_string(&cache_p) {
                if let Ok(cached) = serde_json::from_str::<CachedCatalog>(&raw) {
                    if cached.index_size_bytes == idx_size
                        && cached.sim_board_count == sim_cnt
                        && !cached.devices.is_empty()
                    {
                        return cached.devices;
                    }
                }
            }
            if let Ok(xml) = std::fs::read_to_string(&idx_path) {
                let devices = parse_microchip_index_xml(&xml, &sim_map);
                if !devices.is_empty() {
                    if let Some(parent) = cache_p.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Ok(json) = serde_json::to_string(&CachedCatalog {
                        index_size_bytes: idx_size,
                        sim_board_count: sim_cnt,
                        devices: devices.clone(),
                    }) {
                        let _ = std::fs::write(&cache_p, json);
                    }
                    return devices;
                }
            }
        }
        Vec::new()
    })
}

/// Search & rank Microchip parts by parametric specs + lowest power.
pub fn search_parts<'a>(catalog: &'a [MicrochipDevice], q: &PartQuery) -> Vec<&'a MicrochipDevice> {
    let query_lc = q.query.trim().to_ascii_lowercase();
    let query_tokens: Vec<&str> = query_lc.split_whitespace().collect();
    let arch_lc = q.arch_group.as_deref().unwrap_or("").trim().to_ascii_lowercase();
    let periphs: Vec<String> = q
        .peripherals
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let mut matches: Vec<&'a MicrochipDevice> = catalog
        .iter()
        .filter(|d| {
            if q.only_sim_ready && d.sim_boards.is_empty() {
                return false;
            }
            if q.only_ultra_low_power && (d.sleep_ua > 1.25 || d.active_ua_mhz > 145.0) {
                return false;
            }
            if !arch_lc.is_empty() && arch_lc != "all" {
                let ag = d.arch_group.to_ascii_lowercase();
                let core_lc = d.core.to_ascii_lowercase();
                if !ag.contains(&arch_lc) && !core_lc.contains(&arch_lc) {
                    return false;
                }
            }
            if let Some(min_f) = q.min_flash_kb {
                if d.flash_kb.unwrap_or(0) < min_f {
                    return false;
                }
            }
            if let Some(min_s) = q.min_sram_kb {
                if d.sram_kb.unwrap_or(0) < min_s {
                    return false;
                }
            }
            if let Some(min_p) = q.min_pins {
                if d.pins.unwrap_or(0) < min_p {
                    return false;
                }
            }
            if let Some(max_p) = q.max_pins {
                if let Some(p) = d.pins {
                    if p > max_p {
                        return false;
                    }
                }
            }
            let hay = format!(
                "{} {} {} {} {} {} {}",
                d.name, d.family, d.core, d.arch_group, d.description, d.low_power_tech, d.dev_kit_hint
            )
            .to_ascii_lowercase();
            for p in &periphs {
                if !hay.contains(p.as_str()) {
                    return false;
                }
            }
            if !query_tokens.is_empty() {
                let all_hit = query_tokens.iter().all(|tok| hay.contains(tok));
                if !all_hit {
                    return false;
                }
            }
            true
        })
        .collect();

    let sort_mode = q.sort_by.trim().to_ascii_lowercase();
    match sort_mode.as_str() {
        "flash" => matches.sort_by(|a, b| {
            b.flash_kb
                .unwrap_or(0)
                .cmp(&a.flash_kb.unwrap_or(0))
                .then_with(|| power_rank_score(a).total_cmp(&power_rank_score(b)))
        }),
        "speed" | "mhz" => matches.sort_by(|a, b| {
            b.mhz
                .unwrap_or(0)
                .cmp(&a.mhz.unwrap_or(0))
                .then_with(|| power_rank_score(a).total_cmp(&power_rank_score(b)))
        }),
        "name" => matches.sort_by(|a, b| a.name.cmp(&b.name)),
        _ => {
            // Default: lowest power first (tie-break by Renode simulator availability, then Flash)
            matches.sort_by(|a, b| {
                power_rank_score(a)
                    .total_cmp(&power_rank_score(b))
                    .then_with(|| b.sim_boards.len().cmp(&a.sim_boards.len()))
                    .then_with(|| b.flash_kb.unwrap_or(0).cmp(&a.flash_kb.unwrap_or(0)))
                    .then_with(|| a.name.cmp(&b.name))
            });
        }
    }

    let lim = if q.limit == 0 { 15 } else { q.limit.min(100) };
    matches.truncate(lim);
    matches
}

/// Find the closest matching device in the catalog by exact or fuzzy name.
pub fn find_device_by_name<'a>(catalog: &'a [MicrochipDevice], query: &str) -> Option<&'a MicrochipDevice> {
    let q = query.trim().to_ascii_uppercase();
    if q.is_empty() {
        return None;
    }
    let q_no_at = q.strip_prefix("AT").unwrap_or(&q);
    if let Some(exact) = catalog.iter().find(|d| {
        let u = d.name.to_ascii_uppercase();
        u == q || u.strip_prefix("AT").unwrap_or(&u) == q_no_at
    }) {
        return Some(exact);
    }
    // Prefix or substring fallback
    catalog
        .iter()
        .find(|d| d.name.to_ascii_uppercase().starts_with(&q))
        .or_else(|| catalog.iter().find(|d| d.name.to_ascii_uppercase().contains(q_no_at)))
}

/// Find the best lower-power alternatives for a target Microchip device:
/// 1. Direct drop-in LF / XLP variant if one exists (e.g. `PIC16F18446` -> `PIC16LF18446`).
/// 2. Lower-power family upgrades matching similar Flash / pin envelope (e.g. `ATSAMD21G18A` ->
///    `ATSAML21G18B`, `ATSAML10E16A`, `PIC32CM5164LE00048`).
pub fn find_lower_power_alternatives<'a>(
    catalog: &'a [MicrochipDevice],
    base: &'a MicrochipDevice,
    max_results: usize,
) -> Vec<&'a MicrochipDevice> {
    let mut picks: Vec<&'a MicrochipDevice> = Vec::new();
    let base_u = base.name.to_ascii_uppercase();
    let base_score = power_rank_score(base);

    // 1. Direct LF twin (PIC16F -> PIC16LF, PIC18F -> PIC18LF, PIC12F -> PIC12LF)
    for (from, to) in [("PIC16F", "PIC16LF"), ("PIC18F", "PIC18LF"), ("PIC12F", "PIC12LF")] {
        if let Some(rest) = base_u.strip_prefix(from) {
            let lf_name = format!("{to}{rest}");
            if let Some(twin) = find_device_by_name(catalog, &lf_name) {
                picks.push(twin);
            }
        }
    }

    // 2. Family migration targets from official Microchip power profile
    let profile = power_profile_for(&base.family, &base.name, &base.core);
    let min_flash = base.flash_kb.map(|f| (f / 2).max(16));
    for target_fam in &profile.lower_power_families {
        let tf_lc = target_fam.to_ascii_lowercase();
        let mut cands: Vec<&'a MicrochipDevice> = catalog
            .iter()
            .filter(|d| {
                d.name != base.name
                    && d.family.to_ascii_lowercase().starts_with(&tf_lc)
                    && power_rank_score(d) < base_score
            })
            .collect();
        cands.sort_by(|a, b| {
            // Prefer matching pin count & >= half Flash + Renode sim readiness + lowest power
            let a_pin_diff = a.pins.zip(base.pins).map(|(x, y)| x.abs_diff(y)).unwrap_or(32);
            let b_pin_diff = b.pins.zip(base.pins).map(|(x, y)| x.abs_diff(y)).unwrap_or(32);
            let a_flash_ok = min_flash.map_or(true, |mf| a.flash_kb.unwrap_or(0) >= mf);
            let b_flash_ok = min_flash.map_or(true, |mf| b.flash_kb.unwrap_or(0) >= mf);
            b_flash_ok
                .cmp(&a_flash_ok)
                .then_with(|| b.sim_boards.len().cmp(&a.sim_boards.len()))
                .then_with(|| a_pin_diff.cmp(&b_pin_diff))
                .then_with(|| power_rank_score(a).total_cmp(&power_rank_score(b)))
        });
        for c in cands.into_iter().take(2) {
            if !picks.iter().any(|p| p.name == c.name) {
                picks.push(c);
            }
        }
    }

    // 3. Fallback: strictly lower-power parts in the same architecture group
    if picks.len() < max_results {
        let mut same_arch: Vec<&'a MicrochipDevice> = catalog
            .iter()
            .filter(|d| {
                d.name != base.name
                    && d.arch_group == base.arch_group
                    && power_rank_score(d) < base_score
            })
            .collect();
        same_arch.sort_by(|a, b| {
            power_rank_score(a)
                .total_cmp(&power_rank_score(b))
                .then_with(|| b.sim_boards.len().cmp(&a.sim_boards.len()))
        });
        for c in same_arch {
            if picks.len() >= max_results {
                break;
            }
            if !picks.iter().any(|p| p.name == c.name) {
                picks.push(c);
            }
        }
    }

    picks.truncate(max_results.max(1));
    picks
}

/// Format a crisp Markdown comparison table for Plato/Inkling Chat tool responses.
pub fn format_power_comparison_report(
    base: &MicrochipDevice,
    alternatives: &[&MicrochipDevice],
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "### Microchip Low-Power Migration Report for `{}`\n",
        base.name
    ));
    out.push_str(&format!(
        "- **Baseline:** `{}` ({} · {} · Flash: {} · SRAM: {} · Pins: {})\n",
        base.name,
        base.family,
        base.core,
        base.flash_kb.map(|k| format!("{k} KB")).unwrap_or_else(|| "—".into()),
        base.sram_kb.map(|k| format!("{k} KB")).unwrap_or_else(|| "—".into()),
        base.pins.map(|p| format!("{p}")).unwrap_or_else(|| "—".into()),
    ));
    out.push_str(&format!(
        "- **Baseline Power:** `{:.0} µA/MHz` active · `{:.2} µA` sleep/standby · `{:.0} nA` deep sleep · `{}`\n",
        base.active_ua_mhz, base.sleep_ua, base.deep_sleep_na, base.vdd_range
    ));
    if !base.sim_boards.is_empty() {
        out.push_str(&format!(
            "- **Live in JAC Renode Simulator:** {}\n",
            base.sim_boards.join(", ")
        ));
    }
    out.push_str("\n| Device | Family / Core | Flash / RAM | Active (µA/MHz) | Sleep (µA) | Deep Sleep | Sleep Savings | Microchip Dev Kit / JAC Sim |\n");
    out.push_str("|---|---|---|---:|---:|---:|---:|---|\n");

    let push_row = |buf: &mut String, d: &MicrochipDevice, is_base: bool| {
        let savings = if is_base || base.sleep_ua <= 0.001 {
            "Baseline".to_string()
        } else {
            let pct = ((base.sleep_ua - d.sleep_ua) / base.sleep_ua) * 100.0;
            if pct >= 0.5 {
                format!("-{pct:.0}%")
            } else {
                format!("+{:.0}%", -pct)
            }
        };
        let flash_ram = format!(
            "{} / {}",
            d.flash_kb.map(|k| format!("{k}KB")).unwrap_or_else(|| "—".into()),
            d.sram_kb.map(|k| format!("{k}KB")).unwrap_or_else(|| "—".into()),
        );
        let kit = if !d.sim_boards.is_empty() {
            format!("**JAC Sim Ready:** {}", d.sim_boards[0])
        } else {
            d.dev_kit_hint.clone()
        };
        let ds_str = if d.deep_sleep_na >= 1000.0 {
            format!("{:.2} µA", d.deep_sleep_na / 1000.0)
        } else {
            format!("{:.0} nA", d.deep_sleep_na)
        };
        buf.push_str(&format!(
            "| `{}`{} | {} ({}) | {} | {:.0} | {:.2} | {} | {} | {} |\n",
            d.name,
            if is_base { " *(ref)*" } else { "" },
            d.family,
            d.core,
            flash_ram,
            d.active_ua_mhz,
            d.sleep_ua,
            ds_str,
            savings,
            kit
        ));
    };

    push_row(&mut out, base, true);
    for alt in alternatives {
        push_row(&mut out, alt, false);
    }

    if let Some(best) = alternatives.first() {
        out.push_str(&format!(
            "\n**Top Lowest-Power Pick:** `{}` ({}) — {}\n",
            best.name, best.vdd_range, best.low_power_tech
        ));
        if let Some(url) = &best.datasheet_url {
            out.push_str(&format!("- Datasheet: `{url}` (use `jac__open_datasheet` to view natively inside JAC)\n"));
        }
    }
    out
}

/// Format a parametric search table for Chat tool responses.
pub fn format_search_report(q: &PartQuery, results: &[&MicrochipDevice], total_catalog: usize) -> String {
    if results.is_empty() {
        return format!(
            "No Microchip parts matched query `{}` across {total_catalog} indexed devices. Try relaxing Flash/pin or peripheral filters.",
            q.query
        );
    }
    let mut out = format!(
        "### Microchip Part Search ({} shown of {total_catalog} indexed DFP devices, sorted by `{}`)\n\n",
        results.len(),
        if q.sort_by.is_empty() { "lowest_power" } else { &q.sort_by }
    );
    out.push_str("| Device | Family / Core | Flash / RAM / Pins | Active (µA/MHz) | Sleep (µA) | Deep Sleep | Low-Power Tech | JAC Sim / Dev Kit |\n");
    out.push_str("|---|---|---|---:|---:|---:|---|---|\n");
    for d in results {
        let specs = format!(
            "{} / {} / {}p",
            d.flash_kb.map(|k| format!("{k}KB")).unwrap_or_else(|| "—".into()),
            d.sram_kb.map(|k| format!("{k}KB")).unwrap_or_else(|| "—".into()),
            d.pins.map(|p| p.to_string()).unwrap_or_else(|| "—".into()),
        );
        let ds_str = if d.deep_sleep_na >= 1000.0 {
            format!("{:.2} µA", d.deep_sleep_na / 1000.0)
        } else {
            format!("{:.0} nA", d.deep_sleep_na)
        };
        let kit = if !d.sim_boards.is_empty() {
            format!("**Sim:** {}", d.sim_boards[0])
        } else {
            d.dev_kit_hint.clone()
        };
        out.push_str(&format!(
            "| `{}` | {} ({}) | {} | {:.0} | {:.2} | {} | {} | {} |\n",
            d.name, d.family, d.core, specs, d.active_ua_mhz, d.sleep_ua, ds_str, d.low_power_tech, kit
        ));
    }
    out
}

/// Verify that `index.idx` exists (for diagnostics).
pub fn index_path_if_present() -> Option<PathBuf> {
    let p = dirs::home_dir()?.join(".mchp_packs").join("index.idx");
    if p.is_file() { Some(p) } else { None }
}

#[derive(Debug, Clone, Copy)]
pub struct BatteryPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub mah: f64,
    pub nominal_v: f64,
    pub usable_factor: f64,
    /// Approximate equivalent continuous self-discharge current in µA.
    pub self_discharge_ua: f64,
}

pub const BATTERY_PRESETS: &[BatteryPreset] = &[
    BatteryPreset {
        id: "cr2032",
        label: "CR2032 Coin (225 mAh · 3.0V)",
        mah: 225.0,
        nominal_v: 3.0,
        usable_factor: 0.85,
        self_discharge_ua: 0.25,
    },
    BatteryPreset {
        id: "cr2450",
        label: "CR2450 Coin (620 mAh · 3.0V)",
        mah: 620.0,
        nominal_v: 3.0,
        usable_factor: 0.85,
        self_discharge_ua: 0.65,
    },
    BatteryPreset {
        id: "2xaaa",
        label: "2×AAA Alkaline (1100 mAh · 3.0V)",
        mah: 1100.0,
        nominal_v: 3.0,
        usable_factor: 0.85,
        self_discharge_ua: 2.5,
    },
    BatteryPreset {
        id: "2xaa",
        label: "2×AA Alkaline (2500 mAh · 3.0V)",
        mah: 2500.0,
        nominal_v: 3.0,
        usable_factor: 0.85,
        self_discharge_ua: 5.5,
    },
    BatteryPreset {
        id: "lipo500",
        label: "LiPo Pouch (500 mAh · 3.7V)",
        mah: 500.0,
        nominal_v: 3.7,
        usable_factor: 0.90,
        self_discharge_ua: 14.0,
    },
    BatteryPreset {
        id: "18650",
        label: "18650 Li-Ion (3000 mAh · 3.7V)",
        mah: 3000.0,
        nominal_v: 3.7,
        usable_factor: 0.90,
        self_discharge_ua: 45.0,
    },
    BatteryPreset {
        id: "er14505",
        label: "ER14505 Li-SOCl2 (2400 mAh · 3.6V)",
        mah: 2400.0,
        nominal_v: 3.6,
        usable_factor: 0.90,
        self_discharge_ua: 2.2,
    },
];

pub fn find_battery_preset(name_or_id: &str) -> BatteryPreset {
    let q = name_or_id.trim().to_ascii_lowercase();
    for b in BATTERY_PRESETS {
        if b.id == q || b.label.to_ascii_lowercase().contains(&q) && !q.is_empty() {
            return *b;
        }
    }
    if q.contains("lipo") {
        return BATTERY_PRESETS[4];
    }
    if q.contains("18650") || q.contains("li-ion") || q.contains("liion") {
        return BATTERY_PRESETS[5];
    }
    if q.contains("socl") || q.contains("meter") {
        return BATTERY_PRESETS[6];
    }
    if q.contains("aaa") {
        return BATTERY_PRESETS[2];
    }
    if q.contains("aa") {
        return BATTERY_PRESETS[3];
    }
    BATTERY_PRESETS[0] // CR2032 default
}

#[derive(Debug, Clone)]
pub struct PowerWorkload {
    pub battery_label: String,
    pub battery_mah: f64,
    pub usable_factor: f64,
    pub self_discharge_ua: f64,
    pub active_mhz: f64,
    pub active_ms: f64,
    pub period_s: f64,
    pub deep_sleep: bool,
    pub external_active_ma: f64,
    pub external_sleep_ua: f64,
}

impl Default for PowerWorkload {
    fn default() -> Self {
        let cr = BATTERY_PRESETS[0];
        Self {
            battery_label: cr.label.into(),
            battery_mah: cr.mah,
            usable_factor: cr.usable_factor,
            self_discharge_ua: cr.self_discharge_ua,
            active_mhz: 12.0,
            active_ms: 5.0,
            period_s: 10.0,
            deep_sleep: false,
            external_active_ma: 0.0,
            external_sleep_ua: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PowerBudgetRow {
    pub device_name: String,
    pub family: String,
    pub core: String,
    pub effective_mhz: f64,
    pub active_ma: f64,
    pub sleep_ua: f64,
    pub avg_ua: f64,
    pub active_share_pct: f64,
    pub sleep_share_pct: f64,
    pub battery_hours: f64,
    pub battery_days: f64,
    pub battery_years: f64,
    pub sim_board: Option<String>,
}

/// Compute realistic battery life & power breakdown for one Microchip device under `workload`.
pub fn estimate_power_budget(dev: &MicrochipDevice, w: &PowerWorkload) -> PowerBudgetRow {
    let max_mhz = dev.mhz.unwrap_or(48).max(1) as f64;
    let eff_mhz = w.active_mhz.clamp(0.1, max_mhz);
    let period_ms = (w.period_s.max(0.001)) * 1000.0;
    let duty = (w.active_ms.max(0.0) / period_ms).clamp(0.0, 1.0);

    let mcu_active_ua = (dev.active_ua_mhz as f64) * eff_mhz;
    let active_ua = mcu_active_ua + w.external_active_ma.max(0.0) * 1000.0;
    let mcu_sleep_ua = if w.deep_sleep {
        (dev.deep_sleep_na as f64) / 1000.0
    } else {
        dev.sleep_ua as f64
    };
    let sleep_ua = mcu_sleep_ua + w.external_sleep_ua.max(0.0);

    let active_contrib = duty * active_ua;
    let sleep_contrib = (1.0 - duty) * sleep_ua;
    let avg_ua = (active_contrib + sleep_contrib + w.self_discharge_ua.max(0.0)).max(0.01);

    let active_share_pct = (active_contrib / avg_ua) * 100.0;
    let sleep_share_pct = (sleep_contrib / avg_ua) * 100.0;

    let usable_uah = w.battery_mah.max(1.0) * w.usable_factor.clamp(0.5, 1.0) * 1000.0;
    let battery_hours = usable_uah / avg_ua;
    let battery_days = battery_hours / 24.0;
    let battery_years = battery_days / 365.25;

    PowerBudgetRow {
        device_name: dev.name.clone(),
        family: dev.family.clone(),
        core: dev.core.clone(),
        effective_mhz: eff_mhz,
        active_ma: active_ua / 1000.0,
        sleep_ua,
        avg_ua,
        active_share_pct,
        sleep_share_pct,
        battery_hours,
        battery_days,
        battery_years,
        sim_board: dev.sim_boards.first().cloned(),
    }
}

pub fn format_duration_human(days: f64) -> String {
    if days >= 730.0 {
        format!("{:.1} yrs", days / 365.25)
    } else if days >= 60.0 {
        format!("{:.1} mos", days / 30.44)
    } else if days >= 2.0 {
        format!("{:.1} days", days)
    } else {
        format!("{:.1} hrs", days * 24.0)
    }
}

/// Format a GFM Markdown Battery-Life & Power-Budget comparison table across candidate MCUs.
pub fn format_power_budget_report(
    w: &PowerWorkload,
    rows: &[PowerBudgetRow],
    baseline_name: Option<&str>,
) -> String {
    if rows.is_empty() {
        return "No matching Microchip devices found to evaluate in the power-budget calculator.".into();
    }
    let duty_pct = (w.active_ms / (w.period_s.max(0.001) * 1000.0) * 100.0).clamp(0.0, 100.0);
    let base_days = baseline_name
        .and_then(|bn| rows.iter().find(|r| r.device_name.eq_ignore_ascii_case(bn)))
        .or_else(|| rows.first())
        .map(|r| r.battery_days)
        .unwrap_or(1.0)
        .max(0.0001);

    let mut out = format!(
        "### Battery-Life & Power-Budget Comparison\n\
         - **Battery:** {} (`{:.0} mAh`, `{:.0}%` usable, `{:.2} µA` self-discharge)\n\
         - **Workload:** Wake `{:.1} ms` @ `{:.1} MHz` every `{:.2} s` (`{:.3}%` duty cycle) · Sleep mode: `{}`",
        w.battery_label,
        w.battery_mah,
        w.usable_factor * 100.0,
        w.self_discharge_ua,
        w.active_ms,
        w.active_mhz,
        w.period_s,
        duty_pct,
        if w.deep_sleep { "Deep Sleep / Backup" } else { "Standby / Retention" },
    );
    if w.external_active_ma > 0.0 || w.external_sleep_ua > 0.0 {
        out.push_str(&format!(
            " · External load: `+{:.2} mA` wake / `+{:.2} µA` sleep",
            w.external_active_ma, w.external_sleep_ua
        ));
    }
    out.push_str("\n\n| Device | Family | Active (mA) | Sleep (µA) | Avg (µA) | Active / Sleep % | Est. Battery Life | vs Baseline |\n");
    out.push_str("|---|---|---:|---:|---:|---:|---:|---:|\n");

    for r in rows {
        let is_base = baseline_name.is_some_and(|bn| r.device_name.eq_ignore_ascii_case(bn));
        let mult = r.battery_days / base_days;
        let mult_s = if is_base {
            "Baseline".into()
        } else if mult >= 1.05 {
            format!("**{mult:.2}× longer**")
        } else if mult <= 0.95 {
            format!("{mult:.2}×")
        } else {
            "~1.0×".into()
        };
        out.push_str(&format!(
            "| `{}`{} | {} | {:.2} | {:.2} | {:.2} | {:.0}% / {:.0}% | **{}** | {} |\n",
            r.device_name,
            if is_base { " *(ref)*" } else { "" },
            r.family,
            r.active_ma,
            r.sleep_ua,
            r.avg_ua,
            r.active_share_pct,
            r.sleep_share_pct,
            format_duration_human(r.battery_days),
            mult_s
        ));
    }
    out
}

/// Helper for direct device-to-board ID lookup (returns the Renode board slug like `samd21_xpro`
/// if one is embedded in `sim_boards` as `Name [slug]`).
pub fn extract_sim_board_id(dev: &MicrochipDevice) -> Option<String> {
    let first = dev.sim_boards.first()?;
    if let Some((_, tail)) = first.rsplit_once('[') {
        if let Some(slug) = tail.strip_suffix(']') {
            return Some(slug.to_string());
        }
    }
    Some(first.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_power_budget_ranks_saml21_and_pic16lf_longer_than_samd21() {
        let sample_xml = r#"
        <atmel:device name="ATSAMD21G18A" family="SAMD21" core="Cortex-M0+" endian="Little-endian"></atmel:device>
        <atmel:device name="ATSAML21G18B" family="SAML21" core="Cortex-M0+" endian="Little-endian"></atmel:device>
        <atmel:device name="PIC16LF18446" family="PIC16F1xxxx" core="16Exxx" endian="Little-endian"></atmel:device>
        "#;
        let devs = parse_microchip_index_xml(sample_xml, &HashMap::new());
        let w = PowerWorkload::default(); // CR2032, 5ms @ 12MHz every 10s
        let d21 = estimate_power_budget(find_device_by_name(&devs, "ATSAMD21G18A").unwrap(), &w);
        let l21 = estimate_power_budget(find_device_by_name(&devs, "ATSAML21G18B").unwrap(), &w);
        let p16 = estimate_power_budget(find_device_by_name(&devs, "PIC16LF18446").unwrap(), &w);
        assert!(l21.battery_days > d21.battery_days * 2.0, "expected SAML21 >2x battery life vs SAMD21");
        assert!(p16.battery_days > l21.battery_days, "expected PIC16LF XLP even longer sleep life");
    }

    #[test]
    fn parses_xml_and_recommends_lower_power_sam_and_pic_alternatives() {
        let sample_xml = r#"
        <atmel:device name="ATSAMD21G18A" family="SAMD21" core="Cortex-M0+" endian="Little-endian">
          <atmel:description>ARM Cortex-M0+ microcontroller with 256KB Flash, 32KB SRAM, 48 MHz, 48-pin, ADC, I2C, USB</atmel:description>
          <atmel:book name="https://ww1.microchip.com/downloads/aemDocuments/documents/MCU32/ProductDocuments/DataSheets/SAM-D21-DataSheet.pdf" title="Datasheet"/>
        </atmel:device>
        <atmel:device name="ATSAML21G18B" family="SAML21" core="Cortex-M0+" endian="Little-endian">
          <atmel:description>ARM Cortex-M0+ ultra-low-power microcontroller with 256KB Flash, 40KB SRAM, 48 MHz, 48-pin, ADC, I2C, USB</atmel:description>
          <atmel:book name="https://ww1.microchip.com/downloads/aemDocuments/documents/MCU32/ProductDocuments/DataSheets/SAM-L21-DataSheet.pdf" title="Datasheet"/>
        </atmel:device>
        <atmel:device name="ATSAML10E16A" family="SAML10" core="Cortex-M23" endian="Little-endian">
          <atmel:description>ARM Cortex-M23 ultra-low-power microcontroller with 64KB Flash, 16KB SRAM, 32 MHz, 32-pin, ADC</atmel:description>
        </atmel:device>
        <atmel:device name="PIC16F18446" family="PIC16F1xxxx" core="16Exxx" endian="Little-endian">
          <atmel:description>PIC16F 8-bit MCU with 28KB Flash, 2KB SRAM, 20-pin, 12-bit ADC2</atmel:description>
        </atmel:device>
        <atmel:device name="PIC16LF18446" family="PIC16F1xxxx" core="16Exxx" endian="Little-endian">
          <atmel:description>PIC16LF XLP 8-bit MCU with 28KB Flash, 2KB SRAM, 20-pin, 12-bit ADC2</atmel:description>
        </atmel:device>
        "#;
        let devs = parse_microchip_index_xml(sample_xml, &HashMap::new());
        assert_eq!(devs.len(), 5);

        let samd21 = find_device_by_name(&devs, "SAMD21G18A").expect("found SAMD21G18A");
        let sam_alts = find_lower_power_alternatives(&devs, samd21, 5);
        assert!(
            sam_alts.iter().any(|d| d.name == "ATSAML21G18B"),
            "expected SAML21G18B as lower-power upgrade for SAMD21G18A"
        );
        assert!(sam_alts[0].sleep_ua < samd21.sleep_ua);

        let pic16f = find_device_by_name(&devs, "PIC16F18446").expect("found PIC16F18446");
        let pic_alts = find_lower_power_alternatives(&devs, pic16f, 3);
        assert_eq!(pic_alts[0].name, "PIC16LF18446", "expected drop-in LF XLP twin first");
    }

    #[test]
    fn loads_real_microchip_index_catalog_if_present() {
        if index_path_if_present().is_none() {
            return;
        }
        let cat = load_catalog();
        assert!(cat.len() >= 2500, "expected 3,000+ Microchip parts, got {}", cat.len());
        let samd = find_device_by_name(cat, "ATSAMD21G18A").expect("ATSAMD21G18A in real catalog");
        let alts = find_lower_power_alternatives(cat, samd, 5);
        assert!(!alts.is_empty(), "expected lower-power alternatives for SAMD21G18A");
        assert!(alts[0].sleep_ua < samd.sleep_ua);
    }

    #[test]
    fn scan_sim_board_map_reads_pp_web_board_json_and_aliases_at_prefix() {
        let dir = std::env::temp_dir().join(format!("jac_boards_test_{}", uuid::Uuid::new_v4()));
        let b1 = dir.join("tools").join("pp_web").join("boards").join("samd21_xpro");
        let b2 = dir.join("tools").join("pp_web").join("boards").join("pic32_board");
        std::fs::create_dir_all(&b1).unwrap();
        std::fs::create_dir_all(&b2).unwrap();
        std::fs::write(
            b1.join("board.json"),
            r#"{"id":"samd21_xpro","name":"SAM D21 Xplained Pro","device":"atsamd21j18a"}"#,
        )
        .unwrap();
        std::fs::write(
            b2.join("board.json"),
            r#"{"id":"pic32_board","name":"PIC32MX Test","device":"pic32mx795f512l"}"#,
        )
        .unwrap();

        let map = scan_sim_board_map_in_repo(&dir);
        assert_eq!(
            map.get("ATSAMD21J18A").map(|v| v.as_slice()),
            Some(&["SAM D21 Xplained Pro [samd21_xpro]".to_string()][..])
        );
        assert_eq!(
            map.get("SAMD21J18A").map(|v| v.as_slice()),
            Some(&["SAM D21 Xplained Pro [samd21_xpro]".to_string()][..])
        );
        assert_eq!(
            map.get("PIC32MX795F512L").map(|v| v.as_slice()),
            Some(&["PIC32MX Test [pic32_board]".to_string()][..])
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
