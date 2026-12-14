//! Structured PCB Design-Rule Knowledge Base & Deterministic Board Auditor.
//!
//! Adapted from the MIT-licensed 30-rule catalog in `pyl312/pcb-knowledge-agent`
//! (power, MCU minimum system, and USB interface guidelines) and paired with
//! deterministic geometry/netlist checks so JAC injects constraints pre-layout
//! and verifies actual board coordinates post-layout.

use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
pub struct PcbRule {
    pub id: &'static str,
    pub scene: &'static str,
    pub priority: &'static str,
    pub tags: &'static [&'static str],
    pub rule: &'static str,
    pub good: &'static str,
    pub bad: &'static str,
    pub check: &'static str,
    pub prompt_snippet: &'static str,
}

pub const PCB_RULES: &[PcbRule] = &[
    // ==================== POWER (14) ====================
    PcbRule {
        id: "power-decoupling-001",
        scene: "power",
        priority: "high",
        tags: &["decoupling", "capacitor", "vdd", "vcc", "power", "bypass", "100nf"],
        rule: "Place a 100 nF ceramic decoupling capacitor within 3 mm of every IC power pin (VDD/VCC), with power flowing through the cap pad first before entering the pin and a short GND return via.",
        good: "0402/0603 100 nF X7R cap placed <= 2-3 mm from VDD pin, stub < 1 mm, GND pad tied directly to GND plane via dedicated via.",
        bad: "Decoupling caps grouped together > 8 mm away or routed on the far side of the board with long narrow GND traces.",
        check: "Measure Euclidean distance from each power-rail decoupling cap pad to its IC VDD pin (<= 3 mm ideal, warn > 5 mm).",
        prompt_snippet: "[power-decoupling-001] Place 100nF bypass cap <=3mm from every IC VDD pin; route power->cap->pin with short GND via.",
    },
    PcbRule {
        id: "power-ldo-io-cap-001",
        scene: "power",
        priority: "high",
        tags: &["ldo", "regulator", "capacitor", "vin", "vout", "ams1117", "power"],
        rule: "Every LDO must have both an input capacitor (typically >= 10 uF + 100 nF) and an output capacitor (typically 10-22 uF + 100 nF) within 5 mm of VIN/VOUT pins, meeting datasheet capacitance and ESR bounds.",
        good: "10 uF + 100 nF ceramics placed right beside LDO VIN and VOUT pins sharing a tight local GND island with multiple GND vias.",
        bad: "Omitting the LDO output cap or placing it > 10 mm away, causing output oscillation or brownouts.",
        check: "Verify LDO VIN and VOUT each connect to >= 1 bulk cap and decoupling cap within 5 mm.",
        prompt_snippet: "[power-ldo-io-cap-001] LDO requires VIN (>=10uF+100nF) and VOUT (10-22uF+100nF) caps within 5mm of pins.",
    },
    PcbRule {
        id: "power-output-cap-esr-001",
        scene: "power",
        priority: "medium",
        tags: &["ldo", "esr", "ceramic", "tantalum", "stability", "capacitor", "power"],
        rule: "Check LDO/regulator output capacitor ESR stability requirements: legacy LDOs (e.g. AMS1117) need 0.1-2 ohm ESR (tantalum or MLCC + small series resistor), while modern ceramic-stable LDOs accept low-ESR X5R/X7R MLCCs with voltage derating >= 2x.",
        good: "Use ceramic-stable LDO (e.g. AP2112K/ME6211) with X7R 10V+ MLCC, or match AMS1117 ESR window explicitly.",
        bad: "Using an undersized 6.3V Y5V MLCC on a 5V rail or an ultra-low-ESR MLCC on a non-ceramic-stable LDO.",
        check: "Verify LDO part supports ceramic output caps and cap voltage rating >= 2x rail voltage (X5R/X7R).",
        prompt_snippet: "[power-output-cap-esr-001] Match regulator ESR stability spec; use X5R/X7R caps rated >=2x working voltage.",
    },
    PcbRule {
        id: "power-dcdc-loop-001",
        scene: "power",
        priority: "high",
        tags: &["dcdc", "buck", "boost", "switching", "sw", "loop", "emi", "power"],
        rule: "Minimize the hot switching current loop (input cap -> high-side switch -> low-side switch/diode -> input cap GND) and keep the SW node copper compact; never route sensitive analog/clock traces beneath the inductor or SW node.",
        good: "Input MLCC placed immediately adjacent to VIN and PGND pins on the same layer; compact SW copper pour directly to inductor pad.",
        bad: "Sprawling SW trace routed across the board or input cap placed on the opposite side through a single via.",
        check: "Inspect buck/boost VIN cap -> IC -> PGND loop area and verify SW node has minimal copper area.",
        prompt_snippet: "[power-dcdc-loop-001] Keep DC-DC VIN-cap/IC/PGND hot loop tiny and SW node compact; keep clocks/analog away.",
    },
    PcbRule {
        id: "power-inductor-rating-001",
        scene: "power",
        priority: "medium",
        tags: &["inductor", "dcdc", "buck", "saturation", "isat", "irms", "power"],
        rule: "Choose shielded switching inductors with saturation current Isat >= 1.3-1.5x peak inductor current and RMS current rating >= 1.2x max load current.",
        good: "Shielded ferrite inductor with Isat >= 1.5x I_peak and low DCR placed tight to the SW pin.",
        bad: "Unshielded tiny signal inductor saturating under load, collapsing efficiency and radiating EMI.",
        check: "Verify BOM inductor Isat >= 1.3x peak current and shielded package for DC-DC converters.",
        prompt_snippet: "[power-inductor-rating-001] Use shielded DC-DC inductor with Isat >=1.3-1.5x peak current.",
    },
    PcbRule {
        id: "power-feedback-001",
        scene: "power",
        priority: "high",
        tags: &["feedback", "fb", "divider", "dcdc", "regulator", "vout", "power"],
        rule: "Place the regulator feedback (FB) resistor divider right next to the FB pin, route the sense trace from after the output capacitor, and keep the FB node short and away from the noisy SW/inductor node.",
        good: "FB divider resistors <= 3 mm from FB pin; sense trace routed cleanly away from inductor/SW to the output cap pad.",
        bad: "Long high-impedance FB trace running beside the SW node or beneath the inductor.",
        check: "Verify FB divider sits next to IC FB pin and does not cross SW or inductor footprint.",
        prompt_snippet: "[power-feedback-001] Place FB divider right at FB pin; sense post-output-cap and route away from SW/inductor.",
    },
    PcbRule {
        id: "power-enable-pin-001",
        scene: "power",
        priority: "medium",
        tags: &["enable", "en", "regulator", "ldo", "dcdc", "pullup", "power"],
        rule: "Never leave a regulator EN/SHDN pin floating: tie it through a pull-up/pull-down resistor (typically 10k-100k) or controlled MCU GPIO with defined default state.",
        good: "EN pulled up to VIN via 100k (or UVLO divider) so power-up state is deterministic.",
        bad: "EN pin left unconnected (floating), causing random brownouts or failure to start.",
        check: "Check every regulator EN/SHDN pin has an explicit net and resistor/tie.",
        prompt_snippet: "[power-enable-pin-001] Never leave regulator EN/SHDN floating; tie via 10k-100k pull-up/divider or MCU GPIO.",
    },
    PcbRule {
        id: "power-trace-width-001",
        scene: "power",
        priority: "high",
        tags: &["trace", "width", "current", "vbus", "3v3", "5v", "vcc", "power"],
        rule: "Size power traces for 1.5x max current (1 oz outer copper, ~10 C rise: >= 0.5 mm / 20 mil for 1 A, >= 1.25 mm / 50 mil for 2 A, >= 2.0 mm / 80 mil for 3 A; widen 1.5-2x on inner layers).",
        good: "Main 5V/3V3/VBUS rails routed >= 0.5 mm (20 mil) wide or as copper pours; signal traces 0.2-0.25 mm.",
        bad: "Routing main VBUS/3V3/5V supply rails with thin 0.15-0.25 mm signal traces.",
        check: "Check every track on power nets (VBUS, 5V, 3V3, VCC, VDD, VIN, VBAT) has width >= 0.35-0.5 mm.",
        prompt_snippet: "[power-trace-width-001] Route power rails >=0.5mm (20mil) for 1A, >=1.25mm for 2A (1.5x current margin); never use thin signal width.",
    },
    PcbRule {
        id: "power-via-current-001",
        scene: "power",
        priority: "medium",
        tags: &["via", "current", "power", "gnd", "stitching", "layer"],
        rule: "Use parallel vias when power rails change layers: one 0.3 mm drill via carries ~1 A (~0.5 A for 0.2 mm drill); provision 1.5x margin (e.g. >= 3x 0.3 mm vias for 2 A) distributed across the copper pour.",
        good: "2-3 parallel 0.3 mm drill vias wherever a high-current rail or GND return transitions layers.",
        bad: "Carrying 1.5-2 A through a single tiny 0.2 mm signal via.",
        check: "Count parallel vias on power-rail layer transitions against expected rail current.",
        prompt_snippet: "[power-via-current-001] Parallel power vias on layer changes (~1A per 0.3mm drill via, 1.5x safety margin).",
    },
    PcbRule {
        id: "power-ground-plane-001",
        scene: "power",
        priority: "high",
        tags: &["gnd", "ground", "plane", "pour", "return", "emi", "power"],
        rule: "Maintain a solid, unbroken GND reference plane (B.Cu pour on 2L boards, dedicated L2 plane on 4L boards) with stitching vias; avoid routing long slots that split return paths under high-speed signals.",
        good: "Continuous B.Cu GND copper pour (or 4L In1.Cu GND plane) with minimal jumpers on the GND layer.",
        bad: "No GND plane, or daisy-chaining GND with thin meandering traces across the board.",
        check: "Verify GND copper pour is enabled and unbroken beneath ICs, crystals, and USB traces.",
        prompt_snippet: "[power-ground-plane-001] Keep a solid continuous GND pour/plane (B.Cu on 2L, L2 on 4L) with short return vias.",
    },
    PcbRule {
        id: "power-thermal-pad-001",
        scene: "power",
        priority: "medium",
        tags: &["thermal", "heatsink", "exposed", "pad", "ep", "via", "ldo", "qfn", "power"],
        rule: "Connect exposed thermal pads (QFN/SOT-223/DPAK) to an enlarged copper pour with a grid of thermal vias (0.3 mm drill, ~1.0-1.2 mm pitch) stitching to the opposite-side GND/thermal copper.",
        good: "2x2 or 3x3 thermal via array under exposed pad stitched into B.Cu copper pour.",
        bad: "Leaving QFN/LDO thermal pad un-stitched with no copper heatsink area.",
        check: "Verify power regulators and QFN ICs have thermal copper pour and stitching vias on their exposed pad.",
        prompt_snippet: "[power-thermal-pad-001] Stitch exposed thermal pads (QFN/SOT-223) to B.Cu pour with 0.3mm thermal via grid.",
    },
    PcbRule {
        id: "power-input-protection-001",
        scene: "power",
        priority: "medium",
        tags: &["fuse", "ptc", "tvs", "esd", "surge", "input", "protection", "power"],
        rule: "Protect external power inputs (DC jack / VBUS / terminal block) with an input fuse (PTC resettable fuse rated ~1.5x normal current) and a TVS diode placed immediately at the entry connector.",
        good: "Connector -> PTC fuse -> TVS diode to GND -> bulk cap -> downstream regulator.",
        bad: "Feeding external barrel jack or USB VBUS straight into sensitive 3.3V/5V ICs with zero overcurrent or surge protection.",
        check: "Check external power entry has overcurrent (PTC/fuse) and transient (TVS) protection near connector.",
        prompt_snippet: "[power-input-protection-001] Place PTC fuse + TVS diode immediately after external power connector.",
    },
    PcbRule {
        id: "power-reverse-polarity-001",
        scene: "power",
        priority: "low",
        tags: &["reverse", "polarity", "diode", "schottky", "pmos", "battery", "power"],
        rule: "For user-wired DC/battery power inputs (barrel jack, screw terminal, header), include reverse-polarity protection via a low-Vf Schottky diode (low current) or P-MOSFET high-side circuit (low loss).",
        good: "Series Schottky diode or P-MOSFET reverse-polarity stage right after power input connector.",
        bad: "Unprotected screw terminal or 2-pin header directly feeding MCU/LDO.",
        check: "Verify non-keyed DC/battery inputs include reverse-polarity protection.",
        prompt_snippet: "[power-reverse-polarity-001] Add Schottky or P-MOSFET reverse-polarity protection on DC/battery inputs.",
    },
    PcbRule {
        id: "power-creepage-001",
        scene: "power",
        priority: "low",
        tags: &["creepage", "clearance", "high-voltage", "isolation", "mains", "power"],
        rule: "Maintain safe clearance and creepage between high-voltage (>= 48V / mains) and low-voltage logic circuits (IPC-2221 / IEC 62368; >= 2.5-4 mm for 230VAC, plus routing cutouts where needed).",
        good: "Physical isolation boundary with >= 3 mm clearance/creepage and no copper pours intruding under optocouplers.",
        bad: "Routing high-voltage nets at default 0.2 mm signal clearance next to MCU logic.",
        check: "Check high-voltage nets enforce dedicated clearance class and keepout from logic pours.",
        prompt_snippet: "[power-creepage-001] Enforce IPC-2221 clearance/creepage and keepout zones on >=48V or mains circuits.",
    },

    // ==================== MCU MINIMUM SYSTEM (8) ====================
    PcbRule {
        id: "mcu-decoupling-001",
        scene: "mcu",
        priority: "high",
        tags: &["mcu", "decoupling", "vdd", "vss", "100nf", "bulk", "bypass"],
        rule: "Every MCU VDD/VSS pin pair must have a dedicated 100 nF ceramic bypass cap placed <= 3 mm from the pin, plus one 4.7-10 uF bulk cap near the main VDD entry.",
        good: "One 100 nF cap per VDD pin <= 3 mm away + 4.7-10 uF bulk cap on the same side.",
        bad: "Sharing a single 100 nF cap across 4 VDD pins on opposite sides of a QFP/QFN package.",
        check: "Count MCU VDD pins vs. nearby 100 nF caps and verify each cap-to-pin distance <= 3-5 mm.",
        prompt_snippet: "[mcu-decoupling-001] Give every MCU VDD pin its own 100nF cap <=3mm away plus one 4.7-10uF bulk cap.",
    },
    PcbRule {
        id: "mcu-crystal-001",
        scene: "mcu",
        priority: "high",
        tags: &["mcu", "crystal", "xtal", "oscillator", "clock", "guard", "gnd"],
        rule: "Place the crystal (Y*) as close as possible to the MCU XTAL pins (trace length <= 5-8 mm), surround it with a GND guard ring stitched with vias, and keep all other signal/power traces out from underneath it.",
        good: "Crystal + load caps placed <= 4 mm from XTAL_IN/OUT with short symmetrical traces and clean GND reference.",
        bad: "Crystal placed > 12 mm away with long traces crossing power rails or missing GND shielding.",
        check: "Measure routed trace lengths from Y*/X* pads to MCU pins (target <= 5 mm, warn > 8 mm).",
        prompt_snippet: "[mcu-crystal-001] Place crystal <=5mm from MCU XTAL pins, symmetric traces, GND guard ring, no traces underneath.",
    },
    PcbRule {
        id: "mcu-crystal-load-001",
        scene: "mcu",
        priority: "high",
        tags: &["mcu", "crystal", "load", "capacitor", "cl", "pf", "oscillator"],
        rule: "Size crystal load capacitors using C1 = C2 = 2*(CL - C_stray) (typically C_stray ~ 3-5 pF; e.g. 12 pF crystal -> 15-18 pF NP0/C0G caps) and place them directly next to the crystal pads with short GND returns.",
        good: "Matched C0G/NP0 load caps calculated from crystal CL seated beside Y1 pads.",
        bad: "Omit load caps or arbitrarily drop 100 nF X7R caps onto a crystal.",
        check: "Verify crystal has two matched pF-range C0G/NP0 load caps tied to GND.",
        prompt_snippet: "[mcu-crystal-load-001] Compute crystal load caps C=2*(CL-Cstray) with NP0/C0G dielectric right beside crystal pads.",
    },
    PcbRule {
        id: "mcu-reset-001",
        scene: "mcu",
        priority: "high",
        tags: &["mcu", "reset", "nrst", "mclr", "rc", "pullup", "button"],
        rule: "Provide a reliable RC reset circuit on NRST/MCLR: 10 kOhm pull-up to VDD and 100 nF filter capacitor to GND placed close to the reset pin (plus optional tactile button across the cap, with series resistor if required by debugger/ICSCP).",
        good: "10k pull-up to 3V3 + 100 nF to GND near NRST/MCLR; short trace routed away from high-speed clocks.",
        bad: "Leaving NRST/MCLR floating or tying directly to VDD without a pull-up (blocking debugger reset).",
        check: "Verify MCU reset pin connects to pull-up resistor and 100 nF filter cap to GND.",
        prompt_snippet: "[mcu-reset-001] Wire MCU NRST/MCLR with 10k pull-up to VDD + 100nF filter cap to GND near the pin.",
    },
    PcbRule {
        id: "mcu-boot-001",
        scene: "mcu",
        priority: "medium",
        tags: &["mcu", "boot", "boot0", "strapping", "gpio", "pulldown"],
        rule: "Define all MCU boot/strapping pins (BOOT0, ESP32 GPIO0/GPIO2/EN, SAM/PIC32 config pins) via 10 kOhm pull-down/pull-up resistors rather than leaving them floating or hard-shorting without recovery access.",
        good: "BOOT0 pulled down via 10k resistor with optional tactile button/jumper to VDD for DFU.",
        bad: "Floating BOOT0 pin causing intermittent bootloader hangs.",
        check: "Check MCU boot/strapping pins have explicit 10k pull resistors.",
        prompt_snippet: "[mcu-boot-001] Tie MCU BOOT/strapping pins through 10k pull-up/pull-down (never floating).",
    },
    PcbRule {
        id: "mcu-swd-001",
        scene: "mcu",
        priority: "high",
        tags: &["mcu", "swd", "jtag", "icsp", "debug", "header", "programming"],
        rule: "Break out the debug/programming interface (SWDIO, SWCLK, NRST, GND, VREF/VDD or PIC ICSP PGD/PGC/MCLR/VDD/GND) to a standard keyed header or test pads with clear silkscreen pinout.",
        good: "Dedicated SWD/ICSP header with GND + VREF + SWDIO/SWCLK + NRST labeled on silkscreen.",
        bad: "Omitting debug header completely or forgetting GND/VREF reference pins.",
        check: "Verify board includes debug/programming header with data, clock, reset, VDD, and GND.",
        prompt_snippet: "[mcu-swd-001] Break out SWD/ICSP (SWDIO/SWCLK/NRST/VDD/GND) to labeled header or test pads.",
    },
    PcbRule {
        id: "mcu-analog-power-001",
        scene: "mcu",
        priority: "medium",
        tags: &["mcu", "vdda", "avdd", "adc", "analog", "ferrite", "filter"],
        rule: "Filter MCU analog supply (VDDA/AVDD/VREF+) from digital VDD using a ferrite bead (or 10 ohm resistor) + 1 uF and 100 nF bypass caps placed close to the VDDA pin.",
        good: "VDD -> ferrite bead -> VDDA with local 1 uF + 100 nF caps to GND.",
        bad: "Leaving VDDA/AVDD unconnected or noisy directly on a switching rail without filtering.",
        check: "Check VDDA/AVDD pin is powered, filtered, and locally decoupled.",
        prompt_snippet: "[mcu-analog-power-001] Filter MCU VDDA/AVDD from VDD via ferrite bead + 1uF/100nF local caps.",
    },
    PcbRule {
        id: "mcu-unused-pin-001",
        scene: "mcu",
        priority: "low",
        tags: &["mcu", "unused", "gpio", "floating", "nc"],
        rule: "Leave unused GPIOs explicitly marked NC in schematic (configure in firmware as analog input or pulled-down output); never tie unused outputs directly to VDD/GND without a resistor.",
        good: "Unused pins marked NC on schematic and documented for firmware pull/analog config.",
        bad: "Hard-shorting unused GPIO pins directly to GND/VDD where firmware could drive them opposite.",
        check: "Verify unused MCU pins are not hard-shorted to power rails.",
        prompt_snippet: "[mcu-unused-pin-001] Mark unused MCU GPIOs NC (configure in firmware); never hard-short GPIOs to VDD/GND.",
    },

    // ==================== USB INTERFACE (8) ====================
    PcbRule {
        id: "usb-cc-resistor-001",
        scene: "usb",
        priority: "high",
        tags: &["usb", "usb-c", "type-c", "cc1", "cc2", "5.1k", "sink", "ufp"],
        rule: "For any USB Type-C Sink/UFP device, connect BOTH CC1 and CC2 to GND through TWO SEPARATE 5.1 kOhm resistors (never shared, never floating), so USB-C hosts supply 5V in both cable orientations.",
        good: "CC1 -> R_cc1 (5.1k) -> GND and CC2 -> R_cc2 (5.1k) -> GND as two independent resistors.",
        bad: "Omitting CC resistors, leaving CC1/CC2 floating, or tying CC1 and CC2 together into a single 5.1k resistor.",
        check: "Verify USB-C connector CC1 and CC2 nets each connect to a separate 5.1k resistor to GND.",
        prompt_snippet: "[usb-cc-resistor-001] USB-C Sink MUST have two independent 5.1k pull-down resistors (CC1->5.1k->GND and CC2->5.1k->GND).",
    },
    PcbRule {
        id: "usb-diff-impedance-001",
        scene: "usb",
        priority: "high",
        tags: &["usb", "differential", "impedance", "90ohm", "d+", "d-", "stackup"],
        rule: "Route USB 2.0 D+/D- as a 90 ohm differential pair over a continuous, unsplit GND reference plane with trace width/spacing calculated from your PCB stackup.",
        good: "90 ohm coupled D+/D- pair routed over solid GND plane without crossing any plane splits.",
        bad: "Routing D+/D- with arbitrary wide spacing over a broken GND plane.",
        check: "Verify USB D+/D- have continuous GND reference beneath them and matched trace width/gap.",
        prompt_snippet: "[usb-diff-impedance-001] Route USB D+/D- as 90-ohm differential pair over an unbroken GND plane.",
    },
    PcbRule {
        id: "usb-diff-length-001",
        scene: "usb",
        priority: "high",
        tags: &["usb", "differential", "length", "skew", "matching", "d+", "d-"],
        rule: "Length-match USB D+ and D- within <= 0.15 mm (~6 mil) strict target (<= 0.5 mm acceptable for Full-Speed); compensate skew near the discontinuity and keep >= 2x gap clearance from neighboring signals.",
        good: "Total routed length delta |L(D+) - L(D-)| <= 0.15-0.5 mm with clean spacing from other nets.",
        bad: "D+ routed 3-10 mm longer than D- around unrelated parts.",
        check: "Sum copper track lengths on D+ and D- nets and flag skew > 0.5 mm (strict target <= 0.15 mm).",
        prompt_snippet: "[usb-diff-length-001] Match USB D+/D- routed length within <=0.15mm (strict) / <=0.5mm max; keep >=2x spacing from other nets.",
    },
    PcbRule {
        id: "usb-diff-routing-001",
        scene: "usb",
        priority: "medium",
        tags: &["usb", "differential", "routing", "via", "45deg", "d+", "d-"],
        rule: "Keep USB D+/D- on a single layer with 45-degree or curved bends (no 90-degree corners) and parallel coupling; if layer transitions are unavoidable, place symmetric paired vias with adjacent GND return vias.",
        good: "Single-layer parallel F.Cu routing using 45-degree corners from USB connector -> ESD -> MCU.",
        bad: "Asymmetric via transitions on one leg only or sharp 90-degree stubs splitting D+ and D-.",
        check: "Verify D+/D- stay parallel on same layer (or symmetric via pairs) without right-angle bends.",
        prompt_snippet: "[usb-diff-routing-001] Keep USB D+/D- parallel on one layer with 45-deg bends; pair vias symmetrically with GND return vias.",
    },
    PcbRule {
        id: "usb-esd-001",
        scene: "usb",
        priority: "high",
        tags: &["usb", "esd", "tvs", "usblc6", "protection", "d+", "d-", "vbus"],
        rule: "Place a low-capacitance USB ESD array (e.g. USBLC6-2SC6 / TPD2E001) on D+/D-/VBUS immediately adjacent to the USB connector in flow-through order (connector -> ESD -> MCU) with a short GND via.",
        good: "USB connector -> flow-through ESD array <= 5 mm away with direct GND via -> MCU D+/D-.",
        bad: "No ESD protection on USB lines, or ESD IC placed behind the MCU on a long stub.",
        check: "Verify ESD/TVS device protects USB D+/D-/VBUS and sits between connector and MCU.",
        prompt_snippet: "[usb-esd-001] Place low-cap USB ESD array (e.g. USBLC6-2SC6) immediately at connector in flow-through order.",
    },
    PcbRule {
        id: "usb-vbus-cap-001",
        scene: "usb",
        priority: "high",
        tags: &["usb", "vbus", "capacitor", "10uf", "100nf", "power"],
        rule: "Place a >= 10 uF bulk capacitor (per USB spec <= 10 uF inrush unless soft-start limited) plus a 100 nF ceramic cap rated >= 10V (1.5x+ of 5V) right at the USB VBUS entry.",
        good: "10 uF (10V/16V) + 100 nF immediately at VBUS entry before the downstream LDO/switch.",
        bad: "Missing VBUS decoupling or using a 6.3V-rated cap on a 5V VBUS rail.",
        check: "Verify VBUS has 10 uF + 100 nF caps (>= 10V rating) near the USB connector.",
        prompt_snippet: "[usb-vbus-cap-001] Put 10uF + 100nF (>=10V rated) caps immediately at USB VBUS entry.",
    },
    PcbRule {
        id: "usb-shield-ground-001",
        scene: "usb",
        priority: "medium",
        tags: &["usb", "shield", "shell", "chassis", "gnd", "esd"],
        rule: "Tie the USB connector metal shield tabs solidly to GND with multiple adjacent vias (or via 1 MOhm || 100 nF/2kV RC network when isolating chassis earth from signal GND); never leave the shield floating.",
        good: "USB shield tabs stitched to GND plane via multiple vias right at the shell pads.",
        bad: "Floating metal USB shell or a single thin trace snaking across the board.",
        check: "Verify USB shield pads connect cleanly to GND/chassis with nearby vias.",
        prompt_snippet: "[usb-shield-ground-001] Stitch USB metal shield tabs solidly to GND with adjacent vias (never floating).",
    },
    PcbRule {
        id: "usb-common-mode-001",
        scene: "usb",
        priority: "low",
        tags: &["usb", "common-mode", "choke", "cmc", "emi", "emc"],
        rule: "For high-EMC designs, place a dedicated high-speed USB common-mode choke after the ESD array and before the MCU while preserving 90 ohm differential routing; omit if unnecessary to avoid insertion loss.",
        good: "USB-rated 90 ohm CMC placed after ESD only when EMC margin demands it.",
        bad: "Inserting a slow power/audio choke on USB D+/D- and destroying eye diagram.",
        check: "Confirm any series choke on D+/D- is USB high-speed rated and placed post-ESD.",
        prompt_snippet: "[usb-common-mode-001] Optional USB common-mode choke goes post-ESD and must be USB high-speed 90-ohm rated.",
    },
];

