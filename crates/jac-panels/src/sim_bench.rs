use egui::{
    Align2, Color32, CornerRadius, FontId, Margin, Mesh, Painter, Pos2, Rect, RichText, Shape,
    Stroke, StrokeKind, TextureHandle, TextureId, Ui, Vec2,
};
use jac_ui::theme::JacPalette;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Geometry & metadata for one board from `workspace.twins[i].board`.
#[derive(Debug, Clone, Default)]
pub struct BoardGeom {
    pub id: String,
    pub name: String,
    pub device: String,
    pub category: String,
    pub vendor: String,
    pub form_factor: String,
    pub part: String,
    pub image: String,
    pub origin_mm: [f32; 2],
    pub size_mm: [f32; 2],
    pub view_origin_mm: [f32; 2],
    pub view_size_mm: [f32; 2],
    pub leds: Vec<BoardLed>,
    pub buttons: Vec<BoardButton>,
    pub headers: Vec<BoardHeader>,
}

#[derive(Debug, Clone)]
pub struct BoardLed {
    pub id: String,
    pub pin: String,
    pub at_mm: [f32; 2],
    pub color: Color32,
}

#[derive(Debug, Clone)]
pub struct BoardButton {
    pub id: String,
    pub action: String,
    pub at_mm: [f32; 2],
    pub size_mm: [f32; 2],
}

#[derive(Debug, Clone)]
pub struct BoardHeader {
    pub id: String,
    pub slot: String,
    pub at_mm: [f32; 2],
    pub click_at_mm: Option<[f32; 2]>,
    pub adapter: Option<String>,
    pub socket_at_mm: Option<[f32; 2]>,
    pub socket_rot_deg: f32,
}

#[derive(Debug, Clone)]
pub struct AdapterGeom {
    pub name: String,
    pub image: String,
    pub header_at_mm: [f32; 2],
    pub origin_mm: [f32; 2],
    pub size_mm: [f32; 2],
    pub socket_at_mm: [f32; 2],
    pub socket_rot_deg: f32,
}

#[derive(Debug, Clone)]
pub struct ClickDisplayPanel {
    pub width: usize,
    pub height: usize,
    pub at_mm: [f32; 2],
    pub size_mm: [f32; 2],
    pub rotate_deg: f32,
}

#[derive(Debug, Clone)]
pub struct ClickLedDef {
    pub bit: u32,
    pub at_mm: [f32; 2],
}

#[derive(Debug, Clone)]
pub struct ClickMatrixDef {
    pub prop: String,
    pub color: Color32,
    pub cols_mm: Vec<f32>,
    pub rows_mm: Vec<f32>,
    pub col_digits: Vec<usize>,
    pub row_bits: Vec<u32>,
    pub dot_size_mm: [f32; 2],
}

#[derive(Debug, Clone)]
pub struct ClickTextDef {
    pub prop: String,
    pub color: Color32,
    pub at_mm: [f32; 2],
    pub size_mm: [f32; 2],
}

#[derive(Debug, Clone)]
pub struct Click7SegDigit {
    pub at_mm: [f32; 2],
    pub size_mm: [f32; 2],
    pub shift: u32,
}

#[derive(Debug, Clone)]
pub struct Click7SegDef {
    pub prop: String,
    pub color: Color32,
    pub segments: HashMap<String, u32>,
    pub digits: Vec<Click7SegDigit>,
}

#[derive(Debug, Clone)]
pub struct ClickRotorDef {
    pub is_fan: bool,
    pub prop: String,
    pub at_mm: [f32; 2],
    pub size_mm: f32,
}

#[derive(Debug, Clone)]
pub struct ClickServosDef {
    pub prop: String,
    pub size_mm: f32,
    pub servos: Vec<(usize, [f32; 2])>,
}

#[derive(Debug, Clone)]
pub struct ClickSwatchDef {
    pub at_mm: [f32; 2],
    pub size_mm: f32,
    pub full: f64,
}

#[derive(Debug, Clone)]
pub struct ClickGeom {
    pub id: String,
    pub name: String,
    pub image: String,
    pub origin_mm: [f32; 2],
    pub size_mm: [f32; 2],
    pub header_center_mm: [f32; 2],
    pub panel: Option<ClickDisplayPanel>,
    pub matrix: Option<ClickMatrixDef>,
    pub text_disp: Option<ClickTextDef>,
    pub seg7: Option<Click7SegDef>,
    pub rotor: Option<ClickRotorDef>,
    pub servos: Option<ClickServosDef>,
    pub swatch: Option<ClickSwatchDef>,
    pub bit_leds: Vec<ClickLedDef>,
    pub bit_color: Color32,
    pub bit_prop: String,
}

#[derive(Debug, Clone)]
pub struct HeaderHole {
    pub key: String,
    pub net: Option<String>,
    pub label: String,
    pub at_mm: [f32; 2],
}

#[derive(Debug, Clone, Default)]
pub struct BenchData {
    pub parts: Vec<Value>,
    pub wires: Vec<[String; 2]>,
    pub anchors: HashMap<String, [f32; 2]>,
}

#[derive(Debug, Clone, Default)]
pub struct BenchStateData {
    pub solver: String,
    pub parts: HashMap<String, Value>,
    pub nets: HashMap<String, f64>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceGeom {
    pub board: Option<BoardGeom>,
    pub adapters: HashMap<String, AdapterGeom>,
    pub clicks: HashMap<String, ClickGeom>,
    pub holes: Vec<HeaderHole>,
    pub bench_pins: Vec<String>,
}

/// Actions emitted by the interactive Bench Canvas back to `SimulatorPanel`.
pub enum BenchAction {
    PressBoardButton { action: String, pressed: bool },
    CommitBench(BenchData),
    SetBenchProp { id: String, prop: String, value: Value },
    SetClickControl { slot: String, id: String, value: f64 },
    RequestImage { url_path: String },
}

pub struct BenchCanvasState {
    pub cam_center: Vec2,
    pub zoom: f32, // screen px per mm
    pub fitted: bool,
    pub wire_mode: bool,
    pub wire_start: Option<String>,
    pub selected_part: Option<String>,
    pub selected_anchor: Option<String>,
    pub dragging_part: Option<(String, Vec2)>,
    pub dragging_anchor: Option<(String, Vec2)>,
    pub held_board_btn: Option<String>,
    pub held_bench_btn: Option<String>,
    pub textures: HashMap<String, TextureHandle>,
    pub requested_imgs: std::collections::HashSet<String>,
}

impl Default for BenchCanvasState {
    fn default() -> Self {
        Self {
            cam_center: Vec2::new(68.0, 50.0),
            zoom: 6.5,
            fitted: false,
            wire_mode: false,
            wire_start: None,
            selected_part: None,
            selected_anchor: None,
            dragging_part: None,
            dragging_anchor: None,
            held_board_btn: None,
            held_bench_btn: None,
            textures: HashMap::new(),
            requested_imgs: std::collections::HashSet::new(),
        }
    }
}

pub fn parse_hex_color(hex: &str, fallback: Color32) -> Color32 {
    let s = hex.trim().trim_start_matches('#');
    if s.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&s[0..2], 16),
            u8::from_str_radix(&s[2..4], 16),
            u8::from_str_radix(&s[4..6], 16),
        ) {
            return Color32::from_rgb(r, g, b);
        }
    }
    fallback
}

fn arr2(v: Option<&Value>, def: [f32; 2]) -> [f32; 2] {
    let Some(a) = v.and_then(|x| x.as_array()) else {
        return def;
    };
    let x = a.first().and_then(|x| x.as_f64()).unwrap_or(def[0] as f64) as f32;
    let y = a.get(1).and_then(|x| x.as_f64()).unwrap_or(def[1] as f64) as f32;
    [x, y]
}

pub fn parse_workspace(ws: &Value) -> WorkspaceGeom {
    let mut out = WorkspaceGeom::default();

    // Primary board geometry
    let bval = ws
        .get("twins")
        .and_then(|x| x.as_array())
        .and_then(|a| a.first())
        .and_then(|t| t.get("board"))
        .or_else(|| ws.get("board"));

    if let Some(b) = bval {
        let origin_mm = arr2(b.get("origin_mm"), [0.0, 100.0]);
        let size_mm = arr2(b.get("size_mm"), [60.0, 100.0]);
        let view_origin_mm = arr2(b.get("view_mm").and_then(|v| v.get("origin")), origin_mm);
        let view_size_mm = arr2(
            b.get("view_mm").and_then(|v| v.get("size")),
            [size_mm[0] + 75.0, size_mm[1]],
        );

        let mut leds = Vec::new();
        if let Some(larr) = b.get("leds").and_then(|x| x.as_array()) {
            for l in larr {
                leds.push(BoardLed {
                    id: l.get("id").and_then(|x| x.as_str()).unwrap_or("LED").into(),
                    pin: l.get("pin").and_then(|x| x.as_str()).unwrap_or("").into(),
                    at_mm: arr2(l.get("at_mm"), [0.0, 0.0]),
                    color: parse_hex_color(
                        l.get("color").and_then(|x| x.as_str()).unwrap_or("#ffc400"),
                        Color32::from_rgb(255, 196, 0),
                    ),
                });
            }
        }

        let mut buttons = Vec::new();
        if let Some(barr) = b.get("buttons").and_then(|x| x.as_array()) {
            for bt in barr {
                buttons.push(BoardButton {
                    id: bt.get("id").and_then(|x| x.as_str()).unwrap_or("SW").into(),
                    action: bt.get("action").and_then(|x| x.as_str()).unwrap_or("sw0").into(),
                    at_mm: arr2(bt.get("at_mm"), [0.0, 0.0]),
                    size_mm: arr2(bt.get("size_mm"), [6.0, 6.0]),
                });
            }
        }

        let mut headers = Vec::new();
        if let Some(harr) = b.get("headers").and_then(|x| x.as_array()) {
            for h in harr {
                let slot = h.get("slot").and_then(|x| x.as_str()).unwrap_or("").to_string();
                if slot.is_empty() {
                    continue;
                }
                let sock = h.get("socket");
                headers.push(BoardHeader {
                    id: h.get("id").and_then(|x| x.as_str()).unwrap_or(&slot).into(),
                    slot,
                    at_mm: arr2(h.get("at_mm"), [0.0, 0.0]),
                    click_at_mm: h.get("click_at_mm").map(|v| arr2(Some(v), [0.0, 0.0])),
                    adapter: h.get("adapter").and_then(|x| x.as_str()).map(|s| s.to_string()),
                    socket_at_mm: sock.and_then(|s| s.get("at_mm")).map(|v| arr2(Some(v), [0.0, 0.0])),
                    socket_rot_deg: sock
                        .and_then(|s| s.get("rotation"))
                        .and_then(|x| x.as_f64())
                        .unwrap_or(0.0) as f32,
                });
            }
        }

        out.board = Some(BoardGeom {
            id: b.get("id").and_then(|x| x.as_str()).unwrap_or("").into(),
            name: b.get("name").and_then(|x| x.as_str()).unwrap_or("").into(),
            device: b.get("device").and_then(|x| x.as_str()).unwrap_or("").into(),
            category: b.get("category").and_then(|x| x.as_str()).unwrap_or("").into(),
            vendor: b.get("vendor").and_then(|x| x.as_str()).unwrap_or("Microchip").into(),
            form_factor: b.get("form_factor").and_then(|x| x.as_str()).unwrap_or("").into(),
            part: b.get("part").and_then(|x| x.as_str()).unwrap_or("").into(),
            image: b.get("image").and_then(|x| x.as_str()).unwrap_or("top.png").into(),
            origin_mm,
            size_mm,
            view_origin_mm,
            view_size_mm,
            leds,
            buttons,
            headers,
        });
    }

    // Adapters catalog
    if let Some(aobj) = ws.get("adapters").and_then(|x| x.as_object()) {
        for (aid, a) in aobj {
            let sock = a.get("socket");
            out.adapters.insert(
                aid.clone(),
                AdapterGeom {
                    name: a.get("name").and_then(|x| x.as_str()).unwrap_or(aid).into(),
                    image: a.get("image").and_then(|x| x.as_str()).unwrap_or("").into(),
                    header_at_mm: arr2(a.get("header_at_mm"), [0.0, 0.0]),
                    origin_mm: arr2(a.get("origin_mm"), [0.0, 0.0]),
                    size_mm: arr2(a.get("size_mm"), [30.0, 30.0]),
                    socket_at_mm: arr2(sock.and_then(|s| s.get("at_mm")), [0.0, 0.0]),
                    socket_rot_deg: sock
                        .and_then(|s| s.get("rotation"))
                        .and_then(|x| x.as_f64())
                        .unwrap_or(0.0) as f32,
                },
            );
        }
    }

    // Clicks catalog
    if let Some(cobj) = ws.get("catalog").and_then(|x| x.as_object()) {
        for (cid, c) in cobj {
            let mut panel = None;
            let mut matrix = None;
            let mut text_disp = None;
            let mut seg7 = None;
            let mut rotor = None;
            let mut servos = None;
            let mut swatch = None;
            let mut bit_leds = Vec::new();
            let mut bit_color = Color32::from_rgb(255, 59, 48);
            let mut bit_prop = "outputs".to_string();

            if let Some(d) = c.get("display") {
                let dtype = d.get("type").and_then(|x| x.as_str()).unwrap_or("");
                if dtype == "panel" {
                    panel = Some(ClickDisplayPanel {
                        width: d.get("width").and_then(|x| x.as_u64()).unwrap_or(96) as usize,
                        height: d.get("height").and_then(|x| x.as_u64()).unwrap_or(96) as usize,
                        at_mm: arr2(d.get("at_mm"), [11.4, 41.2]),
                        size_mm: arr2(d.get("size_mm"), [20.0, 20.0]),
                        rotate_deg: d.get("rotate_deg").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                    });
                } else if dtype == "matrix" {
                    let fvec = |k: &str| -> Vec<f32> {
                        d.get(k)
                            .and_then(|x| x.as_array())
                            .map(|a| a.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect())
                            .unwrap_or_default()
                    };
                    let uvec = |k: &str| -> Vec<usize> {
                        d.get(k)
                            .and_then(|x| x.as_array())
                            .map(|a| a.iter().filter_map(|v| v.as_u64().map(|u| u as usize)).collect())
                            .unwrap_or_default()
                    };
                    matrix = Some(ClickMatrixDef {
                        prop: d.get("property").and_then(|x| x.as_str()).unwrap_or("display").into(),
                        color: parse_hex_color(
                            d.get("color").and_then(|x| x.as_str()).unwrap_or("#5dff7a"),
                            Color32::from_rgb(93, 255, 122),
                        ),
                        cols_mm: fvec("cols_mm"),
                        rows_mm: fvec("rows_mm"),
                        col_digits: uvec("col_digits"),
                        row_bits: uvec("row_bits").into_iter().map(|u| u as u32).collect(),
                        dot_size_mm: arr2(d.get("size_mm"), [1.6, 2.2]),
                    });
                } else if dtype == "text" {
                    text_disp = Some(ClickTextDef {
                        prop: d.get("property").and_then(|x| x.as_str()).unwrap_or("readout").into(),
                        color: parse_hex_color(
                            d.get("color").and_then(|x| x.as_str()).unwrap_or("#9fe8ff"),
                            Color32::from_rgb(159, 232, 255),
                        ),
                        at_mm: arr2(d.get("at_mm"), [11.4, 12.4]),
                        size_mm: arr2(d.get("size_mm"), [12.4, 2.4]),
                    });
                } else if dtype == "7seg" {
                    let mut segments = HashMap::new();
                    if let Some(sobj) = d.get("segments").and_then(|x| x.as_object()) {
                        for (sk, sv) in sobj {
                            if let Some(bit) = sv.as_u64() {
                                segments.insert(sk.clone(), bit as u32);
                            }
                        }
                    }
                    let mut digits = Vec::new();
                    if let Some(darr) = d.get("digits").and_then(|x| x.as_array()) {
                        for dig in darr {
                            digits.push(Click7SegDigit {
                                at_mm: arr2(dig.get("at_mm"), [10.0, 24.0]),
                                size_mm: arr2(dig.get("size_mm"), [10.4, 15.6]),
                                shift: dig.get("shift").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
                            });
                        }
                    }
                    seg7 = Some(Click7SegDef {
                        prop: d.get("property").and_then(|x| x.as_str()).unwrap_or("outputs").into(),
                        color: parse_hex_color(
                            d.get("color").and_then(|x| x.as_str()).unwrap_or("#ff3b30"),
                            Color32::from_rgb(255, 59, 48),
                        ),
                        segments,
                        digits,
                    });
                } else if dtype == "fan" || dtype == "motor" {
                    rotor = Some(ClickRotorDef {
                        is_fan: dtype == "fan",
                        prop: d.get("property").and_then(|x| x.as_str()).unwrap_or("rpm").into(),
                        at_mm: arr2(d.get("at_mm"), [12.0, 33.0]),
                        size_mm: d.get("size_mm").and_then(|x| x.as_f64()).unwrap_or(12.0) as f32,
                    });
                } else if dtype == "servos" {
                    let mut svs = Vec::new();
                    if let Some(sarr) = d.get("servos").and_then(|x| x.as_array()) {
                        for s in sarr {
                            let ch = s.get("ch").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                            svs.push((ch, arr2(s.get("at_mm"), [31.0, 12.0])));
                        }
                    }
                    servos = Some(ClickServosDef {
                        prop: d.get("property").and_then(|x| x.as_str()).unwrap_or("angles").into(),
                        size_mm: d.get("size_mm").and_then(|x| x.as_f64()).unwrap_or(10.0) as f32,
                        servos: svs,
                    });
                } else if dtype == "swatch" {
                    swatch = Some(ClickSwatchDef {
                        at_mm: arr2(d.get("at_mm"), [11.45, 20.73]),
                        size_mm: d.get("size_mm").and_then(|x| x.as_f64()).unwrap_or(3.2) as f32,
                        full: d.get("full").and_then(|x| x.as_f64()).unwrap_or(10000.0),
                    });
                } else if dtype == "bits" {
                    bit_color = parse_hex_color(
                        d.get("color").and_then(|x| x.as_str()).unwrap_or("#ff3b30"),
                        Color32::from_rgb(255, 59, 48),
                    );
                    bit_prop = d
                        .get("property")
                        .and_then(|x| x.as_str())
                        .unwrap_or("outputs")
                        .into();
                    if let Some(larr) = d.get("leds").and_then(|x| x.as_array()) {
                        for l in larr {
                            bit_leds.push(ClickLedDef {
                                bit: l.get("bit").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
                                at_mm: arr2(l.get("at_mm"), [0.0, 0.0]),
                            });
                        }
                    }
                }
            }

            out.clicks.insert(
                cid.clone(),
                ClickGeom {
                    id: cid.clone(),
                    name: c.get("name").and_then(|x| x.as_str()).unwrap_or(cid).into(),
                    image: c.get("image").and_then(|x| x.as_str()).unwrap_or("").into(),
                    origin_mm: arr2(c.get("origin_mm"), [-1.27, 53.34]),
                    size_mm: arr2(c.get("size_mm"), [25.4, 57.15]),
                    header_center_mm: arr2(c.get("header_center_mm"), [11.43, 8.89]),
                    panel,
                    matrix,
                    text_disp,
                    seg7,
                    rotor,
                    servos,
                    swatch,
                    bit_leds,
                    bit_color,
                    bit_prop,
                },
            );
        }
    }

    // Header holes (`bench_holes`)
    if let Some(hobj) = ws.get("bench_holes").and_then(|x| x.as_object()) {
        for (k, v) in hobj {
            out.holes.push(HeaderHole {
                key: k.clone(),
                net: v.get("net").and_then(|x| x.as_str()).map(|s| s.to_string()),
                label: v.get("label").and_then(|x| x.as_str()).unwrap_or(k).into(),
                at_mm: arr2(v.get("at_mm"), [0.0, 0.0]),
            });
        }
    }

    if let Some(parr) = ws.get("bench_pins").and_then(|x| x.as_array()) {
        for p in parr {
            if let Some(s) = p.as_str() {
                out.bench_pins.push(s.to_string());
            }
        }
    }

    out
}