/// Compact pre-design guardrail injected into the agent system prompt whenever the PCB toolkit is active.
pub const PCB_SYSTEM_GUARDRAIL: &str = "\
PCB Design-Rule Knowledge Base (30 EE rules: power / mcu / usb) is active:\n\
- BEFORE placing/routing a power, MCU, or USB board, call `jac__pcb_rules` (scene=\"all\"|\"power\"|\"mcu\"|\"usb\") to load quantified thresholds (decoupling <=3mm, power traces >=0.5mm, USB-C dual 5.1k CC1/CC2, USB D+/D- <=0.15mm skew, crystal <=5mm, solid GND pour).\n\
- AFTER layout/routing, call `jac__pcb_audit` (deterministic geometry & EE rule check) and `jac__pcb_kicad_drc` before claiming DRC-clean.";

/// Retrieve matching rules ranked by scene, query keywords, and priority.
pub fn retrieve_rules(
    scene: Option<&str>,
    query: Option<&str>,
    priority: Option<&str>,
    max_results: usize,
) -> Value {
    let scene_norm = scene.unwrap_or("all").trim().to_ascii_lowercase();
    let prio_norm = priority.unwrap_or("").trim().to_ascii_lowercase();
    let q_tokens: Vec<String> = query
        .unwrap_or("")
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '+')
        .filter(|t| t.len() >= 2)
        .map(String::from)
        .collect();

    let mut scored: Vec<(i32, &PcbRule)> = PCB_RULES
        .iter()
        .filter(|r| scene_norm == "all" || scene_norm.is_empty() || r.scene == scene_norm)
        .filter(|r| prio_norm.is_empty() || r.priority == prio_norm)
        .map(|r| {
            let mut s: i32 = match r.priority {
                "high" => 30,
                "medium" => 15,
                _ => 5,
            };
            if !q_tokens.is_empty() {
                let hay = format!(
                    "{} {} {} {}",
                    r.id,
                    r.scene,
                    r.tags.join(" "),
                    r.rule.to_ascii_lowercase()
                );
                let mut hits = 0i32;
                for tok in &q_tokens {
                    if r.tags.iter().any(|t| *t == tok.as_str()) {
                        hits += 25;
                    } else if hay.contains(tok.as_str()) {
                        hits += 10;
                    }
                }
                s = if hits > 0 { s + hits } else { 0 };
            }
            (s, r)
        })
        .filter(|(s, _)| q_tokens.is_empty() || *s > 0)
        .collect();

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(b.1.id)));
    let limit = max_results.clamp(1, 30);
    let selected: Vec<&PcbRule> = scored.into_iter().take(limit).map(|(_, r)| r).collect();

    let prompt_injection: Vec<&str> = selected.iter().map(|r| r.prompt_snippet).collect();
    let rules_json: Vec<Value> = selected
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "scene": r.scene,
                "priority": r.priority,
                "rule": r.rule,
                "good": r.good,
                "bad": r.bad,
                "check": r.check,
            })
        })
        .collect();

    json!({
        "matched": rules_json.len(),
        "total_catalog": PCB_RULES.len(),
        "prompt_constraints": prompt_injection,
        "rules": rules_json,
    })
}