pub fn parse_bench(v: &Value) -> BenchData {
    let b = v.get("bench").unwrap_or(v);
    let mut out = BenchData::default();
    if let Some(parr) = b.get("parts").and_then(|x| x.as_array()) {
        out.parts = parr.clone();
    }
    if let Some(warr) = b.get("wires").and_then(|x| x.as_array()) {
        for w in warr {
            if let (Some(a), Some(c)) = (
                w.get(0).and_then(|x| x.as_str()),
                w.get(1).and_then(|x| x.as_str()),
            ) {
                out.wires.push([a.to_string(), c.to_string()]);
            }
        }
    }
    if let Some(aobj) = b.get("anchors").and_then(|x| x.as_object()) {
        for (k, val) in aobj {
            out.anchors.insert(k.clone(), arr2(Some(val), [90.0, 40.0]));
        }
    }
    out
}

pub fn parse_benchstate(v: &Value) -> BenchStateData {
    let mut out = BenchStateData::default();
    out.solver = v
        .get("solver")
        .and_then(|x| x.as_str())
        .unwrap_or("dc")
        .into();
    if let Some(pobj) = v.get("parts").and_then(|x| x.as_object()) {
        for (k, val) in pobj {
            out.parts.insert(k.clone(), val.clone());
        }
    }
    if let Some(nobj) = v.get("nets").and_then(|x| x.as_object()) {
        for (k, val) in nobj {
            if let Some(f) = val.as_f64() {
                out.nets.insert(k.clone(), f);
            }
        }
    }
    if let Some(warr) = v.get("warnings").and_then(|x| x.as_array()) {
        for w in warr {
            if let Some(s) = w.as_str() {
                out.warnings.push(s.to_string());
            } else if let Some(m) = w.get("text").and_then(|x| x.as_str()) {
                out.warnings.push(m.to_string());
            }
        }
    }
    out
}

pub fn bench_to_json(b: &BenchData) -> Value {
    let mut anchors = serde_json::Map::new();
    for (k, [x, y]) in &b.anchors {
        anchors.insert(k.clone(), json!([(*x * 10.0).round() / 10.0, (*y * 10.0).round() / 10.0]));
    }
    json!({
        "parts": b.parts,
        "wires": b.wires,
        "anchors": Value::Object(anchors),
    })
}

/// Terminal local offsets `(name, dx_mm, dy_mm)` for each bench part type.
pub fn part_terminals(ptype: &str) -> &'static [(&'static str, f32, f32)] {
    match ptype {
        "resistor" | "capacitor" | "inductor" | "button" | "switch" | "motor" => {
            &[("a", -7.5, 0.0), ("b", 7.5, 0.0)]
        }
        "led" | "diode" => &[("a", -7.5, 0.0), ("k", 7.5, 0.0)],
        "voltmeter" => &[("p", -7.5, 0.0), ("n", 7.5, 0.0)],
        "pot" => &[("a", -7.5, 4.0), ("w", 0.0, -7.0), ("b", 7.5, 4.0)],
        "nmos" => &[("g", -7.5, 0.0), ("d", 5.5, -6.5), ("s", 5.5, 6.5)],
        "servo" => &[("sig", -8.0, -4.5), ("vcc", -8.0, 0.0), ("gnd", -8.0, 4.5)],
        "rgb_led" => &[
            ("r", -6.0, 6.5),
            ("g", -2.0, 6.5),
            ("b", 2.0, 6.5),
            ("k", 6.0, 6.5),
        ],
        _ => &[("a", -7.0, 0.0), ("b", 7.0, 0.0)],
    }
}

pub fn make_new_part(ptype: &str, existing: &[Value], x: f32, y: f32) -> Value {
    let prefix = match ptype {
        "resistor" => "r",
        "led" => "led",
        "rgb_led" => "rgb",
        "diode" => "d",
        "button" => "btn",
        "switch" => "sw",
        "pot" => "pot",
        "motor" => "m",
        "nmos" => "q",
        "servo" => "srv",
        "voltmeter" => "vm",
        "capacitor" => "c",
        "inductor" => "l",
        _ => "p",
    };
    let mut n = 1usize;
    let id = loop {
        let cand = format!("{prefix}{n}");
        if !existing.iter().any(|p| p.get("id").and_then(|v| v.as_str()) == Some(&cand)) {
            break cand;
        }
        n += 1;
    };
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(id));
    obj.insert("type".into(), json!(ptype));
    obj.insert("x".into(), json!((x * 10.0).round() / 10.0));
    obj.insert("y".into(), json!((y * 10.0).round() / 10.0));
    obj.insert("rot".into(), json!(0));
    match ptype {
        "resistor" => { obj.insert("ohms".into(), json!(330.0)); }
        "led" => { obj.insert("color".into(), json!("red")); }
        "button" => { obj.insert("pressed".into(), json!(false)); }
        "switch" => { obj.insert("on".into(), json!(false)); }
        "pot" => {
            obj.insert("ohms".into(), json!(10000.0));
            obj.insert("position".into(), json!(0.5));
        }
        "motor" => {
            obj.insert("ohms".into(), json!(20.0));
            obj.insert("rpm_per_volt".into(), json!(1000.0));
        }
        "nmos" => {
            obj.insert("vth".into(), json!(1.5));
            obj.insert("ron".into(), json!(0.1));
        }
        "capacitor" => { obj.insert("farads".into(), json!(1e-6)); }
        "inductor" => {
            obj.insert("henries".into(), json!(1e-3));
            obj.insert("ohms".into(), json!(1.0));
        }
        _ => {}
    }
    Value::Object(obj)
}

fn rotate_vec2(v: Vec2, deg: f32) -> Vec2 {
    let r = deg.to_radians();
    let (s, c) = r.sin_cos();
    Vec2::new(v.x * c - v.y * s, v.x * s + v.y * c)
}