fn is_power_net(net: &str) -> bool {
    let u = net.trim().to_ascii_uppercase();
    if u.is_empty() || u == "GND" || u == "AGND" || u == "PGND" || u == "DGND" {
        return false;
    }
    u == "3V3"
        || u == "3.3V"
        || u == "5V"
        || u == "VBUS"
        || u == "VCC"
        || u == "VDD"
        || u == "VDDA"
        || u == "AVDD"
        || u == "VIN"
        || u == "VBAT"
        || u == "VOUT"
        || u.starts_with("+3")
        || u.starts_with("+5")
        || u.starts_with("+12")
        || u.starts_with("VDD_")
        || u.starts_with("VCC_")
        || u.starts_with("PWR_")
}

fn is_gnd_net(net: &str) -> bool {
    let u = net.trim().to_ascii_uppercase();
    u == "GND" || u == "AGND" || u == "PGND" || u == "DGND" || u == "VSS" || u == "AVSS"
}

fn is_usb_dp(net: &str) -> bool {
    let u = net.trim().to_ascii_uppercase();
    u == "D+" || u == "DP" || u == "USB_D+" || u == "USB_DP" || u == "USBD+" || u == "USB_P"
}

fn is_usb_dm(net: &str) -> bool {
    let u = net.trim().to_ascii_uppercase();
    u == "D-" || u == "DM" || u == "USB_D-" || u == "USB_DM" || u == "USBD-" || u == "USB_N"
}