/// Paint a textured rectangle centered at `center` with `size` rotated clockwise by `rot_deg`.
pub fn paint_rotated_image(
    painter: &Painter,
    tex_id: TextureId,
    center: Pos2,
    size: Vec2,
    rot_deg: f32,
    tint: Color32,
) {
    let hw = size.x * 0.5;
    let hh = size.y * 0.5;
    let corners = [
        (Vec2::new(-hw, -hh), Pos2::new(0.0, 0.0)),
        (Vec2::new(hw, -hh), Pos2::new(1.0, 0.0)),
        (Vec2::new(hw, hh), Pos2::new(1.0, 1.0)),
        (Vec2::new(-hw, hh), Pos2::new(0.0, 1.0)),
    ];
    let mut mesh = Mesh::with_texture(tex_id);
    for (local, uv) in corners {
        let p = center + rotate_vec2(local, rot_deg);
        mesh.vertices.push(egui::epaint::Vertex { pos: p, uv, color: tint });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

fn net_color(volts: Option<f64>, end: &str) -> Color32 {
    if end.contains("GND") {
        return Color32::from_rgb(120, 134, 156);
    }
    if end.contains("5V") {
        return Color32::from_rgb(245, 166, 35);
    }
    if end.contains("3V3") {
        return Color32::from_rgb(242, 92, 102);
    }
    if let Some(v) = volts {
        if v >= 2.3 {
            return Color32::from_rgb(242, 108, 124);
        } else if v >= 0.4 {
            return Color32::from_rgb(76, 201, 240);
        } else {
            return Color32::from_rgb(104, 132, 174);
        }
    }
    Color32::from_rgb(88, 166, 255)
}

fn fmt_ohms(v: f64) -> String {
    if v >= 1e6 {
        format!("{:.1}MΩ", v / 1e6)
    } else if v >= 1e3 {
        format!("{:.1}kΩ", v / 1e3)
    } else {
        format!("{:.0}Ω", v)
    }
}

fn fmt_farads(v: f64) -> String {
    if v >= 1e-3 {
        format!("{:.1}mF", v * 1e3)
    } else if v >= 1e-6 {
        format!("{:.1}µF", v * 1e6)
    } else if v >= 1e-9 {
        format!("{:.0}nF", v * 1e9)
    } else {
        format!("{:.0}pF", v * 1e12)
    }
}

fn fmt_henries(v: f64) -> String {
    if v >= 1.0 {
        format!("{:.2}H", v)
    } else if v >= 1e-3 {
        format!("{:.1}mH", v * 1e3)
    } else {
        format!("{:.0}µH", v * 1e6)
    }
}

/// Signature PCB solder-mask & accent color palette by architecture category / vendor.
pub fn pcb_mask_palette(category: &str, vendor: &str) -> (Color32, Color32, Color32) {
    let cat = category.to_ascii_lowercase();
    let vend = vendor.to_ascii_lowercase();
    if vend.contains("sparkfun") {
        return (
            Color32::from_rgb(122, 24, 32),
            Color32::from_rgb(164, 44, 52),
            Color32::from_rgb(244, 210, 128),
        );
    }
    if vend.contains("adafruit") {
        return (
            Color32::from_rgb(20, 26, 36),
            Color32::from_rgb(56, 70, 92),
            Color32::from_rgb(232, 198, 108),
        );
    }
    if vend.contains("arduino") {
        return (
            Color32::from_rgb(14, 90, 96),
            Color32::from_rgb(38, 134, 142),
            Color32::from_rgb(232, 206, 120),
        );
    }
    match cat.as_str() {
        "avr8" | "avr8x" | "xmega" => (
            Color32::from_rgb(16, 78, 92),
            Color32::from_rgb(42, 118, 136),
            Color32::from_rgb(232, 202, 112),
        ),
        "arm_m0" | "arm_m0p" | "arm_m4" | "arm_m7" | "arm_m23" | "arm_m33" => (
            Color32::from_rgb(18, 52, 92),
            Color32::from_rgb(46, 94, 146),
            Color32::from_rgb(228, 198, 106),
        ),
        "mips" | "pic16" | "pic18" => (
            Color32::from_rgb(108, 24, 34),
            Color32::from_rgb(148, 46, 58),
            Color32::from_rgb(236, 202, 112),
        ),
        "pic24" | "dspic30" | "dspic33" | "dspic33a" => (
            Color32::from_rgb(18, 76, 48),
            Color32::from_rgb(42, 118, 78),
            Color32::from_rgb(228, 200, 108),
        ),
        "mpu" => (
            Color32::from_rgb(26, 32, 42),
            Color32::from_rgb(66, 78, 96),
            Color32::from_rgb(224, 196, 110),
        ),
        "riscv" | "rv32" | "rv64" => (
            Color32::from_rgb(48, 28, 86),
            Color32::from_rgb(86, 58, 136),
            Color32::from_rgb(232, 204, 118),
        ),
        _ => (
            Color32::from_rgb(20, 74, 48),
            Color32::from_rgb(46, 116, 80),
            Color32::from_rgb(228, 198, 108),
        ),
    }
}

/// Crisp procedural PCB board renderer for `top.svg` dev boards on the main bench canvas.
fn paint_procedural_pcb_board(p: &Painter, b_rect: Rect, b: &BoardGeom, zoom: f32) {
    let (mask_fill, mask_rim, gold) = pcb_mask_palette(&b.category, &b.vendor);
    let silk = Color32::from_rgba_unmultiplied(238, 242, 248, 220);
    let silk_dim = Color32::from_rgba_unmultiplied(212, 222, 234, 165);
    let corner_r = (3.0 * zoom).clamp(4.0, 12.0) as u8;

    // 1. PCB solder-mask body + outer gold/copper edge + silkscreen inset border
    p.rect_filled(b_rect, CornerRadius::same(corner_r), mask_fill);
    p.rect_stroke(
        b_rect,
        CornerRadius::same(corner_r),
        Stroke::new(2.0_f32, mask_rim),
        StrokeKind::Inside,
    );
    let inner_r = b_rect.shrink((2.4 * zoom).clamp(4.0, 14.0));
    if inner_r.width() > 24.0 && inner_r.height() > 24.0 {
        p.rect_stroke(
            inner_r,
            CornerRadius::same(corner_r.saturating_sub(2)),
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(235, 242, 248, 70)),
            StrokeKind::Inside,
        );
    }

    // Subtle decorative PCB copper traces radiating from center MCU
    let trace_col = Color32::from_rgba_unmultiplied(255, 255, 255, 18);
    let c = b_rect.center();
    for dy in [-0.28_f32, -0.14, 0.0, 0.14, 0.28] {
        let y = c.y + b_rect.height() * dy;
        p.line_segment(
            [Pos2::new(b_rect.left() + 12.0, y), Pos2::new(b_rect.right() - 12.0, y)],
            Stroke::new((0.35 * zoom).clamp(1.0, 2.5), trace_col),
        );
    }

    // 2. Four corner mounting holes (gold annular ring + dark drill center)
    let mh_off = (4.2 * zoom).clamp(8.0, 22.0);
    let mh_r = (1.6 * zoom).clamp(3.0, 9.0);
    for pos in [
        Pos2::new(b_rect.left() + mh_off, b_rect.top() + mh_off),
        Pos2::new(b_rect.right() - mh_off, b_rect.top() + mh_off),
        Pos2::new(b_rect.left() + mh_off, b_rect.bottom() - mh_off),
        Pos2::new(b_rect.right() - mh_off, b_rect.bottom() - mh_off),
    ] {
        p.circle_filled(pos, mh_r * 1.45, gold);
        p.circle_filled(pos, mh_r * 0.85, Color32::from_rgb(13, 16, 22));
    }

    // 3. Metallic USB / VCOM connector silhouette on the left edge
    let usb_w = (8.5 * zoom).clamp(12.0, 36.0);
    let usb_h = (11.0 * zoom).clamp(16.0, 48.0);
    let usb_rect = Rect::from_center_size(
        Pos2::new(b_rect.left() + usb_w * 0.38, c.y),
        Vec2::new(usb_w, usb_h),
    );
    p.rect_filled(usb_rect, CornerRadius::same(2), Color32::from_rgb(176, 184, 196));
    p.rect_stroke(
        usb_rect,
        CornerRadius::same(2),
        Stroke::new(1.2_f32, Color32::from_rgb(92, 100, 114)),
        StrokeKind::Inside,
    );

    // 4. Centered matte-dark QFP/QFN MCU silicon package with silver gull-wing leads
    let chip_side = (b_rect.width().min(b_rect.height()) * 0.34).clamp(24.0, 128.0);
    let chip_rect = Rect::from_center_size(c, Vec2::splat(chip_side));
    let lead_len = (chip_side * 0.14).clamp(3.0, 12.0);
    let lead_stroke = Stroke::new((chip_side * 0.032).clamp(1.0, 3.0), Color32::from_rgb(206, 214, 224));
    let n_leads = 8usize;
    for k in 0..n_leads {
        let t = (k as f32 + 0.5) / n_leads as f32;
        let lx = chip_rect.left() + chip_side * (0.12 + 0.76 * t);
        let ly = chip_rect.top() + chip_side * (0.12 + 0.76 * t);
        p.line_segment([Pos2::new(lx, chip_rect.top() - lead_len), Pos2::new(lx, chip_rect.top())], lead_stroke);
        p.line_segment([Pos2::new(lx, chip_rect.bottom()), Pos2::new(lx, chip_rect.bottom() + lead_len)], lead_stroke);
        p.line_segment([Pos2::new(chip_rect.left() - lead_len, ly), Pos2::new(chip_rect.left(), ly)], lead_stroke);
        p.line_segment([Pos2::new(chip_rect.right(), ly), Pos2::new(chip_rect.right() + lead_len, ly)], lead_stroke);
    }
    p.rect_filled(chip_rect, CornerRadius::same(3), Color32::from_rgb(30, 34, 42));
    p.rect_stroke(
        chip_rect,
        CornerRadius::same(3),
        Stroke::new(1.3_f32, Color32::from_rgb(106, 118, 134)),
        StrokeKind::Inside,
    );
    let dot_r = (chip_side * 0.045).clamp(2.0, 5.5);
    p.circle_filled(chip_rect.min + Vec2::splat(dot_r * 2.4), dot_r, Color32::from_rgb(218, 224, 234));

    // Laser-etched MCU device + architecture category on the IC body
    let dev_lbl = if !b.device.is_empty() {
        b.device.to_ascii_uppercase()
    } else {
        b.id.to_ascii_uppercase()
    };
    let dev_font = (chip_side / (dev_lbl.len().max(7) as f32 * 0.66)).clamp(7.0, 14.0);
    p.text(
        chip_rect.center() - Vec2::new(0.0, dev_font * 0.45),
        Align2::CENTER_CENTER,
        &dev_lbl,
        FontId::monospace(dev_font),
        Color32::from_rgb(230, 236, 244),
    );
    let cat_lbl = if !b.category.is_empty() {
        b.category.to_ascii_uppercase()
    } else {
        "MCU".to_string()
    };
    p.text(
        chip_rect.center() + Vec2::new(0.0, dev_font * 0.72),
        Align2::CENTER_CENTER,
        cat_lbl,
        FontId::monospace((dev_font * 0.78).clamp(6.5, 11.0)),
        gold,
    );

    // 5. Top silkscreen board title + part/vendor/form-factor subtitle
    let title_font = (b_rect.width() / 28.0).clamp(9.0, 15.0);
    let title_y = b_rect.top() + (mh_off + 2.0).max(12.0);
    p.text(
        Pos2::new(c.x, title_y),
        Align2::CENTER_TOP,
        &b.name,
        FontId::monospace(title_font),
        silk,
    );
    let mut sub_bits = Vec::new();
    if !b.vendor.is_empty() {
        sub_bits.push(b.vendor.as_str());
    }
    if !b.part.is_empty() {
        sub_bits.push(b.part.as_str());
    }
    if !b.form_factor.is_empty() {
        sub_bits.push(b.form_factor.as_str());
    }
    if !sub_bits.is_empty() && b_rect.height() > 90.0 {
        p.text(
            Pos2::new(c.x, title_y + title_font + 3.0),
            Align2::CENTER_TOP,
            sub_bits.join(" · "),
            FontId::monospace((title_font * 0.76).clamp(7.5, 11.5)),
            silk_dim,
        );
    }

    // 6. Bottom silkscreen feature badges (LED0 / SW0 / VCOM) + board dimensions
    let badge_y = b_rect.bottom() - (mh_off + 4.0).max(14.0);
    let badge_font = (title_font * 0.78).clamp(7.5, 11.0);
    let badges = [
        ("LED0", Color32::from_rgb(255, 200, 62)),
        ("SW0", Color32::from_rgb(138, 198, 255)),
        ("VCOM", Color32::from_rgb(92, 232, 166)),
    ];
    let b_gap = (badge_font * 4.4).clamp(32.0, 62.0);
    let start_x = c.x - b_gap;
    for (i, (lbl, col)) in badges.iter().enumerate() {
        let bx = start_x + i as f32 * b_gap;
        let br = Rect::from_center_size(Pos2::new(bx, badge_y), Vec2::new(b_gap - 6.0, badge_font + 6.0));
        p.rect_filled(br, CornerRadius::same(3), Color32::from_rgba_unmultiplied(10, 14, 20, 150));
        p.rect_stroke(br, CornerRadius::same(3), Stroke::new(1.0_f32, col.gamma_multiply(0.7)), StrokeKind::Inside);
        p.text(br.center(), Align2::CENTER_CENTER, *lbl, FontId::monospace(badge_font), *col);
    }
}

/// Compact procedural PCB card thumbnail for `top.svg` boards inside the 840-board Picker modal.
pub fn paint_mini_pcb_thumb(
    sp: &Painter,
    stage_rect: Rect,
    category: &str,
    vendor: &str,
    device: &str,
    board_id: &str,
    size_mm: [f32; 2],
) {
    let (mask_fill, mask_rim, gold) = pcb_mask_palette(category, vendor);
    let avail = stage_rect.shrink(9.0);
    let aspect = (size_mm[0] / size_mm[1].max(10.0)).clamp(0.65, 2.2);
    let mut w = avail.width();
    let mut h = w / aspect;
    if h > avail.height() {
        h = avail.height();
        w = h * aspect;
    }
    let pcb = Rect::from_center_size(avail.center(), Vec2::new(w.max(46.0), h.max(36.0)));

    // Shadow + PCB mask + rim
    sp.rect_filled(pcb.translate(Vec2::new(2.0, 3.0)), CornerRadius::same(4), Color32::from_rgba_unmultiplied(0, 0, 0, 120));
    sp.rect_filled(pcb, CornerRadius::same(4), mask_fill);
    sp.rect_stroke(pcb, CornerRadius::same(4), Stroke::new(1.2_f32, mask_rim), StrokeKind::Inside);

    // 4 corner mounting holes
    for pos in [
        pcb.left_top() + Vec2::new(5.0, 5.0),
        pcb.right_top() + Vec2::new(-5.0, 5.0),
        pcb.left_bottom() + Vec2::new(5.0, -5.0),
        pcb.right_bottom() + Vec2::new(-5.0, -5.0),
    ] {
        sp.circle_filled(pos, 2.6, gold);
        sp.circle_filled(pos, 1.3, Color32::from_rgb(10, 13, 18));
    }

    // Mini USB connector on left edge
    let usb = Rect::from_center_size(Pos2::new(pcb.left() + 3.0, pcb.center().y), Vec2::new(7.0, 12.0));
    sp.rect_filled(usb, CornerRadius::same(1), Color32::from_rgb(176, 184, 196));

    // Mini dark QFP chip centered on PCB
    let ic_sz = (pcb.height() * 0.48).clamp(18.0, 34.0);
    let ic = Rect::from_center_size(pcb.center(), Vec2::splat(ic_sz));
    let lead_s = Stroke::new(1.0_f32, Color32::from_rgb(198, 206, 218));
    for k in 0..4 {
        let off = ic_sz * (0.2 + 0.6 * (k as f32 / 3.0));
        sp.line_segment([Pos2::new(ic.left() + off, ic.top() - 3.0), Pos2::new(ic.left() + off, ic.top())], lead_s);
        sp.line_segment([Pos2::new(ic.left() + off, ic.bottom()), Pos2::new(ic.left() + off, ic.bottom() + 3.0)], lead_s);
        sp.line_segment([Pos2::new(ic.left() - 3.0, ic.top() + off), Pos2::new(ic.left(), ic.top() + off)], lead_s);
        sp.line_segment([Pos2::new(ic.right(), ic.top() + off), Pos2::new(ic.right() + 3.0, ic.top() + off)], lead_s);
    }
    sp.rect_filled(ic, CornerRadius::same(2), Color32::from_rgb(28, 32, 40));
    sp.rect_stroke(ic, CornerRadius::same(2), Stroke::new(0.9_f32, Color32::from_rgb(112, 124, 140)), StrokeKind::Inside);

    // Mini LED0 + SW0 dots in bottom-right
    sp.circle_filled(pcb.right_bottom() + Vec2::new(-14.0, -8.0), 2.3, Color32::from_rgb(255, 200, 62));
    sp.rect_filled(
        Rect::from_center_size(pcb.right_bottom() + Vec2::new(-24.0, -8.0), Vec2::splat(5.0)),
        CornerRadius::same(1),
        Color32::from_rgb(206, 214, 224),
    );

    // Subtle device/id silkscreen caption along bottom of stage
    let lbl = if !device.is_empty() { device } else { board_id };
    let short_lbl: String = lbl.to_ascii_uppercase().chars().take(16).collect();
    sp.text(
        Pos2::new(pcb.center().x, pcb.top() + 5.0),
        Align2::CENTER_TOP,
        short_lbl,
        FontId::monospace(8.5),
        Color32::from_rgba_unmultiplied(238, 242, 248, 210),
    );
}

/// Render the full interactive native `egui` Board + Clicks + Breadboard Parts & Wires Bench!
#[allow(clippy::too_many_arguments)]
pub fn paint_full_bench(
    ui: &mut Ui,
    rect: Rect,
    pal: &JacPalette,
    ws: &WorkspaceGeom,
    bench: &mut BenchData,
    bstate: &BenchStateData,
    board_leds_on: &HashMap<String, bool>,
    plugged_clicks: &[(String, String)],
    click_state: &HashMap<String, Value>,
    oled_textures: &HashMap<String, (u64, TextureHandle)>,
    click_values: &HashMap<String, HashMap<String, f64>>,
    state: &mut BenchCanvasState,
) -> Vec<BenchAction> {
    let mut actions = Vec::new();
    let p = ui.painter_at(rect);

    // Subtle dark lab-mat background with faint 10mm engineering grid
    let bg = Color32::from_rgb(13, 16, 22);
    p.rect_filled(rect, CornerRadius::ZERO, bg);

    // Auto-fit once we know the board size
    if !state.fitted {
        if let Some(ref b) = ws.board {
            let vw = (b.view_size_mm[0] + 24.0).max(150.0);
            let vh = (b.view_size_mm[1] + 18.0).max(110.0);
            let zx = (rect.width() * 0.90) / vw;
            let zy = (rect.height() * 0.90) / vh;
            state.zoom = zx.min(zy).clamp(2.5, 14.0);
            state.cam_center = Vec2::new(vw * 0.47, b.view_size_mm[1] * 0.50);
            state.fitted = true;
        }
    }

    let response = ui.interact(rect, ui.id().with("sim_bench_canvas"), egui::Sense::click_and_drag());

    // Coordinate conversion helpers: stage mm <-> screen px
    let stage_to_screen = |mm: Vec2, cam: Vec2, zoom: f32| -> Pos2 {
        rect.center() + (mm - cam) * zoom
    };
    let screen_to_stage = |pos: Pos2, cam: Vec2, zoom: f32| -> Vec2 {
        (pos - rect.center()) / zoom + cam
    };

    // Mouse-wheel zoom around cursor
    if response.hovered() {
        let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll_y.abs() > 0.5 {
            let hover_pos = ui.input(|i| i.pointer.hover_pos()).unwrap_or(rect.center());
            let before = screen_to_stage(hover_pos, state.cam_center, state.zoom);
            let factor = (1.0 + scroll_y * 0.002).clamp(0.75, 1.35);
            state.zoom = (state.zoom * factor).clamp(2.0, 28.0);
            let after = screen_to_stage(hover_pos, state.cam_center, state.zoom);
            state.cam_center += before - after;
        }
    }

    // Keyboard shortcuts (Esc cancels wire, Del deletes selected part/anchor, R rotates selected part)
    if response.hovered() || ui.ctx().memory(|m| m.focused().is_none()) {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            state.wire_start = None;
            state.wire_mode = false;
        }
        if ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace)) {
            if let Some(ref pid) = state.selected_part.clone() {
                bench.parts.retain(|pt| pt.get("id").and_then(|v| v.as_str()) != Some(pid));
                let prefix = format!("{pid}.");
                bench.wires.retain(|w| !w[0].starts_with(&prefix) && !w[1].starts_with(&prefix));
                state.selected_part = None;
                actions.push(BenchAction::CommitBench(bench.clone()));
            } else if let Some(ref aid) = state.selected_anchor.clone() {
                bench.anchors.remove(aid);
                bench.wires.retain(|w| w[0] != *aid && w[1] != *aid);
                state.selected_anchor = None;
                actions.push(BenchAction::CommitBench(bench.clone()));
            }
        }
        if ui.input(|i| i.key_pressed(egui::Key::R)) {
            if let Some(ref pid) = state.selected_part.clone() {
                if let Some(pt) = bench.parts.iter_mut().find(|x| x.get("id").and_then(|v| v.as_str()) == Some(pid)) {
                    let cur = pt.get("rot").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    pt["rot"] = json!((cur + 90.0) % 360.0);
                    actions.push(BenchAction::CommitBench(bench.clone()));
                }
            }
        }
    }

    // Subtle 10mm bench grid
    let tl_mm = screen_to_stage(rect.min, state.cam_center, state.zoom);
    let br_mm = screen_to_stage(rect.max, state.cam_center, state.zoom);
    let step_mm = if state.zoom >= 5.0 { 10.0 } else { 20.0 };
    let gx0 = (tl_mm.x / step_mm).floor() as i32;
    let gx1 = (br_mm.x / step_mm).ceil() as i32;
    let gy0 = (tl_mm.y / step_mm).floor() as i32;
    let gy1 = (br_mm.y / step_mm).ceil() as i32;
    let grid_col = Color32::from_rgba_unmultiplied(120, 145, 180, 16);
    for gx in gx0..=gx1 {
        let sx = stage_to_screen(Vec2::new(gx as f32 * step_mm, 0.0), state.cam_center, state.zoom).x;
        p.vline(sx, rect.y_range(), Stroke::new(1.0_f32, grid_col));
    }
    for gy in gy0..=gy1 {
        let sy = stage_to_screen(Vec2::new(0.0, gy as f32 * step_mm), state.cam_center, state.zoom).y;
        p.hline(rect.x_range(), sy, Stroke::new(1.0_f32, grid_col));
    }

    // Track every wireable endpoint's screen position `(end_id -> (Pos2, tooltip))`,
    // outward escape direction, and keepout obstacle rects for clean orthogonal wire routing.
    let mut end_positions: HashMap<String, (Pos2, String)> = HashMap::new();
    let mut end_dirs: HashMap<String, Vec2> = HashMap::new();
    let mut obstacles: Vec<Rect> = Vec::new();
    let mut board_center_for_dirs: Option<Pos2> = None;

    // 1. Render Dev Board + Adapter + Clicks + Live Overlays
    if let Some(ref b) = ws.board {
        let vx0 = b.view_origin_mm[0];
        let vy0 = b.view_origin_mm[1];
        let gerber_to_stage = |mm: [f32; 2]| Vec2::new(mm[0] - vx0, vy0 - mm[1]);

        let b_tl_mm = gerber_to_stage(b.origin_mm);
        let b_tl = stage_to_screen(b_tl_mm, state.cam_center, state.zoom);
        let b_sz = Vec2::new(b.size_mm[0] * state.zoom, b.size_mm[1] * state.zoom);
        let b_rect = Rect::from_min_size(b_tl, b_sz);

        // Soft drop shadow behind dev board
        p.rect_filled(
            b_rect.translate(Vec2::new(4.0, 6.0)),
            CornerRadius::same(6),
            Color32::from_rgba_unmultiplied(0, 0, 0, 110),
        );

        let board_img_path = format!("/boards/{}/{}", b.id, b.image);
        if b.id.starts_with("chip-") {
            // Native vector IC package renderer ONLY for bare synthesized chips (zero pixelation at any zoom)
            p.rect_filled(b_rect, CornerRadius::same(6), Color32::from_rgb(15, 19, 27));
            p.rect_stroke(
                b_rect,
                CornerRadius::same(6),
                Stroke::new(1.0_f32, Color32::from_rgb(42, 52, 68)),
                StrokeKind::Inside,
            );

            // Derive silicon body bounds from perimeter package pins (excluding center EP pad)
            let name_up = b.name.to_ascii_uppercase();
            let is_dip = name_up.contains("DIP")
                || name_up.contains("SOIC")
                || name_up.contains("SSOP")
                || name_up.contains("MSOP");
            let is_lga = name_up.contains("LGA");
            let mut min_x = f32::MAX;
            let mut max_x = f32::MIN;
            let mut min_y = f32::MAX;
            let mut max_y = f32::MIN;
            let mut has_ep = false;
            let mut perimeter: Vec<(&HeaderHole, Pos2)> = Vec::new();
            for h in &ws.holes {
                let sp = stage_to_screen(gerber_to_stage(h.at_mm), state.cam_center, state.zoom);
                if h.label.ends_with(" EP") || h.label == "EP" {
                    has_ep = true;
                    continue;
                }
                min_x = min_x.min(sp.x);
                max_x = max_x.max(sp.x);
                min_y = min_y.min(sp.y);
                max_y = max_y.max(sp.y);
                perimeter.push((h, sp));
            }
            let body_rect = if min_x < max_x && min_y < max_y {
                let lead_px = ((if is_dip { 1.15 } else if name_up.contains("QFP") { 0.95 } else { 0.35 }) * state.zoom).max(2.0);
                let top_inset = if is_dip {
                    (1.2 * state.zoom).max(4.0)
                } else if is_lga {
                    (2.8 * state.zoom).max(10.0)
                } else {
                    lead_px
                };
                Rect::from_min_max(
                    Pos2::new(min_x + lead_px, min_y + if is_dip { -top_inset } else if is_lga { -top_inset } else { lead_px }),
                    Pos2::new(max_x - lead_px, max_y + if is_dip { top_inset } else { -lead_px }),
                )
            } else {
                b_rect.shrink(b_rect.width().min(b_rect.height()) * 0.22)
            };

            // Metallic leads from each pin terminal into the IC body
            let lead_stroke = Stroke::new((state.zoom * 0.24).clamp(1.2, 6.0), Color32::from_rgb(193, 199, 208));
            for (_, sp) in &perimeter {
                let clamped = Pos2::new(
                    sp.x.clamp(body_rect.left(), body_rect.right()),
                    sp.y.clamp(body_rect.top(), body_rect.bottom()),
                );
                p.line_segment([*sp, clamped], lead_stroke);
            }

            // Matte dark epoxy IC package body
            obstacles.push(body_rect.expand(4.0));
            board_center_for_dirs = Some(body_rect.center());
            p.rect_filled(body_rect, CornerRadius::same(3), Color32::from_rgb(37, 42, 50));
            p.rect_stroke(
                body_rect,
                CornerRadius::same(3),
                Stroke::new(1.5_f32, Color32::from_rgb(122, 134, 150)),
                StrokeKind::Inside,
            );

            // RF Antenna keepout strip for LGA wireless modules
            if is_lga {
                let ant_h = (body_rect.height() * 0.18).clamp(8.0, 42.0);
                let ant_rect = Rect::from_min_size(
                    body_rect.min + Vec2::new(4.0, 4.0),
                    Vec2::new((body_rect.width() - 8.0).max(10.0), ant_h),
                );
                p.rect_filled(ant_rect, CornerRadius::same(2), Color32::from_rgb(27, 38, 54));
                p.rect_stroke(ant_rect, CornerRadius::same(2), Stroke::new(1.0_f32, Color32::from_rgb(77, 120, 168)), StrokeKind::Inside);
                if ant_h >= 12.0 {
                    p.text(ant_rect.center(), Align2::CENTER_CENTER, "RF ANTENNA", FontId::monospace((ant_h * 0.5).clamp(7.0, 12.0)), Color32::from_rgb(128, 174, 224));
                }
            } else if is_dip {
                // Classic DIP half-moon notch at top center
                let nr = (body_rect.width() * 0.14).clamp(4.0, 18.0);
                p.circle_filled(Pos2::new(body_rect.center().x, body_rect.top()), nr, Color32::from_rgb(15, 19, 27));
                p.circle_stroke(Pos2::new(body_rect.center().x, body_rect.top()), nr, Stroke::new(1.2_f32, Color32::from_rgb(122, 134, 150)));
            }

            // Pin-1 orientation dot upper-left
            let dot_r = (body_rect.width().min(body_rect.height()) * 0.035).clamp(2.5, 8.0);
            let dot_y = if is_lga { body_rect.top() + body_rect.height() * 0.28 } else { body_rect.top() + dot_r * 3.0 };
            p.circle_filled(Pos2::new(body_rect.left() + dot_r * 3.0, dot_y), dot_r, Color32::from_rgb(220, 226, 234));

            // Optional center exposed pad outline
            if has_ep {
                let ep_sz = (body_rect.width().min(body_rect.height()) * 0.34).max(12.0);
                let ep_rect = Rect::from_center_size(body_rect.center() + Vec2::new(0.0, ep_sz * 0.35), Vec2::splat(ep_sz));
                p.rect_stroke(ep_rect, CornerRadius::same(2), Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(162, 170, 181, 140)), StrokeKind::Inside);
            }

            // Laser-etched device & package markings on the silicon package
            let (dev_lbl, pkg_lbl) = b.name.split_once('·').map(|(a, c)| (a.trim(), c.trim())).unwrap_or((b.name.as_str(), ""));
            let title_sz = (body_rect.width() / (dev_lbl.len().max(8) as f32 * 0.68)).clamp(8.5, 22.0);
            p.text(
                body_rect.center() - Vec2::new(0.0, title_sz * 0.55),
                Align2::CENTER_CENTER,
                dev_lbl,
                FontId::monospace(title_sz),
                Color32::from_rgb(224, 230, 238),
            );
            if !pkg_lbl.is_empty() {
                p.text(
                    body_rect.center() + Vec2::new(0.0, title_sz * 0.65),
                    Align2::CENTER_CENTER,
                    pkg_lbl,
                    FontId::monospace((title_sz * 0.78).clamp(8.0, 16.0)),
                    Color32::from_rgb(164, 178, 196),
                );
            }

            // Crisp perimeter pin names when zoomed in enough to read cleanly
            let pin_font = (state.zoom * if is_dip { 0.85 } else { 0.28 }).clamp(6.5, 11.0);
            if pin_font >= 7.5 {
                let b_cx = body_rect.center().x;
                let b_cy = body_rect.center().y;
                for (h, sp) in &perimeter {
                    let on_left = sp.x < body_rect.left() - 0.5;
                    let on_right = sp.x > body_rect.right() + 0.5;
                    let on_top = sp.y < body_rect.top() - 0.5;
                    let on_bot = sp.y > body_rect.bottom() + 0.5;
                    if on_left {
                        p.text(Pos2::new(sp.x - 5.0, sp.y), Align2::RIGHT_CENTER, &h.label, FontId::monospace(pin_font), Color32::from_rgb(212, 220, 232));
                    } else if on_right {
                        p.text(Pos2::new(sp.x + 5.0, sp.y), Align2::LEFT_CENTER, &h.label, FontId::monospace(pin_font), Color32::from_rgb(212, 220, 232));
                    } else if on_top && (perimeter.len() <= 64 || state.zoom >= 24.0) {
                        let _ = (b_cx, b_cy);
                        p.text(Pos2::new(sp.x, sp.y - 5.0), Align2::CENTER_BOTTOM, h.label.split_whitespace().last().unwrap_or(&h.label), FontId::monospace(pin_font * 0.88), Color32::from_rgb(212, 220, 232));
                    } else if on_bot && (perimeter.len() <= 64 || state.zoom >= 24.0) {
                        p.text(Pos2::new(sp.x, sp.y + 5.0), Align2::CENTER_TOP, h.label.split_whitespace().last().unwrap_or(&h.label), FontId::monospace(pin_font * 0.88), Color32::from_rgb(212, 220, 232));
                    }
                }
            }
        } else if b.image.ends_with(".svg") || b.image.is_empty() {
            // Crisp procedural PCB board renderer for all 753 `top.svg` dev boards!
            obstacles.push(b_rect.expand(4.0));
            board_center_for_dirs = Some(b_rect.center());
            paint_procedural_pcb_board(&p, b_rect, b, state.zoom);
        } else if let Some(tex) = state.textures.get(&board_img_path) {
            board_center_for_dirs = Some(b_rect.center());
            p.image(
                tex.id(),
                b_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            if state.requested_imgs.insert(board_img_path.clone()) {
                actions.push(BenchAction::RequestImage { url_path: board_img_path });
            }
            p.rect_filled(b_rect, CornerRadius::same(6), Color32::from_rgb(24, 34, 48));
            p.rect_stroke(b_rect, CornerRadius::same(6), Stroke::new(1.5_f32, pal.border), StrokeKind::Inside);
            p.text(b_rect.center(), Align2::CENTER_CENTER, &b.name, FontId::proportional(13.0), pal.dim);
        }

        // Subtle label above dev board
        p.text(
            Pos2::new(b_rect.min.x + 2.0, b_rect.min.y - 8.0),
            Align2::LEFT_BOTTOM,
            format!("{} ({})", b.name, b.id),
            FontId::monospace(10.0),
            pal.dim,
        );

        // On-board glowing LEDs
        for led in &b.leds {
            let pos = stage_to_screen(gerber_to_stage(led.at_mm), state.cam_center, state.zoom);
            let on = board_leds_on.get(&led.id).copied().unwrap_or(false);
            let r = (1.6 * state.zoom).clamp(3.0, 14.0);
            if on {
                p.circle_filled(pos, r * 2.4, led.color.gamma_multiply(0.22));
                p.circle_filled(pos, r * 1.4, led.color.gamma_multiply(0.55));
                p.circle_filled(pos, r * 0.75, Color32::WHITE);
            } else {
                p.circle_stroke(pos, r * 0.85, Stroke::new(1.0_f32, led.color.gamma_multiply(0.35)));
            }
        }

        // Interactive on-board buttons (SW0, RESET)
        let pointer_pos = ui.input(|i| i.pointer.interact_pos());
        let primary_down = ui.input(|i| i.pointer.primary_down());
        for bt in &b.buttons {
            let center = stage_to_screen(gerber_to_stage(bt.at_mm), state.cam_center, state.zoom);
            let sz = Vec2::new(
                (bt.size_mm[0] * state.zoom).max(16.0),
                (bt.size_mm[1] * state.zoom).max(16.0),
            );
            let brect = Rect::from_center_size(center, sz);
            let hovered = pointer_pos.map(|pp| brect.contains(pp)).unwrap_or(false);
            let is_held = state.held_board_btn.as_deref() == Some(bt.action.as_str());
            if hovered && ui.input(|i| i.pointer.primary_pressed()) && !state.wire_mode {
                state.held_board_btn = Some(bt.action.clone());
                actions.push(BenchAction::PressBoardButton {
                    action: bt.action.clone(),
                    pressed: true,
                });
            }
            if is_held && !primary_down {
                state.held_board_btn = None;
                actions.push(BenchAction::PressBoardButton {
                    action: bt.action.clone(),
                    pressed: false,
                });
            }
            if hovered || is_held {
                p.rect_filled(
                    brect,
                    CornerRadius::same(4),
                    if is_held {
                        pal.accent.gamma_multiply(0.38)
                    } else {
                        pal.accent.gamma_multiply(0.16)
                    },
                );
                p.rect_stroke(
                    brect,
                    CornerRadius::same(4),
                    Stroke::new(1.4_f32, pal.accent),
                    StrokeKind::Inside,
                );
                p.text(
                    Pos2::new(center.x, brect.min.y - 4.0),
                    Align2::CENTER_BOTTOM,
                    &bt.id,
                    FontId::monospace(9.5),
                    pal.fg,
                );
            }
        }

        // Board pin header holes (wireable straight onto the breadboard!)
        let hole_r = (0.75 * state.zoom).clamp(2.2, 6.5);
        for hole in &ws.holes {
            let pos = stage_to_screen(gerber_to_stage(hole.at_mm), state.cam_center, state.zoom);
            let tip = format!(
                "{} · {} ({})",
                hole.key.trim_start_matches("hole:"),
                hole.label,
                hole.net.as_deref().unwrap_or("NC")
            );
            let is_hovered = pointer_pos.map(|pp| pp.distance(pos) <= hole_r + 3.5).unwrap_or(false);
            let is_wired = bench.wires.iter().any(|w| w[0] == hole.key || w[1] == hole.key);
            if hole.net.is_some() {
                end_positions.insert(hole.key.clone(), (pos, tip.clone()));
                if let Some(bc) = board_center_for_dirs {
                    let d = pos - bc;
                    let dir = if d.x.abs() >= d.y.abs() {
                        Vec2::new(if d.x >= 0.0 { 1.0 } else { -1.0 }, 0.0)
                    } else {
                        Vec2::new(0.0, if d.y >= 0.0 { 1.0 } else { -1.0 })
                    };
                    end_dirs.insert(hole.key.clone(), dir);
                }
                let col = if is_hovered {
                    pal.accent
                } else if is_wired {
                    Color32::from_rgb(245, 198, 66)
                } else if state.wire_mode {
                    Color32::from_rgba_unmultiplied(240, 195, 72, 190)
                } else {
                    Color32::from_rgba_unmultiplied(240, 195, 72, 95)
                };
                p.circle_stroke(pos, hole_r, Stroke::new(if is_hovered { 2.0_f32 } else { 1.1_f32 }, col));
                if is_hovered {
                    p.circle_filled(pos, hole_r * 0.55, pal.accent);
                    let badge_pos = pos + Vec2::new(10.0, -14.0);
                    let badge = Rect::from_min_size(badge_pos, Vec2::new(tip.len() as f32 * 6.0 + 12.0, 18.0));
                    p.rect_filled(badge, CornerRadius::same(4), Color32::from_rgba_unmultiplied(15, 19, 27, 235));
                    p.rect_stroke(badge, CornerRadius::same(4), Stroke::new(1.0_f32, pal.border), StrokeKind::Inside);
                    p.text(badge.center(), Align2::CENTER_CENTER, &tip, FontId::monospace(9.5), pal.fg);
                }
            }
        }

        // Plugged Click boards & adapters snapped onto board headers!
        for h in &b.headers {
            let Some((_, click_id)) = plugged_clicks.iter().find(|(s, _)| s == &h.slot) else {
                continue;
            };
            let Some(cdef) = ws.clicks.get(click_id) else {
                continue;
            };

            let mut dx = 0.0_f32;
            let mut dy = 0.0_f32;
            let mut sock_at = h.socket_at_mm;
            let mut sock_rot = h.socket_rot_deg;

            if let Some(ref ad_id) = h.adapter {
                if let Some(ad) = ws.adapters.get(ad_id) {
                    dx = h.at_mm[0] - ad.header_at_mm[0];
                    dy = h.at_mm[1] - ad.header_at_mm[1];
                    let ad_center_gerber = [
                        ad.origin_mm[0] + ad.size_mm[0] * 0.5 + dx,
                        ad.origin_mm[1] - ad.size_mm[1] * 0.5 + dy,
                    ];
                    let ad_center = stage_to_screen(gerber_to_stage(ad_center_gerber), state.cam_center, state.zoom);
                    let ad_sz = Vec2::new(ad.size_mm[0] * state.zoom, ad.size_mm[1] * state.zoom);
                    let ad_path = format!("/adapters/{}", ad.image);
                    if let Some(tex) = state.textures.get(&ad_path) {
                        paint_rotated_image(&p, tex.id(), ad_center, ad_sz, 0.0, Color32::WHITE);
                    } else if !ad.image.is_empty() && state.requested_imgs.insert(ad_path.clone()) {
                        actions.push(BenchAction::RequestImage { url_path: ad_path });
                    }
                    sock_at = Some(ad.socket_at_mm);
                    sock_rot = ad.socket_rot_deg;
                }
            }

            let (click_center_gerber, rot_deg) = if let Some(sa) = sock_at {
                let hc = cdef.header_center_mm;
                let ox = cdef.origin_mm[0] + cdef.size_mm[0] * 0.5 - hc[0];
                let oy = cdef.origin_mm[1] - cdef.size_mm[1] * 0.5 - hc[1];
                let r = sock_rot.to_radians();
                let cx = sa[0] + dx + ox * r.cos() + oy * r.sin();
                let cy = sa[1] + dy - ox * r.sin() + oy * r.cos();
                ([cx, cy], sock_rot)
            } else {
                (h.click_at_mm.unwrap_or(h.at_mm), 0.0)
            };

            let click_center_stage = gerber_to_stage(click_center_gerber);
            let click_center_px = stage_to_screen(click_center_stage, state.cam_center, state.zoom);
            let click_sz_px = Vec2::new(cdef.size_mm[0] * state.zoom, cdef.size_mm[1] * state.zoom);

            let click_path = format!("/clicks/{}", cdef.image);
            if let Some(tex) = state.textures.get(&click_path) {
                paint_rotated_image(&p, tex.id(), click_center_px, click_sz_px, rot_deg, Color32::WHITE);
            } else {
                if !cdef.image.is_empty() && state.requested_imgs.insert(click_path.clone()) {
                    actions.push(BenchAction::RequestImage { url_path: click_path });
                }
                let r_box = Rect::from_center_size(click_center_px, click_sz_px);
                p.rect_filled(r_box, CornerRadius::same(4), Color32::from_rgb(38, 22, 26));
                p.text(click_center_px, Align2::CENTER_CENTER, &cdef.name, FontId::monospace(9.5), pal.fg);
            }

            // Helper: map a Click-local Gerber point [mx, my] onto rotated screen coordinates
            let click_local_to_screen = |mm: [f32; 2]| -> Pos2 {
                let lx = mm[0] - (cdef.origin_mm[0] + cdef.size_mm[0] * 0.5);
                let ly = (cdef.origin_mm[1] - cdef.size_mm[1] * 0.5) - mm[1];
                let rot_v = rotate_vec2(Vec2::new(lx, ly), rot_deg);
                click_center_px + rot_v * state.zoom
            };

            // Live RGB565 OLED overlay right on the Click glass!
            if let Some(ref panel) = cdef.panel {
                if let Some((_, tex)) = oled_textures.get(&h.slot) {
                    let disp_center = click_local_to_screen(panel.at_mm);
                    let disp_sz = Vec2::new(panel.size_mm[0] * state.zoom, panel.size_mm[1] * state.zoom);
                    paint_rotated_image(
                        &p,
                        tex.id(),
                        disp_center,
                        disp_sz,
                        rot_deg - panel.rotate_deg,
                        Color32::WHITE,
                    );
                }
            }

            // Live 8x8 LED Matrix overlay right on the Click (8x8g, 8x8r, 8x8y, 8x8b) with high-contrast dark mask!
            if let Some(ref mat) = cdef.matrix {
                let key = format!("{}.{}", h.slot, mat.prop);
                let digits: Vec<u8> = click_state
                    .get(&key)
                    .and_then(|v| v.as_str())
                    .map(|s| s.split_whitespace().filter_map(|tok| u8::from_str_radix(tok, 16).ok()).collect())
                    .unwrap_or_default();
                let dot_r = ((mat.dot_size_mm[0].min(mat.dot_size_mm[1]) * 0.46) * state.zoom).clamp(1.8, 7.5);
                for (r_idx, &ry) in mat.rows_mm.iter().enumerate() {
                    let Some(&row_bit) = mat.row_bits.get(r_idx) else { continue };
                    for (c_idx, &cx) in mat.cols_mm.iter().enumerate() {
                        let Some(&dig_idx) = mat.col_digits.get(c_idx) else { continue };
                        let byte = digits.get(dig_idx).copied().unwrap_or(0);
                        let on = ((byte >> row_bit) & 1) != 0;
                        let dp = click_local_to_screen([cx, ry]);
                        if on {
                            p.circle_filled(dp, dot_r * 2.0, mat.color.gamma_multiply(0.32));
                            p.circle_filled(dp, dot_r, mat.color);
                            p.circle_filled(dp, dot_r * 0.45, Color32::WHITE);
                        } else {
                            // High-contrast dark diffuser cap over unlit LED domes so lit text pops cleanly
                            p.circle_filled(dp, dot_r * 0.92, Color32::from_rgba_unmultiplied(6, 10, 14, 195));
                        }
                    }
                }
            }

            // Live 7-Segment Click overlay (`7seg` Click: 2 digits, segments a..g + dp)!
            if let Some(ref s7) = cdef.seg7 {
                let key = format!("{}.{}", h.slot, s7.prop);
                let mask = click_state.get(&key).and_then(|v| v.as_u64()).unwrap_or(0);
                let seg_w = (1.15 * state.zoom).clamp(1.6, 5.5);
                for dig in &s7.digits {
                    let byte = ((mask >> dig.shift) & 0xff) as u32;
                    let w = dig.size_mm[0];
                    let hh = dig.size_mm[1];
                    let [x0, y0] = dig.at_mm; // top-left of digit in Click Gerber mm
                    let pt = |fx: f32, fy: f32| click_local_to_screen([x0 + fx * w, y0 - fy * hh]);
                    let seg_lines: [(&str, (f32, f32), (f32, f32)); 7] = [
                        ("a", (0.20, 0.10), (0.76, 0.10)),
                        ("b", (0.80, 0.14), (0.76, 0.46)),
                        ("c", (0.74, 0.54), (0.70, 0.86)),
                        ("d", (0.16, 0.90), (0.68, 0.90)),
                        ("e", (0.16, 0.54), (0.12, 0.86)),
                        ("f", (0.20, 0.14), (0.16, 0.46)),
                        ("g", (0.20, 0.50), (0.72, 0.50)),
                    ];
                    for (sname, (ax, ay), (bx, by)) in seg_lines {
                        let bit = s7.segments.get(sname).copied().unwrap_or(99);
                        let on = bit < 8 && ((byte >> bit) & 1) != 0;
                        let col = if on { s7.color } else { Color32::from_rgba_unmultiplied(24, 14, 16, 175) };
                        p.line_segment([pt(ax, ay), pt(bx, by)], Stroke::new(seg_w, col));
                    }
                    if let Some(&dp_bit) = s7.segments.get("dp") {
                        let on = dp_bit < 8 && ((byte >> dp_bit) & 1) != 0;
                        let dp_pos = pt(0.90, 0.90);
                        p.circle_filled(
                            dp_pos,
                            (seg_w * 0.65).max(1.5),
                            if on { s7.color } else { Color32::from_rgba_unmultiplied(24, 14, 16, 175) },
                        );
                    }
                }
            }

            // Live Fan / DC Motor Click spinning rotor + RPM overlay (`fan`, `dcmotor`)!
            if let Some(ref rt) = cdef.rotor {
                let key = format!("{}.{}", h.slot, rt.prop);
                let rpm = click_state.get(&key).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let rp = click_local_to_screen(rt.at_mm);
                let r = (rt.size_mm * 0.48 * state.zoom).clamp(10.0, 44.0);
                p.circle_filled(rp, r, Color32::from_rgba_unmultiplied(14, 18, 26, 210));
                p.circle_stroke(rp, r, Stroke::new(1.3_f32, if rpm.abs() > 1.0 { pal.accent } else { pal.border }));
                let t = ui.input(|i| i.time);
                let phase = (t * (rpm / 60.0) * std::f64::consts::TAU) as f32;
                let blades = if rt.is_fan { 5 } else { 3 };
                for bi in 0..blades {
                    let ang = phase + (bi as f32) * (std::f32::consts::TAU / blades as f32);
                    p.line_segment(
                        [rp, rp + Vec2::new(ang.cos() * r * 0.78, ang.sin() * r * 0.78)],
                        Stroke::new(2.2_f32, if rt.is_fan { Color32::from_rgb(88, 166, 255) } else { pal.amber }),
                    );
                }
                p.circle_filled(rp, 3.0, pal.fg);
                p.text(
                    Pos2::new(rp.x, rp.y + r + 7.0),
                    Align2::CENTER_TOP,
                    format!("{:.0} RPM", rpm),
                    FontId::monospace(9.0),
                    pal.fg,
                );
                if rpm.abs() > 1.0 {
                    ui.ctx().request_repaint();
                }
            }

            // Live Servo Click 4-channel angle horns (`servo`)!
            if let Some(ref sv) = cdef.servos {
                let key = format!("{}.{}", h.slot, sv.prop);
                let angles: Vec<f32> = match click_state.get(&key) {
                    Some(Value::Array(arr)) => arr.iter().filter_map(|v| v.as_f64().map(|f| f as f32)).collect(),
                    Some(Value::String(s)) => s.split_whitespace().filter_map(|w| w.parse::<f32>().ok()).collect(),
                    _ => Vec::new(),
                };
                let r = (sv.size_mm * 0.42 * state.zoom).clamp(8.0, 26.0);
                for &(ch, pos_mm) in &sv.servos {
                    let ang_deg = angles.get(ch).copied().unwrap_or(90.0);
                    let sp = click_local_to_screen(pos_mm);
                    p.circle_filled(sp, r, Color32::from_rgba_unmultiplied(18, 22, 30, 215));
                    p.circle_stroke(sp, r, Stroke::new(1.1_f32, pal.border));
                    let rad = (ang_deg - 90.0 + rot_deg).to_radians();
                    p.line_segment(
                        [sp, sp + Vec2::new(rad.cos() * r * 0.85, rad.sin() * r * 0.85)],
                        Stroke::new(2.4_f32, pal.accent),
                    );
                    p.circle_filled(sp, 2.5, pal.fg);
                }
            }

            // Live Color 2 Click illuminated RGB swatch (`color2`)!
            if let Some(ref sw) = cdef.swatch {
                let kv = click_values.get(&h.slot);
                let r_c = kv.and_then(|m| m.get("red")).copied().unwrap_or(128.0).clamp(0.0, 255.0) as u8;
                let g_c = kv.and_then(|m| m.get("green")).copied().unwrap_or(128.0).clamp(0.0, 255.0) as u8;
                let b_c = kv.and_then(|m| m.get("blue")).copied().unwrap_or(128.0).clamp(0.0, 255.0) as u8;
                let lux = kv.and_then(|m| m.get("lux")).copied().unwrap_or(sw.full * 0.3);
                let lit = (lux / sw.full.max(1.0)).clamp(0.15, 1.0) as f32;
                let sp = click_local_to_screen(sw.at_mm);
                let rad = (sw.size_mm * 0.5 * state.zoom).clamp(4.0, 18.0);
                let col = Color32::from_rgb(r_c, g_c, b_c);
                p.circle_filled(sp, rad * (1.2 + lit * 0.8), col.gamma_multiply(0.32 * lit));
                p.circle_filled(sp, rad, col);
                p.circle_stroke(sp, rad, Stroke::new(1.0_f32, Color32::WHITE.gamma_multiply(0.5)));
            }

            // Live text readout overlay right on the Click (rtc6, dac)!
            if let Some(ref td) = cdef.text_disp {
                let key = format!("{}.{}", h.slot, td.prop);
                if let Some(txt) = click_state.get(&key).and_then(|v| v.as_str()) {
                    if !txt.trim().is_empty() {
                        let tp = click_local_to_screen(td.at_mm);
                        let sz = Vec2::new((td.size_mm[0] * state.zoom).max(46.0), (td.size_mm[1] * state.zoom).max(16.0));
                        let tr = Rect::from_center_size(tp, sz);
                        p.rect_filled(tr, CornerRadius::same(3), Color32::from_rgba_unmultiplied(10, 14, 20, 220));
                        p.text(tp, Align2::CENTER_CENTER, txt.trim(), FontId::monospace((sz.y * 0.65).clamp(8.5, 14.0)), td.color);
                    }
                }
            }

            // Live bit-LEDs overlay right on the Click (Rotary 16-LED ring, LED Ring R, Expand 2)!
            if !cdef.bit_leds.is_empty() {
                let key = format!("{}.{}", h.slot, cdef.bit_prop);
                let mask = click_state.get(&key).and_then(|v| v.as_u64()).unwrap_or(0);
                let led_r = (1.1 * state.zoom).clamp(2.2, 8.5);
                for ldef in &cdef.bit_leds {
                    if ((mask >> ldef.bit) & 1) != 0 {
                        let lp = click_local_to_screen(ldef.at_mm);
                        p.circle_filled(lp, led_r * 2.1, cdef.bit_color.gamma_multiply(0.28));
                        p.circle_filled(lp, led_r, cdef.bit_color);
                        p.circle_filled(lp, led_r * 0.45, Color32::WHITE);
                    }
                }
            }

            // Click directly on Rotary Click on the board to step its detent!
            if click_id.starts_with("rotary") && !state.wire_mode {
                let hit_r = (cdef.size_mm[0].min(cdef.size_mm[1]) * 0.42 * state.zoom).clamp(14.0, 48.0);
                if let Some(pp) = pointer_pos {
                    if pp.distance(click_center_px) <= hit_r && ui.input(|i| i.pointer.primary_clicked()) {
                        let cur = click_values
                            .get(&h.slot)
                            .and_then(|m| m.get("position"))
                            .copied()
                            .unwrap_or(0.0);
                        let delta = if pp.x >= click_center_px.x { 1.0 } else { -1.0 };
                        actions.push(BenchAction::SetClickControl {
                            slot: h.slot.clone(),
                            id: "position".into(),
                            value: (cur + delta).clamp(-60.0, 60.0),
                        });
                    }
                }
            }
        }
    }

    // 2. Pre-register Breadboard Anchor & Part Terminal endpoints so wires can render UNDER bodies & badges!
    let mut anchor_items: Vec<(String, Pos2, Rect, Pos2, Color32, String)> = Vec::new();
    let mut anchor_rects: Vec<(String, Rect)> = Vec::new();
    let mut anchor_keys: Vec<String> = bench.anchors.keys().cloned().collect();
    anchor_keys.sort();
    for ak in &anchor_keys {
        let [ax, ay] = bench.anchors[ak];
        let pos = stage_to_screen(Vec2::new(ax, ay), state.cam_center, state.zoom);
        let lbl = ak.trim_start_matches("rail:").trim_start_matches("pin:").to_string();
        let col = net_color(bstate.nets.get(ak).copied(), ak);
        let sz = Vec2::new((lbl.len() as f32 * 6.8 + 20.0).max(44.0), 22.0);
        // Place pill slightly above the wire lug so wires attach cleanly below the badge without crossing text!
        let badge_center = Pos2::new(pos.x, pos.y - 14.0);
        let r = Rect::from_center_size(badge_center, sz);
        let lug = Pos2::new(pos.x, pos.y);
        end_positions.insert(ak.clone(), (lug, ak.clone()));
        anchor_rects.push((ak.clone(), r.union(Rect::from_center_size(lug, Vec2::splat(14.0)))));
        anchor_items.push((ak.clone(), badge_center, r, lug, col, lbl));
    }

    let pointer_pos = ui.input(|i| i.pointer.hover_pos());
    for pt in &bench.parts {
        let pid = pt.get("id").and_then(|v| v.as_str()).unwrap_or("p");
        let ptype = pt.get("type").and_then(|v| v.as_str()).unwrap_or("resistor");
        let px = pt.get("x").and_then(|v| v.as_f64()).unwrap_or(90.0) as f32;
        let py = pt.get("y").and_then(|v| v.as_f64()).unwrap_or(40.0) as f32;
        let rot = pt.get("rot").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
        let center = stage_to_screen(Vec2::new(px, py), state.cam_center, state.zoom);
        let body_r = (6.0 * state.zoom).clamp(14.0, 44.0);
        obstacles.push(Rect::from_center_size(
            center,
            Vec2::new(body_r * 1.45, body_r * 1.2),
        ));
        for (tname, dx, dy) in part_terminals(ptype) {
            let off = rotate_vec2(Vec2::new(*dx, *dy), rot) * state.zoom;
            let tpos = center + off;
            let end_id = format!("{pid}.{tname}");
            let tip = match bstate.nets.get(&end_id).copied() {
                Some(v) => format!("{end_id} ({v:.2} V)"),
                None => end_id.clone(),
            };
            end_positions.insert(end_id.clone(), (tpos, tip));
            let dir = if off.x.abs() >= off.y.abs() {
                Vec2::new(if off.x >= 0.0 { 1.0 } else { -1.0 }, 0.0)
            } else {
                Vec2::new(0.0, if off.y >= 0.0 { 1.0 } else { -1.0 })
            };
            end_dirs.insert(end_id, dir);
        }
    }

    // 3. Render Orthogonal Obstacle-Avoiding Wires & Power/GND Bus Rails UNDERNEATH parts & badges
    let mut hovered_wire_idx: Option<usize> = None;
    let mut hovered_wire_dist = 8.0_f32;
    let mut endpoint_degree: HashMap<String, usize> = HashMap::new();
    for [a, b] in &bench.wires {
        *endpoint_degree.entry(a.clone()).or_insert(0) += 1;
        *endpoint_degree.entry(b.clone()).or_insert(0) += 1;
    }

    // Group horizontal power/ground bus rails (`rail:3V3`, `rail:GND`, `rail:5V`) when 2+ wires share a rail
    let mut rail_taps: HashMap<String, Vec<(usize, String, Pos2, Vec2)>> = HashMap::new();
    let mut wire_is_rail_bus: Vec<bool> = vec![false; bench.wires.len()];
    for (wi, [a, b]) in bench.wires.iter().enumerate() {
        let pair = if a.starts_with("rail:") {
            Some((a, b))
        } else if b.starts_with("rail:") {
            Some((b, a))
        } else {
            None
        };
        if let Some((rk, ok)) = pair {
            if let (Some(_), Some((po, _))) = (end_positions.get(rk), end_positions.get(ok)) {
                let d = end_dirs.get(ok).copied().unwrap_or(Vec2::ZERO);
                rail_taps.entry(rk.clone()).or_default().push((wi, ok.clone(), *po, d));
                wire_is_rail_bus[wi] = true;
            }
        }
    }

    // Track per-wire routed polylines so we can render bus rails + drops + signal traces cleanly
    let mut routed_wires: Vec<(usize, Color32, Vec<Pos2>)> = Vec::with_capacity(bench.wires.len());
    let mut bus_bars: Vec<(Color32, Pos2, Pos2, Vec<Pos2>)> = Vec::new();
    let lane_step = (state.zoom * 1.1).clamp(5.0, 12.0);
    let base_stub = (state.zoom * 1.8).clamp(9.0, 22.0);

    // 3a. Route horizontal power & ground bus rails + crisp orthogonal drops
    let mut rail_keys_sorted: Vec<String> = rail_taps.keys().cloned().collect();
    rail_keys_sorted.sort();
    for rk in rail_keys_sorted {
        let Some(taps) = rail_taps.get(&rk) else { continue };
        let Some((rail_lug_ref, _)) = end_positions.get(&rk) else { continue };
        let rail_lug = *rail_lug_ref;
        let v = bstate.nets.get(&rk).copied();
        let col = net_color(v, &rk);
        if taps.len() < 2 {
            // Single wire to a rail: route like a normal signal wire
            for &(wi, _, _, _) in taps {
                wire_is_rail_bus[wi] = false;
            }
            continue;
        }
        let mut bus_min_x = rail_lug.x;
        let mut bus_max_x = rail_lug.x;
        let mut tap_dots: Vec<Pos2> = Vec::new();
        for (ti, &(wi, ref ok, po, dir_o)) in taps.iter().enumerate() {
            let stub_len = base_stub + ((ti % 4) as f32) * lane_step * 0.65;
            let esc = if dir_o != Vec2::ZERO {
                po + dir_o * stub_len
            } else {
                po
            };
            // Drop cleanly onto the horizontal rail at `rail_lug.y`
            let tap_x = if dir_o.x.abs() > 0.5 { esc.x } else { po.x };
            let bus_pt = Pos2::new(tap_x, rail_lug.y);
            let bus_dir = Vec2::new(0.0, if po.y >= rail_lug.y { 1.0 } else { -1.0 });
            let raw_pts = route_orthogonal_wire(
                po,
                dir_o,
                bus_pt,
                bus_dir,
                &obstacles,
                ti,
                base_stub,
                lane_step,
                ok.starts_with("hole:"),
            );
            // Update bus span using the actual point where the drop touches rail_lug.y
            let actual_tap = raw_pts.last().copied().unwrap_or(bus_pt);
            bus_min_x = bus_min_x.min(actual_tap.x);
            bus_max_x = bus_max_x.max(actual_tap.x);
            tap_dots.push(actual_tap);
            let smooth = round_ortho_corners(&raw_pts, 4.5);
            routed_wires.push((wi, col, smooth));
        }
        bus_bars.push((
            col,
            Pos2::new(bus_min_x, rail_lug.y),
            Pos2::new(bus_max_x, rail_lug.y),
            tap_dots,
        ));
    }

    // 3b. Route all signal wires with obstacle avoidance & staggered parallel lanes
    let mut sig_lane = 0usize;
    for (wi, [a, b]) in bench.wires.iter().enumerate() {
        if wire_is_rail_bus[wi] {
            continue;
        }
        if let (Some((pa, _)), Some((pb, _))) = (end_positions.get(a), end_positions.get(b)) {
            let v = bstate.nets.get(a).or_else(|| bstate.nets.get(b)).copied();
            let col = net_color(v, if a.starts_with("rail:") { a } else { b });
            let dir_a = end_dirs.get(a).copied().unwrap_or(Vec2::ZERO);
            let dir_b = end_dirs.get(b).copied().unwrap_or(Vec2::ZERO);
            let raw_pts = route_orthogonal_wire(
                *pa,
                dir_a,
                *pb,
                dir_b,
                &obstacles,
                sig_lane,
                base_stub,
                lane_step,
                a.starts_with("hole:") || b.starts_with("hole:"),
            );
            sig_lane += 1;
            let smooth = round_ortho_corners(&raw_pts, 4.5);
            routed_wires.push((wi, col, smooth));
        }
    }

    // Hover hit-test across all routed wire segments (exact point-to-segment distance)
    if let Some(pp) = pointer_pos {
        for (wi, _, pts) in &routed_wires {
            for seg in pts.windows(2) {
                let d = dist_point_to_segment(pp, seg[0], seg[1]);
                if d < hovered_wire_dist {
                    hovered_wire_dist = d;
                    hovered_wire_idx = Some(*wi);
                }
            }
        }
    }

    // Paint power/ground horizontal bus bars first
    for (col, p0, p1, dots) in &bus_bars {
        p.line_segment([*p0, *p1], Stroke::new(5.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 150)));
        p.line_segment([*p0, *p1], Stroke::new(2.8_f32, col.gamma_multiply(0.92)));
        for d in dots {
            p.circle_filled(*d, 3.2, *col);
        }
    }

    // Paint routed orthogonal wires (halo + crisp trace)
    for (wi, col, pts) in routed_wires {
        let is_hov = hovered_wire_idx == Some(wi);
        p.add(Shape::line(
            pts.clone(),
            Stroke::new(if is_hov { 5.4_f32 } else { 4.0_f32 }, Color32::from_rgba_unmultiplied(0, 0, 0, 145)),
        ));
        p.add(Shape::line(
            pts,
            Stroke::new(if is_hov { 3.0_f32 } else { 2.1_f32 }, if is_hov { pal.amber } else { col }),
        ));
    }

    // Paint solder junction dots where 3+ wires meet on a non-rail terminal
    for (ek, &deg) in &endpoint_degree {
        if deg >= 3 && !ek.starts_with("rail:") {
            if let Some((ep, _)) = end_positions.get(ek) {
                let col = net_color(bstate.nets.get(ek).copied(), ek);
                p.circle_filled(*ep, 3.4, col);
            }
        }
    }

    // 4. Render Interactive Breadboard Parts (`bench.parts`) ON TOP of wires
    let mut part_rects: Vec<(String, String, Rect)> = Vec::new();
    for pt in &bench.parts {
        let pid = pt.get("id").and_then(|v| v.as_str()).unwrap_or("p").to_string();
        let ptype = pt.get("type").and_then(|v| v.as_str()).unwrap_or("resistor").to_string();
        let px = pt.get("x").and_then(|v| v.as_f64()).unwrap_or(90.0) as f32;
        let py = pt.get("y").and_then(|v| v.as_f64()).unwrap_or(40.0) as f32;
        let rot = pt.get("rot").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
        let center = stage_to_screen(Vec2::new(px, py), state.cam_center, state.zoom);
        let is_sel = state.selected_part.as_deref() == Some(pid.as_str());
        let pstate = bstate.parts.get(&pid);

        let body_r = (7.2 * state.zoom).clamp(18.0, 56.0);
        let body_rect = Rect::from_center_size(center, Vec2::new(body_r * 2.0, body_r * 1.45));

        if is_sel {
            p.rect_stroke(
                body_rect.expand(4.0),
                CornerRadius::same(7),
                Stroke::new(1.5_f32, pal.accent),
                StrokeKind::Inside,
            );
        }

        // Draw part terminals & register wireable endpoints
        let terms = part_terminals(&ptype);
        let pin_r = (0.95 * state.zoom).clamp(3.2, 6.8);
        for (tname, dx, dy) in terms {
            let off = rotate_vec2(Vec2::new(*dx, *dy), rot) * state.zoom;
            let tpos = center + off;
            let end_id = format!("{pid}.{tname}");
            p.line_segment([center, tpos], Stroke::new(2.0_f32, Color32::from_rgb(165, 178, 196)));
            let thover = pointer_pos.map(|pp| pp.distance(tpos) <= pin_r + 4.0).unwrap_or(false);
            let v_opt = bstate.nets.get(&end_id).copied();
            let tcol = if thover || state.wire_start.as_deref() == Some(end_id.as_str()) {
                pal.accent
            } else {
                net_color(v_opt, &end_id)
            };
            p.circle_filled(tpos, pin_r, Color32::from_rgb(15, 19, 27));
            p.circle_stroke(tpos, pin_r, Stroke::new(1.6_f32, tcol));
            if state.wire_mode || is_sel || thover {
                p.text(
                    tpos + Vec2::new(0.0, -pin_r - 5.0),
                    Align2::CENTER_BOTTOM,
                    *tname,
                    FontId::monospace(8.5),
                    pal.dim,
                );
            }
            let tip = match v_opt {
                Some(v) => format!("{end_id} ({v:.2} V)"),
                None => end_id.clone(),
            };
            end_positions.insert(end_id, (tpos, tip));
        }

        // Draw distinct crisp physical/schematic part body
        match ptype.as_str() {
            "resistor" => {
                let ohms = pt.get("ohms").and_then(|v| v.as_f64()).unwrap_or(330.0);
                let box_r = Rect::from_center_size(center, Vec2::new(body_r * 1.25, body_r * 0.62));
                p.rect_filled(box_r, CornerRadius::same(4), Color32::from_rgb(209, 176, 130));
                p.rect_stroke(box_r, CornerRadius::same(4), Stroke::new(1.2_f32, Color32::from_rgb(138, 108, 72)), StrokeKind::Inside);
                // Decorative color bands
                let bands = [
                    Color32::from_rgb(235, 125, 35),
                    Color32::from_rgb(235, 125, 35),
                    Color32::from_rgb(150, 75, 35),
                    Color32::from_rgb(218, 182, 72),
                ];
                for (bi, bc) in bands.iter().enumerate() {
                    let bx = box_r.min.x + box_r.width() * (0.20 + bi as f32 * 0.19);
                    p.vline(bx, (box_r.min.y + 1.5)..=(box_r.max.y - 1.5), Stroke::new(2.6_f32, *bc));
                }
                p.text(
                    Pos2::new(center.x, box_r.max.y + 8.0),
                    Align2::CENTER_TOP,
                    format!("{pid} · {}", fmt_ohms(ohms)),
                    FontId::monospace(9.5),
                    pal.fg,
                );
            }
            "led" => {
                let cname = pt.get("color").and_then(|v| v.as_str()).unwrap_or("red");
                let base_col = match cname {
                    "green" => Color32::from_rgb(42, 255, 74),
                    "blue" => Color32::from_rgb(42, 123, 255),
                    "yellow" => Color32::from_rgb(255, 210, 26),
                    "orange" => Color32::from_rgb(255, 140, 26),
                    "white" => Color32::WHITE,
                    _ => Color32::from_rgb(255, 42, 26),
                };
                let bright = pstate
                    .and_then(|s| s.get("brightness"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as f32;
                let lr = (body_r * 0.48).clamp(8.0, 22.0);
                if bright > 0.02 {
                    p.circle_filled(center, lr * (1.7 + bright * 1.1), base_col.gamma_multiply(0.18 + bright * 0.25));
                }
                p.circle_filled(center, lr, base_col.gamma_multiply(0.28 + bright * 0.72));
                p.circle_stroke(center, lr, Stroke::new(1.5_f32, base_col));
                if bright > 0.4 {
                    p.circle_filled(center - Vec2::new(lr * 0.25, lr * 0.25), lr * 0.32, Color32::WHITE.gamma_multiply(bright));
                }
                let ma_str = pstate
                    .and_then(|s| s.get("amps"))
                    .and_then(|v| v.as_f64())
                    .map(|a| format!(" {:.1}mA", a * 1000.0))
                    .unwrap_or_default();
                p.text(
                    Pos2::new(center.x, center.y + lr + 6.0),
                    Align2::CENTER_TOP,
                    format!("{pid}{ma_str}"),
                    FontId::monospace(9.5),
                    pal.fg,
                );
            }
            "button" => {
                let pressed = pt.get("pressed").and_then(|v| v.as_bool()).unwrap_or(false);
                let sz = (body_r * 0.92).clamp(18.0, 38.0);
                let br = Rect::from_center_size(center, Vec2::splat(sz));
                p.rect_filled(br, CornerRadius::same(4), Color32::from_rgb(36, 42, 52));
                p.rect_stroke(br, CornerRadius::same(4), Stroke::new(1.3_f32, pal.border), StrokeKind::Inside);
                p.circle_filled(
                    center,
                    sz * 0.30,
                    if pressed { pal.accent } else { Color32::from_rgb(215, 72, 72) },
                );
                p.text(
                    Pos2::new(center.x, br.max.y + 6.0),
                    Align2::CENTER_TOP,
                    format!("{pid}{}", if pressed { " (DN)" } else { "" }),
                    FontId::monospace(9.5),
                    pal.fg,
                );
            }
            "switch" => {
                let on = pt.get("on").and_then(|v| v.as_bool()).unwrap_or(false);
                let br = Rect::from_center_size(center, Vec2::new(body_r * 1.15, body_r * 0.65));
                p.rect_filled(br, CornerRadius::same(10), if on { pal.success.gamma_multiply(0.32) } else { Color32::from_rgb(30, 36, 46) });
                p.rect_stroke(br, CornerRadius::same(10), Stroke::new(1.3_f32, if on { pal.success } else { pal.border }), StrokeKind::Inside);
                let kx = if on { br.max.x - br.height() * 0.5 } else { br.min.x + br.height() * 0.5 };
                p.circle_filled(Pos2::new(kx, center.y), br.height() * 0.36, if on { pal.success } else { pal.dim });
                p.text(
                    Pos2::new(center.x, br.max.y + 6.0),
                    Align2::CENTER_TOP,
                    format!("{pid} {}", if on { "ON" } else { "OFF" }),
                    FontId::monospace(9.5),
                    pal.fg,
                );
            }
            "pot" => {
                let pos_f = pt.get("position").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
                let pr = (body_r * 0.55).clamp(11.0, 24.0);
                p.circle_filled(center, pr, Color32::from_rgb(26, 42, 72));
                p.circle_stroke(center, pr, Stroke::new(1.5_f32, Color32::from_rgb(90, 145, 235)));
                let ang = (-135.0 + pos_f * 270.0).to_radians() - std::f32::consts::FRAC_PI_2;
                p.line_segment(
                    [center, center + Vec2::new(ang.cos() * pr * 0.78, ang.sin() * pr * 0.78)],
                    Stroke::new(2.2_f32, Color32::WHITE),
                );
                p.text(
                    Pos2::new(center.x, center.y + pr + 7.0),
                    Align2::CENTER_TOP,
                    format!("{pid} {:.0}%", pos_f * 100.0),
                    FontId::monospace(9.5),
                    pal.fg,
                );
            }
            "voltmeter" => {
                let v = pstate.and_then(|s| s.get("volts")).and_then(|x| x.as_f64()).unwrap_or(0.0);
                let br = Rect::from_center_size(center, Vec2::new(body_r * 1.55, body_r * 0.85));
                p.rect_filled(br, CornerRadius::same(4), Color32::from_rgb(16, 30, 26));
                p.rect_stroke(br, CornerRadius::same(4), Stroke::new(1.4_f32, Color32::from_rgb(76, 212, 118)), StrokeKind::Inside);
                p.text(center, Align2::CENTER_CENTER, format!("{v:.2} V"), FontId::monospace(11.0), Color32::from_rgb(106, 240, 148));
                p.text(Pos2::new(center.x, br.max.y + 6.0), Align2::CENTER_TOP, &pid, FontId::monospace(9.0), pal.dim);
            }
            "capacitor" => {
                let farads = pt.get("farads").and_then(|v| v.as_f64()).unwrap_or(1e-6);
                let br = Rect::from_center_size(center, Vec2::new(body_r * 0.9, body_r * 0.72));
                p.rect_filled(br, CornerRadius::same(3), Color32::from_rgb(38, 72, 118));
                p.rect_stroke(br, CornerRadius::same(3), Stroke::new(1.3_f32, Color32::from_rgb(98, 168, 255)), StrokeKind::Inside);
                p.vline(center.x - 3.0, (br.min.y + 3.0)..=(br.max.y - 3.0), Stroke::new(2.0_f32, Color32::WHITE));
                p.vline(center.x + 3.0, (br.min.y + 3.0)..=(br.max.y - 3.0), Stroke::new(2.0_f32, Color32::WHITE));
                p.text(
                    Pos2::new(center.x, br.max.y + 6.0),
                    Align2::CENTER_TOP,
                    format!("{pid} · {}", fmt_farads(farads)),
                    FontId::monospace(9.5),
                    pal.fg,
                );
            }
            "inductor" => {
                let h = pt.get("henries").and_then(|v| v.as_f64()).unwrap_or(1e-3);
                let br = Rect::from_center_size(center, Vec2::new(body_r * 1.15, body_r * 0.65));
                p.rect_filled(br, CornerRadius::same(4), Color32::from_rgb(54, 40, 82));
                p.rect_stroke(br, CornerRadius::same(4), Stroke::new(1.3_f32, Color32::from_rgb(167, 139, 250)), StrokeKind::Inside);
                p.text(center, Align2::CENTER_CENTER, "∿∿∿", FontId::monospace(11.0), Color32::from_rgb(205, 185, 255));
                p.text(
                    Pos2::new(center.x, br.max.y + 6.0),
                    Align2::CENTER_TOP,
                    format!("{pid} · {}", fmt_henries(h)),
                    FontId::monospace(9.5),
                    pal.fg,
                );
            }
            "motor" => {
                let rpm = pstate.and_then(|s| s.get("rpm")).and_then(|x| x.as_f64()).unwrap_or(0.0);
                let mr = (body_r * 0.56).clamp(11.0, 24.0);
                p.circle_filled(center, mr, Color32::from_rgb(44, 52, 64));
                p.circle_stroke(center, mr, Stroke::new(1.5_f32, pal.amber));
                p.text(center, Align2::CENTER_CENTER, "M", FontId::monospace(11.5), pal.amber);
                p.text(
                    Pos2::new(center.x, center.y + mr + 6.0),
                    Align2::CENTER_TOP,
                    format!("{pid} {rpm:.0}rpm"),
                    FontId::monospace(9.5),
                    pal.fg,
                );
            }
            _ => {
                let br = Rect::from_center_size(center, Vec2::new(body_r * 1.2, body_r * 0.78));
                p.rect_filled(br, CornerRadius::same(4), Color32::from_rgb(30, 36, 48));
                p.rect_stroke(br, CornerRadius::same(4), Stroke::new(1.3_f32, pal.border), StrokeKind::Inside);
                p.text(center, Align2::CENTER_CENTER, ptype.to_uppercase(), FontId::monospace(9.0), pal.fg);
                p.text(Pos2::new(center.x, br.max.y + 6.0), Align2::CENTER_TOP, &pid, FontId::monospace(9.0), pal.dim);
            }
        }
        part_rects.push((pid, ptype, body_rect));
    }

    // 5. Render Breadboard Rail & Pin Badges ON TOP of wires (zero wire-over-text overlap!)
    for (ak, badge_center, r, lug, col, lbl) in &anchor_items {
        let is_sel = state.selected_anchor.as_deref() == Some(ak.as_str());
        let is_start = state.wire_start.as_deref() == Some(ak.as_str());
        // Short metallic stem from pill down to solder lug
        p.line_segment(
            [Pos2::new(badge_center.x, r.max.y), *lug],
            Stroke::new(2.0_f32, Color32::from_rgb(165, 178, 196)),
        );
        p.circle_filled(*lug, 4.2, Color32::from_rgb(15, 19, 27));
        p.circle_stroke(*lug, 4.2, Stroke::new(1.8_f32, if is_start { pal.accent } else { *col }));
        p.rect_filled(*r, CornerRadius::same(11), Color32::from_rgb(20, 25, 34));
        p.rect_stroke(
            *r,
            CornerRadius::same(11),
            Stroke::new(if is_sel || is_start { 2.0_f32 } else { 1.3_f32 }, if is_start { pal.accent } else { *col }),
            StrokeKind::Inside,
        );
        p.circle_filled(Pos2::new(r.min.x + 9.0, badge_center.y), 3.0, *col);
        p.text(
            Pos2::new(badge_center.x + 4.0, badge_center.y),
            Align2::CENTER_CENTER,
            lbl,
            FontId::monospace(10.0),
            pal.fg,
        );
    }

    // Hover tooltip & right-click snip for hovered wire
    if let Some(wi) = hovered_wire_idx {
        if let Some(pp) = pointer_pos {
            let tip = format!("{} ↔ {} (right-click to snip)", bench.wires[wi][0], bench.wires[wi][1]);
            let badge = Rect::from_min_size(pp + Vec2::new(12.0, -22.0), Vec2::new(tip.len() as f32 * 5.8 + 14.0, 18.0));
            p.rect_filled(badge, CornerRadius::same(4), Color32::from_rgba_unmultiplied(15, 19, 27, 235));
            p.rect_stroke(badge, CornerRadius::same(4), Stroke::new(1.0_f32, pal.amber), StrokeKind::Inside);
            p.text(badge.center(), Align2::CENTER_CENTER, tip, FontId::monospace(9.5), pal.fg);
        }
        if response.secondary_clicked() && !state.wire_mode {
            bench.wires.remove(wi);
            actions.push(BenchAction::CommitBench(bench.clone()));
        }
    }

    // In-progress rubber-band jumper wire preview
    if let Some(ref start_end) = state.wire_start {
        if let (Some((pa, _)), Some(pb)) = (end_positions.get(start_end), pointer_pos) {
            p.line_segment([*pa, pb], Stroke::new(2.2_f32, pal.accent));
            p.circle_filled(*pa, 4.5, pal.accent);
        }
    }

    // 5. Handle Pointer Interactions (Wire Mode, Drag Parts/Anchors, Toggle Switch, Press Bench Button, Pan)
    let interact_pos = ui.input(|i| i.pointer.interact_pos());
    let pressed = ui.input(|i| i.pointer.primary_pressed());
    let down = ui.input(|i| i.pointer.primary_down());
    let clicked = response.clicked();

    // Release any held bench button
    if let Some(ref bid) = state.held_bench_btn.clone() {
        if !down {
            state.held_bench_btn = None;
            actions.push(BenchAction::SetBenchProp {
                id: bid.clone(),
                prop: "pressed".into(),
                value: json!(false),
            });
        }
    }

    if state.wire_mode {
        if clicked {
            if let Some(pp) = interact_pos {
                let nearest = end_positions
                    .iter()
                    .map(|(k, (pos, _))| (k, pos.distance(pp)))
                    .filter(|(_, d)| *d <= 16.0)
                    .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                    .map(|(k, _)| k.clone());
                if let Some(hit_end) = nearest {
                    if let Some(first) = state.wire_start.take() {
                        if first != hit_end {
                            let exists = bench.wires.iter().any(|w| {
                                (w[0] == first && w[1] == hit_end) || (w[0] == hit_end && w[1] == first)
                            });
                            if !exists {
                                bench.wires.push([first, hit_end]);
                                actions.push(BenchAction::CommitBench(bench.clone()));
                            }
                        }
                    } else {
                        state.wire_start = Some(hit_end);
                    }
                } else {
                    state.wire_start = None;
                }
            }
        }
        if response.secondary_clicked() {
            state.wire_start = None;
        }
    } else {
        // Start dragging part or anchor, or press bench button/switch
        if pressed && response.hovered() {
            if let Some(pp) = interact_pos {
                let mut hit = false;
                for (pid, ptype, r) in &part_rects {
                    if r.contains(pp) {
                        state.selected_part = Some(pid.clone());
                        state.selected_anchor = None;
                        if ptype == "button" {
                            state.held_bench_btn = Some(pid.clone());
                            actions.push(BenchAction::SetBenchProp {
                                id: pid.clone(),
                                prop: "pressed".into(),
                                value: json!(true),
                            });
                        } else {
                            let stage_p = screen_to_stage(pp, state.cam_center, state.zoom);
                            if let Some(pt) = bench.parts.iter().find(|x| x.get("id").and_then(|v| v.as_str()) == Some(pid)) {
                                let px = pt.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                                let py = pt.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                                state.dragging_part = Some((pid.clone(), Vec2::new(px, py) - stage_p));
                            }
                        }
                        hit = true;
                        break;
                    }
                }
                if !hit {
                    for (ak, r) in &anchor_rects {
                        if r.contains(pp) {
                            state.selected_anchor = Some(ak.clone());
                            state.selected_part = None;
                            let stage_p = screen_to_stage(pp, state.cam_center, state.zoom);
                            if let Some(&[ax, ay]) = bench.anchors.get(ak) {
                                state.dragging_anchor = Some((ak.clone(), Vec2::new(ax, ay) - stage_p));
                            }
                            hit = true;
                            break;
                        }
                    }
                }
                if !hit && state.held_board_btn.is_none() {
                    state.selected_part = None;
                    state.selected_anchor = None;
                }
            }
        }

        // Click on a switch toggles it live!
        if clicked {
            if let Some(pp) = interact_pos {
                for (pid, ptype, r) in &part_rects {
                    if ptype == "switch" && r.contains(pp) {
                        if let Some(pt) = bench.parts.iter().find(|x| x.get("id").and_then(|v| v.as_str()) == Some(pid)) {
                            let cur = pt.get("on").and_then(|v| v.as_bool()).unwrap_or(false);
                            actions.push(BenchAction::SetBenchProp {
                                id: pid.clone(),
                                prop: "on".into(),
                                value: json!(!cur),
                            });
                        }
                        break;
                    }
                }
            }
        }

        // Active part/anchor dragging or canvas panning
        if down {
            if let (Some((pid, off)), Some(pp)) = (state.dragging_part.clone(), interact_pos) {
                let np = screen_to_stage(pp, state.cam_center, state.zoom) + off;
                if let Some(pt) = bench.parts.iter_mut().find(|x| x.get("id").and_then(|v| v.as_str()) == Some(&pid)) {
                    pt["x"] = json!((np.x).round());
                    pt["y"] = json!((np.y).round());
                }
            } else if let (Some((ak, off)), Some(pp)) = (state.dragging_anchor.clone(), interact_pos) {
                let np = screen_to_stage(pp, state.cam_center, state.zoom) + off;
                bench.anchors.insert(ak, [np.x.round(), np.y.round()]);
            } else if response.dragged() && state.held_board_btn.is_none() && state.held_bench_btn.is_none() {
                state.cam_center -= response.drag_delta() / state.zoom;
            }
        } else {
            // Drop dragged part/anchor -> commit bench to :8080!
            if state.dragging_part.take().is_some() || state.dragging_anchor.take().is_some() {
                actions.push(BenchAction::CommitBench(bench.clone()));
            }
        }
    }

    // Middle-mouse drag always pans
    if response.dragged_by(egui::PointerButton::Middle) {
        state.cam_center -= response.drag_delta() / state.zoom;
    }

    // 6. Floating Bottom-Left HUD Pill (Solver + Hints + Warnings)
    let hud_pos = Pos2::new(rect.min.x + 12.0, rect.max.y - 12.0);
    let solver_lbl = if bstate.solver.eq_ignore_ascii_case("ngspice") {
        "⚡ ngspice co-sim"
    } else {
        "DC solver"
    };
    let mode_hint = if state.wire_mode {
        if let Some(ref s) = state.wire_start {
            format!("WIRE: from {s} → click destination pin/hole (Esc cancels)")
        } else {
            "WIRE MODE: click any board header hole, part pin, or rail".into()
        }
    } else {
        format!(
            "{solver_lbl} · {} parts · {} wires · Scroll zoom · Drag pan/move · R rotate · Del remove",
            bench.parts.len(),
            bench.wires.len()
        )
    };
    let pill_w = (mode_hint.len() as f32 * 5.9 + 20.0).min(rect.width() - 24.0);
    let pill = Rect::from_min_size(Pos2::new(hud_pos.x, hud_pos.y - 24.0), Vec2::new(pill_w, 24.0));
    p.rect_filled(pill, CornerRadius::same(6), Color32::from_rgba_unmultiplied(15, 19, 27, 225));
    p.rect_stroke(
        pill,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, if state.wire_mode { pal.accent } else { pal.border }),
        StrokeKind::Inside,
    );
    p.text(
        pill.center(),
        Align2::CENTER_CENTER,
        mode_hint,
        FontId::monospace(10.0),
        if state.wire_mode { pal.accent } else { pal.dim },
    );

    if !bstate.warnings.is_empty() {
        let wtxt = format!("⚠ {}", bstate.warnings.join(" · "));
        let wp = Rect::from_min_size(
            Pos2::new(rect.min.x + 12.0, rect.min.y + 10.0),
            Vec2::new((wtxt.len() as f32 * 6.2 + 18.0).min(rect.width() - 24.0), 24.0),
        );
        p.rect_filled(wp, CornerRadius::same(6), Color32::from_rgba_unmultiplied(48, 32, 12, 235));
        p.rect_stroke(wp, CornerRadius::same(6), Stroke::new(1.0_f32, pal.amber), StrokeKind::Inside);
        p.text(wp.center(), Align2::CENTER_CENTER, wtxt, FontId::monospace(10.0), pal.amber);
    }

    actions
}

/// Render selected breadboard part properties inside the Bench Inspector.
pub fn paint_selected_part_inspector(
    ui: &mut Ui,
    pal: &JacPalette,
    bench: &mut BenchData,
    selected_part: &Option<String>,
) -> Option<BenchAction> {
    let pid = selected_part.as_deref()?;
    let idx = bench.parts.iter().position(|p| p.get("id").and_then(|v| v.as_str()) == Some(pid))?;
    let ptype = bench.parts[idx].get("type").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut act = None;

    egui::Frame::NONE
        .fill(pal.surface)
        .stroke(Stroke::new(1.0_f32, pal.accent.gamma_multiply(0.55)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("PART · {} ({})", pid, ptype.to_uppercase()))
                        .strong()
                        .size(10.5)
                        .color(pal.accent),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("🗑").on_hover_text("Delete part & wires").clicked() {
                        let prefix = format!("{pid}.");
                        bench.parts.remove(idx);
                        bench.wires.retain(|w| !w[0].starts_with(&prefix) && !w[1].starts_with(&prefix));
                        act = Some(BenchAction::CommitBench(bench.clone()));
                        return;
                    }
                    if ui.small_button("↻ 90°").on_hover_text("Rotate 90° (R)").clicked() {
                        let cur = bench.parts[idx].get("rot").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        bench.parts[idx]["rot"] = json!((cur + 90.0) % 360.0);
                        act = Some(BenchAction::CommitBench(bench.clone()));
                    }
                });
            });
            if act.is_some() {
                return;
            }
            ui.add_space(4.0);
            match ptype.as_str() {
                "resistor" => {
                    let mut ohms = bench.parts[idx].get("ohms").and_then(|v| v.as_f64()).unwrap_or(330.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Ω:").size(10.5).color(pal.dim));
                        for preset in [100.0, 330.0, 1000.0, 10000.0] {
                            if ui.small_button(fmt_ohms(preset)).clicked() {
                                bench.parts[idx]["ohms"] = json!(preset);
                                act = Some(BenchAction::CommitBench(bench.clone()));
                            }
                        }
                    });
                    let sl = ui.add(egui::Slider::new(&mut ohms, 10.0..=100_000.0).logarithmic(true).suffix(" Ω"));
                    if sl.changed() {
                        bench.parts[idx]["ohms"] = json!(ohms.round());
                    }
                    if sl.drag_stopped() {
                        act = Some(BenchAction::CommitBench(bench.clone()));
                    }
                }
                "led" => {
                    ui.horizontal_wrapped(|ui| {
                        for c in ["red", "green", "blue", "yellow", "orange", "white"] {
                            if ui.small_button(c).clicked() {
                                bench.parts[idx]["color"] = json!(c);
                                act = Some(BenchAction::CommitBench(bench.clone()));
                            }
                        }
                    });
                }
                "pot" => {
                    let mut pos = bench.parts[idx].get("position").and_then(|v| v.as_f64()).unwrap_or(0.5);
                    let sl = ui.add(egui::Slider::new(&mut pos, 0.0..=1.0).text("Wiper"));
                    if sl.changed() {
                        bench.parts[idx]["position"] = json!(pos);
                        act = Some(BenchAction::SetBenchProp {
                            id: pid.to_string(),
                            prop: "position".into(),
                            value: json!(pos),
                        });
                    }
                }
                "switch" => {
                    let on = bench.parts[idx].get("on").and_then(|v| v.as_bool()).unwrap_or(false);
                    if ui.button(if on { "Switch: ON (click to open)" } else { "Switch: OFF (click to close)" }).clicked() {
                        act = Some(BenchAction::SetBenchProp {
                            id: pid.to_string(),
                            prop: "on".into(),
                            value: json!(!on),
                        });
                    }
                }
                "capacitor" => {
                    let mut uf = bench.parts[idx].get("farads").and_then(|v| v.as_f64()).unwrap_or(1e-6) * 1e6;
                    ui.horizontal(|ui| {
                        for preset in [0.1, 1.0, 10.0, 100.0] {
                            if ui.small_button(format!("{preset}µF")).clicked() {
                                bench.parts[idx]["farads"] = json!(preset * 1e-6);
                                act = Some(BenchAction::CommitBench(bench.clone()));
                            }
                        }
                    });
                    let sl = ui.add(egui::Slider::new(&mut uf, 0.01..=1000.0).logarithmic(true).suffix(" µF"));
                    if sl.changed() {
                        bench.parts[idx]["farads"] = json!(uf * 1e-6);
                    }
                    if sl.drag_stopped() {
                        act = Some(BenchAction::CommitBench(bench.clone()));
                    }
                }
                "inductor" => {
                    let mut mh = bench.parts[idx].get("henries").and_then(|v| v.as_f64()).unwrap_or(1e-3) * 1e3;
                    let sl = ui.add(egui::Slider::new(&mut mh, 0.01..=100.0).logarithmic(true).suffix(" mH"));
                    if sl.changed() {
                        bench.parts[idx]["henries"] = json!(mh * 1e-3);
                    }
                    if sl.drag_stopped() {
                        act = Some(BenchAction::CommitBench(bench.clone()));
                    }
                }
                _ => {}
            }
        });
    ui.add_space(6.0);
    act
}