/// Run deterministic geometry & EE design-rule checks against the JSON board payload
/// returned by the local PCB server (`:5051/api/board` or `get_state`).
pub fn audit_board_json(board: &Value) -> Value {
    let mut findings: Vec<Value> = Vec::new();
    let mut passed_rules: Vec<&str> = Vec::new();

    let comps = board
        .get("components")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let tracks = board
        .get("tracks")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let zones = board
        .get("zones")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    // Collect IC power pad world positions + component helpers
    let mut ic_pwr_pads: Vec<(String, String, f64, f64)> = Vec::new(); // (ref, net, x, y)
    let mut has_ic = false;
    let mut has_usb_cc1 = false;
    let mut has_usb_cc2 = false;
    let mut cc1_has_res = false;
    let mut cc2_has_res = false;
    let mut crystal_refs: Vec<(String, f64, f64)> = Vec::new();

    for c in &comps {
        let refdes = c
            .get("refdes")
            .or_else(|| c.get("ref"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let ref_u = refdes.to_ascii_uppercase();
        let cx = c.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let cy = c.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let pads = c
            .get("pads")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        if ref_u.starts_with('U') {
            has_ic = true;
            for p in &pads {
                let net = p.get("net").and_then(|v| v.as_str()).unwrap_or("");
                if is_power_net(net) {
                    let px = cx + p.get("local_x").or_else(|| p.get("x")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let py = cy + p.get("local_y").or_else(|| p.get("y")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                    ic_pwr_pads.push((refdes.clone(), net.to_string(), px, py));
                }
            }
        }
        if ref_u.starts_with('Y') || ref_u.starts_with('X') {
            crystal_refs.push((refdes.clone(), cx, cy));
        }
        let mut comp_nets: Vec<String> = Vec::new();
        for p in &pads {
            if let Some(n) = p.get("net").and_then(|v| v.as_str()) {
                let nu = n.trim().to_ascii_uppercase();
                if nu == "CC1" || nu == "USB_CC1" {
                    has_usb_cc1 = true;
                }
                if nu == "CC2" || nu == "USB_CC2" {
                    has_usb_cc2 = true;
                }
                comp_nets.push(nu);
            }
        }
        if ref_u.starts_with('R') {
            let has_gnd = comp_nets.iter().any(|n| is_gnd_net(n));
            if has_gnd && comp_nets.iter().any(|n| n == "CC1" || n == "USB_CC1") {
                cc1_has_res = true;
            }
            if has_gnd && comp_nets.iter().any(|n| n == "CC2" || n == "USB_CC2") {
                cc2_has_res = true;
            }
        }
    }

    // 1. Decoupling cap proximity (power-decoupling-001 / mcu-decoupling-001)
    let mut cap_checked = 0usize;
    let mut cap_violations = 0usize;
    for c in &comps {
        let refdes = c.get("refdes").or_else(|| c.get("ref")).and_then(|v| v.as_str()).unwrap_or("");
        if !refdes.to_ascii_uppercase().starts_with('C') {
            continue;
        }
        let cx = c.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let cy = c.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let pads = c.get("pads").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let has_gnd = pads.iter().any(|p| is_gnd_net(p.get("net").and_then(|v| v.as_str()).unwrap_or("")));
        let pwr_pad = pads.iter().find(|p| is_power_net(p.get("net").and_then(|v| v.as_str()).unwrap_or("")));
        if has_gnd {
            if let Some(pp) = pwr_pad {
                let net = pp.get("net").and_then(|v| v.as_str()).unwrap_or("");
                let px = cx + pp.get("local_x").or_else(|| pp.get("x")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let py = cy + pp.get("local_y").or_else(|| pp.get("y")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let mut best_d = f64::MAX;
                let mut best_ic = String::new();
                for (ic_ref, ic_net, ix, iy) in &ic_pwr_pads {
                    if ic_net.eq_ignore_ascii_case(net) {
                        let d = ((px - ix).powi(2) + (py - iy).powi(2)).sqrt();
                        if d < best_d {
                            best_d = d;
                            best_ic = ic_ref.clone();
                        }
                    }
                }
                if best_d < f64::MAX {
                    cap_checked += 1;
                    if best_d > 5.0 {
                        cap_violations += 1;
                        findings.push(json!({
                            "rule_id": "power-decoupling-001",
                            "severity": "WARN",
                            "message": format!("Decoupling cap {refdes} on net '{net}' is {best_d:.1} mm from {best_ic} power pin (target <= 3.0 mm, max 5.0 mm)."),
                        }));
                    }
                }
            }
        }
    }
    if cap_checked > 0 && cap_violations == 0 {
        passed_rules.push("power-decoupling-001");
    }

    // 2. Power trace width (power-trace-width-001) + USB diff length (usb-diff-length-001)
    let mut thin_power_tracks = 0usize;
    let mut net_lengths: HashMap<String, f64> = HashMap::new();
    for tr in &tracks {
        let net = tr.get("net").and_then(|v| v.as_str()).unwrap_or("");
        let x1 = tr.get("x1").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y1 = tr.get("y1").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let x2 = tr.get("x2").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y2 = tr.get("y2").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let width = tr.get("width").and_then(|v| v.as_f64()).unwrap_or(0.25);
        let seg_len = ((x2 - x1).powi(2) + (y2 - y1).powi(2)).sqrt();
        if !net.is_empty() {
            *net_lengths.entry(net.to_string()).or_insert(0.0) += seg_len;
        }
        if is_power_net(net) && width < 0.35 {
            thin_power_tracks += 1;
            if thin_power_tracks <= 6 {
                findings.push(json!({
                    "rule_id": "power-trace-width-001",
                    "severity": "WARN",
                    "message": format!("Power track on '{net}' is {width:.2} mm wide (< 0.35 mm; recommend >= 0.50 mm for 1A)."),
                }));
            }
        }
    }
    if !tracks.is_empty() && thin_power_tracks == 0 {
        passed_rules.push("power-trace-width-001");
    }

    // USB D+/D- length skew
    let dp_len: f64 = net_lengths.iter().filter(|(n, _)| is_usb_dp(n)).map(|(_, l)| *l).sum();
    let dm_len: f64 = net_lengths.iter().filter(|(n, _)| is_usb_dm(n)).map(|(_, l)| *l).sum();
    if dp_len > 0.0 && dm_len > 0.0 {
        let skew = (dp_len - dm_len).abs();
        if skew > 0.5 {
            findings.push(json!({
                "rule_id": "usb-diff-length-001",
                "severity": "WARN",
                "message": format!("USB D+/D- length skew is {skew:.2} mm (D+={dp_len:.2} mm, D-={dm_len:.2} mm; target <= 0.15 mm, warn > 0.50 mm)."),
            }));
        } else {
            passed_rules.push("usb-diff-length-001");
        }
    }

    // 3. USB-C CC1/CC2 5.1k pull-downs (usb-cc-resistor-001)
    if has_usb_cc1 || has_usb_cc2 {
        if !cc1_has_res {
            findings.push(json!({
                "rule_id": "usb-cc-resistor-001",
                "severity": "ERR",
                "message": "USB-C CC1 net is missing an independent 5.1 kOhm pull-down resistor to GND.",
            }));
        }
        if !cc2_has_res {
            findings.push(json!({
                "rule_id": "usb-cc-resistor-001",
                "severity": "ERR",
                "message": "USB-C CC2 net is missing an independent 5.1 kOhm pull-down resistor to GND.",
            }));
        }
        if cc1_has_res && cc2_has_res {
            passed_rules.push("usb-cc-resistor-001");
        }
    }

    // 4. Ground pour check (power-ground-plane-001)
    let has_gnd_zone = zones.iter().any(|z| is_gnd_net(z.get("net").and_then(|v| v.as_str()).unwrap_or("")));
    if has_ic && !has_gnd_zone {
        findings.push(json!({
            "rule_id": "power-ground-plane-001",
            "severity": "WARN",
            "message": "No GND copper pour zone detected on board with ICs; add a continuous B.Cu GND plane via jac__pcb_add_zone.",
        }));
    } else if has_gnd_zone {
        passed_rules.push("power-ground-plane-001");
    }

    // 5. Crystal distance check (mcu-crystal-001)
    if !crystal_refs.is_empty() && !ic_pwr_pads.is_empty() {
        let mut xtal_ok = true;
        for (xref, x, y) in &crystal_refs {
            let min_d = comps
                .iter()
                .filter(|c| {
                    c.get("refdes")
                        .or_else(|| c.get("ref"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_ascii_uppercase()
                        .starts_with('U')
                })
                .map(|u| {
                    let ux = u.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let uy = u.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    ((x - ux).powi(2) + (y - uy).powi(2)).sqrt()
                })
                .fold(f64::MAX, f64::min);
            if min_d < f64::MAX && min_d > 14.0 {
                xtal_ok = false;
                findings.push(json!({
                    "rule_id": "mcu-crystal-001",
                    "severity": "WARN",
                    "message": format!("Crystal {xref} center is {min_d:.1} mm from nearest IC (keep XTAL traces <= 5-8 mm)."),
                }));
            }
        }
        if xtal_ok {
            passed_rules.push("mcu-crystal-001");
        }
    }

    let errors = findings.iter().filter(|f| f["severity"] == "ERR").count();
    let warnings = findings.iter().filter(|f| f["severity"] == "WARN").count();
    json!({
        "passed": errors == 0 && warnings == 0,
        "errors": errors,
        "warnings": warnings,
        "components_audited": comps.len(),
        "tracks_audited": tracks.len(),
        "passed_rules": passed_rules,
        "findings": findings,
    })
}