/// Distance from point `p` to line segment `[a, b]`.
fn dist_point_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 < 1e-4 {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// True if axis-aligned segment `(a -> b)` crosses the interior of `rect`.
fn ortho_seg_hits_rect(a: Pos2, b: Pos2, r: Rect) -> bool {
    let x0 = a.x.min(b.x);
    let x1 = a.x.max(b.x);
    let y0 = a.y.min(b.y);
    let y1 = a.y.max(b.y);
    x1 > r.left() && x0 < r.right() && y1 > r.top() && y0 < r.bottom()
}

/// Remove consecutive duplicate and collinear points from an orthogonal polyline.
fn simplify_ortho(pts: &[Pos2]) -> Vec<Pos2> {
    let mut out: Vec<Pos2> = Vec::with_capacity(pts.len());
    for &p in pts {
        if let Some(&last) = out.last() {
            if last.distance(p) < 0.5 {
                continue;
            }
        }
        while out.len() >= 2 {
            let a = out[out.len() - 2];
            let b = out[out.len() - 1];
            let same_x = (a.x - b.x).abs() < 0.5 && (b.x - p.x).abs() < 0.5;
            let same_y = (a.y - b.y).abs() < 0.5 && (b.y - p.y).abs() < 0.5;
            if same_x || same_y {
                out.pop();
            } else {
                break;
            }
        }
        out.push(p);
    }
    out
}

/// Score a candidate orthogonal path: heavily penalize obstacle crossings, then bends & length.
fn score_ortho_path(pts: &[Pos2], obstacles: &[Rect]) -> f32 {
    let mut hits = 0usize;
    let mut len = 0.0_f32;
    for (idx, seg) in pts.windows(2).enumerate() {
        len += seg[0].distance(seg[1]);
        // Skip tiny terminal-exit segments touching a part's own body border
        let is_end = idx == 0 || idx + 2 == pts.len();
        for &obs in obstacles {
            let r = if is_end { obs.shrink(5.0) } else { obs };
            if r.width() > 1.0 && r.height() > 1.0 && ortho_seg_hits_rect(seg[0], seg[1], r) {
                hits += 1;
            }
        }
    }
    let bends = pts.len().saturating_sub(2) as f32;
    (hits as f32) * 100_000.0 + bends * 14.0 + len
}

/// Route a clean Manhattan (90-degree) wire from `pa` to `pb` avoiding IC & part obstacles.
fn route_orthogonal_wire(
    pa: Pos2,
    dir_a: Vec2,
    pb: Pos2,
    dir_b: Vec2,
    obstacles: &[Rect],
    lane_idx: usize,
    base_stub: f32,
    lane_step: f32,
    is_ic_wire: bool,
) -> Vec<Pos2> {
    let lane_off = ((lane_idx % 6) as f32) * lane_step * 0.65;
    let stub_a = if dir_a != Vec2::ZERO {
        if is_ic_wire { base_stub + lane_off } else { base_stub * 0.7 }
    } else {
        0.0
    };
    let stub_b = if dir_b != Vec2::ZERO {
        if is_ic_wire { base_stub + ((lane_idx % 4) as f32) * lane_step * 0.5 } else { base_stub * 0.7 }
    } else {
        0.0
    };
    let ea = pa + dir_a * stub_a;
    let eb = pb + dir_b * stub_b;

    // Build clean candidate orthogonal trunks between escape points `ea` and `eb`
    let mut candidates: Vec<Vec<Pos2>> = Vec::with_capacity(14);
    let mid_x = (ea.x + eb.x) * 0.5 + (((lane_idx % 5) as f32) - 2.0) * lane_step * 0.5;
    let mid_y = (ea.y + eb.y) * 0.5 + (((lane_idx % 5) as f32) - 2.0) * lane_step * 0.5;

    // 1. Direct L-bends (HV and VH)
    candidates.push(vec![pa, ea, Pos2::new(eb.x, ea.y), eb, pb]);
    candidates.push(vec![pa, ea, Pos2::new(ea.x, eb.y), eb, pb]);
    // 2. Staggered Z-bends (H-V-H and V-H-V)
    candidates.push(vec![pa, ea, Pos2::new(mid_x, ea.y), Pos2::new(mid_x, eb.y), eb, pb]);
    candidates.push(vec![pa, ea, Pos2::new(ea.x, mid_y), Pos2::new(eb.x, mid_y), eb, pb]);
    // 3. Direct shortcut if aligned without obstacle
    if (pa.x - pb.x).abs() < 1.5 || (pa.y - pb.y).abs() < 1.5 {
        candidates.push(vec![pa, pb]);
    }

    // 4. Perimeter detours around any obstacle whose bbox sits between `ea` and `eb`
    let pad = base_stub * 0.8 + lane_off * 0.65;
    let span = Rect::from_two_pos(ea, eb).expand(pad);
    for &obs in obstacles {
        if !span.intersects(obs) {
            continue;
        }
        let top_y = obs.top() - pad;
        let bot_y = obs.bottom() + pad;
        let left_x = obs.left() - pad;
        let right_x = obs.right() + pad;
        candidates.push(vec![pa, ea, Pos2::new(ea.x, top_y), Pos2::new(eb.x, top_y), eb, pb]);
        candidates.push(vec![pa, ea, Pos2::new(ea.x, bot_y), Pos2::new(eb.x, bot_y), eb, pb]);
        candidates.push(vec![pa, ea, Pos2::new(left_x, ea.y), Pos2::new(left_x, eb.y), eb, pb]);
        candidates.push(vec![pa, ea, Pos2::new(right_x, ea.y), Pos2::new(right_x, eb.y), eb, pb]);
    }

    let mut best = simplify_ortho(&candidates[0]);
    let mut best_score = score_ortho_path(&best, obstacles);
    for cand in candidates.into_iter().skip(1) {
        let simp = simplify_ortho(&cand);
        let sc = score_ortho_path(&simp, obstacles);
        if sc < best_score {
            best_score = sc;
            best = simp;
        }
    }
    best
}

/// Bevel/round 90-degree corners of an orthogonal polyline for crisp PCB/schematic polish.
fn round_ortho_corners(pts: &[Pos2], radius: f32) -> Vec<Pos2> {
    if pts.len() < 3 || radius <= 0.5 {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity(pts.len() * 2);
    out.push(pts[0]);
    for i in 1..pts.len() - 1 {
        let prev = pts[i - 1];
        let curr = pts[i];
        let next = pts[i + 1];
        let v1 = prev - curr;
        let v2 = next - curr;
        let l1 = v1.length();
        let l2 = v2.length();
        if l1 < 1.0 || l2 < 1.0 {
            out.push(curr);
            continue;
        }
        let r = radius.min(l1 * 0.35).min(l2 * 0.35);
        let p_in = curr + (v1 / l1) * r;
        let p_out = curr + (v2 / l2) * r;
        let p_mid = Pos2::new(
            0.25 * p_in.x + 0.5 * curr.x + 0.25 * p_out.x,
            0.25 * p_in.y + 0.5 * curr.y + 0.25 * p_out.y,
        );
        out.push(p_in);
        out.push(p_mid);
        out.push(p_out);
    }
    out.push(*pts.last().unwrap());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_orthogonal_wire_avoids_ic_obstacle() {
        let ic = Rect::from_min_max(Pos2::new(100.0, 100.0), Pos2::new(200.0, 200.0));
        // Wire from left side of IC to right side of IC must detour around, never through, the body
        let pts = route_orthogonal_wire(
            Pos2::new(92.0, 150.0),
            Vec2::new(-1.0, 0.0),
            Pos2::new(208.0, 150.0),
            Vec2::new(1.0, 0.0),
            &[ic],
            0,
            12.0,
            8.0,
            true,
        );
        for seg in pts.windows(2) {
            assert!(
                !ortho_seg_hits_rect(seg[0], seg[1], ic.shrink(2.0)),
                "routed segment {:?} -> {:?} crossed IC body {:?}",
                seg[0],
                seg[1],
                ic
            );
        }
    }

    #[test]
    fn parses_workspace_board_clicks_and_matrix() {
        let ws = json!({
            "twins": [{
                "key": "b1",
                "board": {
                    "id": "ev66e56a",
                    "name": "AVR64EA48 Curiosity Nano",
                    "image": "top.png",
                    "origin_mm": [0.0, 100.0],
                    "size_mm": [60.0, 100.0],
                    "leds": [{"id": "LED0", "pin": "PB3", "at_mm": [10.0, 20.0], "color": "#ffc400"}],
                    "buttons": [{"id": "SW0", "action": "sw0", "at_mm": [12.0, 30.0], "size_mm": [6.0, 6.0]}],
                    "headers": [{"id": "MB1", "slot": "mb1", "at_mm": [45.0, 60.0]}]
                }
            }],
            "catalog": {
                "8x8g": {
                    "name": "8x8 G Click",
                    "image": "8x8g/top.png",
                    "origin_mm": [-1.27, 53.34],
                    "size_mm": [25.4, 57.15],
                    "display": {
                        "type": "matrix",
                        "property": "display",
                        "color": "#5dff7a",
                        "cols_mm": [0.28, 3.455],
                        "rows_mm": [43.675, 40.5],
                        "col_digits": [7, 6],
                        "row_bits": [7, 6],
                        "size_mm": [1.6, 2.2]
                    }
                },
                "dac": {
                    "name": "DAC Click",
                    "image": "dac/top.png",
                    "display": {
                        "type": "text",
                        "property": "readout",
                        "color": "#ffd27a",
                        "at_mm": [11.45, 12.4],
                        "size_mm": [12.4, 2.4]
                    }
                }
            },
            "bench_holes": {
                "hole:J801.1": {"net": "pin:PA11", "label": "D8", "at_mm": [50.4, 37.2]}
            }
        });
        let g = parse_workspace(&ws);
        let b = g.board.expect("board parsed");
        assert_eq!(b.id, "ev66e56a");
        assert_eq!(b.leds.len(), 1);
        assert_eq!(b.buttons.len(), 1);
        assert_eq!(g.holes.len(), 1);
        assert_eq!(g.holes[0].label, "D8");
        let mat = g.clicks.get("8x8g").and_then(|c| c.matrix.as_ref()).expect("matrix parsed");
        assert_eq!(mat.cols_mm.len(), 2);
        assert_eq!(mat.col_digits, vec![7, 6]);
        let td = g.clicks.get("dac").and_then(|c| c.text_disp.as_ref()).expect("text disp parsed");
        assert_eq!(td.prop, "readout");
    }

    #[test]
    fn make_new_part_increments_unique_ids_and_bench_roundtrips() {
        let mut parts = Vec::new();
        let r1 = make_new_part("resistor", &parts, 140.0, 20.0);
        assert_eq!(r1["id"], "r1");
        assert_eq!(r1["ohms"], 330.0);
        parts.push(r1);
        let r2 = make_new_part("resistor", &parts, 160.0, 20.0);
        assert_eq!(r2["id"], "r2");
        parts.push(r2);

        let mut anchors = HashMap::new();
        anchors.insert("rail:3V3".into(), [120.0, 20.0]);
        let data = BenchData {
            parts,
            wires: vec![["rail:3V3".into(), "r1.a".into()]],
            anchors,
        };
        let encoded = bench_to_json(&data);
        let decoded = parse_bench(&encoded);
        assert_eq!(decoded.parts.len(), 2);
        assert_eq!(decoded.wires.len(), 1);
        assert_eq!(decoded.anchors.get("rail:3V3"), Some(&[120.0, 20.0]));
    }

    #[test]
    fn parses_ngspice_benchstate_and_warnings() {
        let raw = json!({
            "solver": "ngspice",
            "parts": { "vm1": { "volts": 2.02 } },
            "nets": { "rail:3V3": 3.3, "rail:GND": 0.0 },
            "warnings": ["3V3 shorted (330.0 A)"]
        });
        let st = parse_benchstate(&raw);
        assert_eq!(st.solver, "ngspice");
        assert_eq!(st.warnings, vec!["3V3 shorted (330.0 A)"]);
        assert_eq!(st.nets.get("rail:3V3"), Some(&3.3));
    }

    #[test]
    fn parses_all_specialty_click_display_types() {
        let ws = json!({
            "catalog": {
                "7seg": {
                    "name": "7SEG Click",
                    "display": {
                        "type": "7seg", "property": "outputs", "color": "#ff3b30",
                        "segments": {"a": 2, "b": 1, "dp": 0},
                        "digits": [{"at_mm": [5.9, 24.0], "size_mm": [10.4, 15.6], "shift": 0}]
                    }
                },
                "fan": {
                    "name": "Fan Click",
                    "display": {"type": "fan", "property": "rpm", "at_mm": [11.4, 33.0], "size_mm": 12}
                },
                "servo": {
                    "name": "Servo Click",
                    "display": {"type": "servos", "property": "angles", "size_mm": 10, "servos": [{"ch": 0, "at_mm": [31, 6]}]}
                },
                "color2": {
                    "name": "Color 2 Click",
                    "display": {"type": "swatch", "at_mm": [11.45, 20.73], "size_mm": 3.2, "full": 10000}
                }
            }
        });
        let g = parse_workspace(&ws);
        assert!(g.clicks["7seg"].seg7.is_some());
        assert!(g.clicks["fan"].rotor.as_ref().map(|r| r.is_fan) == Some(true));
        assert_eq!(g.clicks["servo"].servos.as_ref().unwrap().servos.len(), 1);
        assert!(g.clicks["color2"].swatch.is_some());
    }
}
