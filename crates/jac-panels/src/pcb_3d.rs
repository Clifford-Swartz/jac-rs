//! Real-time 60 FPS Interactive 3D PCB Renderer (pure egui perspective projection + painter's algorithm).
//!
//! Renders the 1.6 mm FR-4 board, F.Cu / B.Cu copper traces (with live Renode voltage coloring),
//! metallic vias, real 3D component packages (TQFP/QFN with gull-wing leads, 0402/0603 R/C/LEDs
//! with live glowing 3D LED bloom, 6 mm tactile switches, blue Bourns 3296W trimpots, headers),
//! and supports smooth 360° orbit, pan, zoom, 3D click selection, Shift+Click pinning, and
//! live hover probe tooltips.

use crate::pcb::{
    led_base_color, live_voltage_color, CopperLayer, PadKind, PcbBoard, PcbComponent,
};
use egui::{
    Align2, Color32, CornerRadius, FontId, Painter, PointerButton, Pos2, Rect, Response, Shape,
    Stroke, StrokeKind, Ui, Vec2,
};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl V3 {
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0);
    #[inline]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
    #[inline]
    fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }
    #[inline]
    fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    #[inline]
    fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    #[inline]
    fn norm(self) -> Self {
        let l = self.dot(self).sqrt();
        if l > 1e-6 {
            self.scale(1.0 / l)
        } else {
            Self::new(0.0, 0.0, 1.0)
        }
    }
}

/// Interactive 3D orbital camera around the PCB center.
#[derive(Debug, Clone)]
pub struct PcbCamera3d {
    /// Horizontal orbit angle in radians (around board Z axis).
    pub yaw: f32,
    /// Elevation angle in radians (+PI/2 = top-down, 0 = edge-on, -PI/2 = underside B.Cu).
    pub pitch: f32,
    /// Distance from board center in mm.
    pub dist: f32,
    /// Screen-space pan in pixels.
    pub pan: Vec2,
    /// Auto-fit distance once on first render or board size change.
    pub fitted: bool,
}

impl Default for PcbCamera3d {
    fn default() -> Self {
        Self {
            yaw: -0.46,
            pitch: 0.74,
            dist: 76.0,
            pan: Vec2::ZERO,
            fitted: false,
        }
    }
}

const MAX_MESH_TRIS: usize = 250_000;

/// Precomputed per-frame camera basis & projection constants (avoids recomputing sin/cos/cross per vertex).
#[derive(Debug, Clone, Copy)]
pub struct CameraBasis {
    eye: V3,
    right: V3,
    up: V3,
    fwd: V3,
    focal: f32,
    cx: f32,
    cy: f32,
}

impl CameraBasis {
    #[inline]
    pub fn project(&self, p: V3) -> Option<(Pos2, f32)> {
        let rel = p.sub(self.eye);
        let z_cam = rel.dot(self.fwd);
        if z_cam < 1.5 {
            return None;
        }
        let x_cam = rel.dot(self.right);
        let y_cam = rel.dot(self.up);
        let inv_z = self.focal / z_cam;
        Some((Pos2::new(self.cx + x_cam * inv_z, self.cy - y_cam * inv_z), z_cam))
    }
}

impl PcbCamera3d {
    pub fn fit(&mut self, board: &PcbBoard) {
        let diag = (board.width_mm.powi(2) + board.height_mm.powi(2)).sqrt().max(24.0);
        self.dist = (diag * 1.18).clamp(24.0, 260.0);
        self.pan = Vec2::ZERO;
        self.fitted = true;
    }

    pub fn set_preset(&mut self, preset: &str, board: &PcbBoard) {
        match preset {
            "top" => {
                self.yaw = 0.0;
                self.pitch = 1.54;
            }
            "bottom" => {
                self.yaw = 0.0;
                self.pitch = -1.54;
            }
            "edge" => {
                self.yaw = -0.35;
                self.pitch = 0.14;
            }
            "iso_bot" => {
                self.yaw = 0.48;
                self.pitch = -0.72;
            }
            _ => {
                self.yaw = -0.46;
                self.pitch = 0.74;
            }
        }
        self.fit(board);
    }

    /// Convert current interactive camera angles to `kicad-cli pcb render --rotate "rx,0,rz"`.
    pub fn kicad_rotate_arg(&self) -> (String, String) {
        let side = if self.pitch >= 0.0 { "top" } else { "bottom" };
        let tilt = (90.0 - self.pitch.abs().to_degrees()).clamp(0.0, 88.0);
        let rx = if self.pitch >= 0.0 { -tilt } else { tilt };
        let rz = -self.yaw.to_degrees();
        (side.to_string(), format!("{rx:.1},0,{rz:.1}"))
    }

    fn basis(&self) -> (V3, V3, V3, V3) {
        // Board coords: X right, Y down (flipped to -Y forward so screen top matches 2D top), Z up (+top)
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        // Eye direction from origin in world space (Z-up)
        let eye_dir = V3::new(sy * cp, -cy * cp, sp).norm();
        let eye = eye_dir.scale(self.dist);
        let fwd = eye_dir.scale(-1.0); // points toward origin
        let world_up = if sp.abs() > 0.995 {
            V3::new(-sy, cy, 0.0).norm()
        } else {
            V3::new(0.0, 0.0, 1.0)
        };
        let right = fwd.cross(world_up).norm();
        let up = right.cross(fwd).norm();
        (eye, right, up, fwd)
    }

    /// Precompute orthonormal camera basis and screen-space projection constants once per frame.
    pub fn basis_for(&self, rect: Rect) -> CameraBasis {
        let (eye, right, up, fwd) = self.basis();
        let focal = rect.width().min(rect.height()).max(160.0) * 1.18;
        CameraBasis {
            eye,
            right,
            up,
            fwd,
            focal,
            cx: rect.center().x + self.pan.x,
            cy: rect.center().y + self.pan.y,
        }
    }

    /// Project a board-centered 3D point (mm, Z-up) to `(screen_pos, depth_mm)`.
    pub fn project(&self, rect: Rect, p: V3) -> Option<(Pos2, f32)> {
        self.basis_for(rect).project(p)
    }
}

/// Decimated real KiCad 10 .step triangle streamed from `:5051/api/mesh3d` (GLB export).
#[derive(Debug, Clone, Copy)]
pub struct MeshTri3d {
    pub v0: V3,
    pub v1: V3,
    pub v2: V3,
    pub rgb: [u8; 3],
    pub comp_idx: u8,
}

/// Real KiCad 10 3D STEP component meshes + exact per-refdes 3D bounding boxes.
#[derive(Debug, Clone, Default)]
pub struct KicadMesh3d {
    pub rev: u64,
    pub refs: Vec<String>,
    pub bboxes: HashMap<String, [f32; 6]>,
    pub tris: Vec<MeshTri3d>,
}

impl KicadMesh3d {
    /// Parse compact binary packet from `GET /api/mesh3d`:
    /// `[u32 hdr_len][hdr_json][n_tris * (9*f32 + 4*u8)]`.
    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        if raw.len() < 4 {
            return None;
        }
        let hlen = u32::from_le_bytes(raw[0..4].try_into().ok()?) as usize;
        let payload_off = 4usize.checked_add(hlen)?;
        if raw.len() < payload_off {
            return None;
        }
        let hdr: serde_json::Value = serde_json::from_slice(&raw[4..payload_off]).ok()?;
        let rev = hdr.get("rev").and_then(|x| x.as_u64()).unwrap_or(0);
        let refs: Vec<String> = hdr
            .get("refs")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let mut bboxes = HashMap::new();
        if let Some(obj) = hdr.get("bboxes").and_then(|x| x.as_object()) {
            for (k, v) in obj {
                if let Some(arr) = v.as_array() {
                    if arr.len() >= 6 {
                        bboxes.insert(
                            k.clone(),
                            [
                                arr[0].as_f64().unwrap_or(0.0) as f32,
                                arr[1].as_f64().unwrap_or(0.0) as f32,
                                arr[2].as_f64().unwrap_or(0.0) as f32,
                                arr[3].as_f64().unwrap_or(0.0) as f32,
                                arr[4].as_f64().unwrap_or(0.0) as f32,
                                arr[5].as_f64().unwrap_or(0.0) as f32,
                            ],
                        );
                    }
                }
            }
        }
        let data = &raw[payload_off..];
        let stride = 40;
        let n_tris = (data.len() / stride).min(MAX_MESH_TRIS);
        let mut tris = Vec::with_capacity(n_tris);
        let f = |chunk: &[u8], off: usize| -> f32 {
            f32::from_le_bytes(chunk[off..off + 4].try_into().unwrap_or([0; 4]))
        };
        for i in 0..n_tris {
            let c = &data[i * stride..(i + 1) * stride];
            tris.push(MeshTri3d {
                v0: V3::new(f(c, 0), f(c, 4), f(c, 8)),
                v1: V3::new(f(c, 12), f(c, 16), f(c, 20)),
                v2: V3::new(f(c, 24), f(c, 28), f(c, 32)),
                rgb: [c[36], c[37], c[38]],
                comp_idx: c[39],
            });
        }
        Some(Self {
            rev,
            refs,
            bboxes,
            tris,
        })
    }
}

/// Translucent 3D mechanical enclosure shell + automated clearance/clash report.
#[derive(Debug, Clone, Default)]
pub struct EnclosureMesh3d {
    pub name: String,
    pub pass: bool,
    pub summary: String,
    pub clash_refs: Vec<String>,
    pub tris: Vec<[V3; 3]>,
}

impl EnclosureMesh3d {
    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        if raw.len() < 4 {
            return None;
        }
        let hlen = u32::from_le_bytes(raw[0..4].try_into().ok()?) as usize;
        let payload_off = 4usize.checked_add(hlen)?;
        if raw.len() < payload_off {
            return None;
        }
        let hdr: serde_json::Value = serde_json::from_slice(&raw[4..payload_off]).ok()?;
        let name = hdr.get("name").and_then(|x| x.as_str()).unwrap_or("Enclosure").to_string();
        let pass = hdr.get("pass").and_then(|x| x.as_bool()).unwrap_or(true);
        let summary = hdr.get("summary").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let clash_refs: Vec<String> = hdr
            .get("clashes")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| c.get("ref").and_then(|r| r.as_str()).map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let data = &raw[payload_off..];
        let stride = 36;
        let n_tris = (data.len() / stride).min(MAX_MESH_TRIS);
        let mut tris = Vec::with_capacity(n_tris);
        let f = |chunk: &[u8], off: usize| -> f32 {
            f32::from_le_bytes(chunk[off..off + 4].try_into().unwrap_or([0; 4]))
        };
        for i in 0..n_tris {
            let c = &data[i * stride..(i + 1) * stride];
            tris.push([
                V3::new(f(c, 0), f(c, 4), f(c, 8)),
                V3::new(f(c, 12), f(c, 16), f(c, 20)),
                V3::new(f(c, 24), f(c, 28), f(c, 32)),
            ]);
        }
        Some(Self {
            name,
            pass,
            summary,
            clash_refs,
            tris,
        })
    }
}

/// Live telemetry passed from `PcbPanel` into the 3D renderer (decoupled from private internals).
pub struct Live3dTelemetry<'a> {
    pub live_on: bool,
    pub running: bool,
    pub solver: &'a str,
    pub net_volts: &'a HashMap<String, f64>,
    /// Component refdes -> (sim_part_id, brightness 0..1, amps, volts)
    pub comp_parts: &'a HashMap<String, (String, f32, f64, f64)>,
    /// Optional real KiCad 10 .step GLB component meshes streamed from `:5051/api/mesh3d`
    pub mesh3d: Option<&'a KicadMesh3d>,
    /// Optional translucent mechanical enclosure shell & clash report from `:5051/api/enclosure`
    pub enclosure: Option<&'a EnclosureMesh3d>,
    /// Optional spatial review annotation pins: (index, x_mm, y_mm, note, resolved)
    pub annotations: &'a [(usize, f32, f32, String, bool)],
}

/// Outcome of handling 3D canvas mouse input.
pub struct Input3dOutcome {
    pub clicked_comp: Option<u32>,
    pub shift_clicked_comp: Option<u32>,
    pub hovered_comp: Option<u32>,
}

#[derive(Clone)]
struct Face {
    pass: i8, // -1 = far-side parts, 0 = PCB slab, 1 = visible-side copper/pads/vias, 2 = visible-side 3D parts
    pts: Vec<Pos2>,
    depth: f32,
    fill: Color32,
    stroke: Stroke,
}

#[derive(Clone)]
struct Glow3d {
    pos: Pos2,
    depth: f32,
    radius: f32,
    color: Color32,
    bright: f32,
    label: Option<String>,
}

#[derive(Clone)]
struct Label3d {
    pos: Pos2,
    depth: f32,
    text: String,
    size: f32,
    color: Color32,
}

struct CompHitBox {
    comp_id: u32,
    rect: Rect,
    depth: f32,
}

/// Board (wx, wy) mm -> centered Z-up world coords (X right, Y up-on-board = -(wy - h/2), Z up).
#[inline]
fn board_pt(board: &PcbBoard, wx: f32, wy: f32, z: f32) -> V3 {
    V3::new(wx - board.width_mm * 0.5, -(wy - board.height_mm * 0.5), z)
}

fn shade(base: Color32, normal: V3) -> Color32 {
    let l1 = V3::new(0.45, 0.35, 0.82).norm();
    let l2 = V3::new(-0.65, -0.40, 0.35).norm();
    let d1 = normal.dot(l1).max(0.0);
    let d2 = normal.dot(l2).max(0.0) * 0.28;
    let amb = 0.36;
    let k = (amb + d1 * 0.68 + d2).clamp(0.22, 1.18);
    Color32::from_rgba_unmultiplied(
        (base.r() as f32 * k).min(255.0) as u8,
        (base.g() as f32 * k).min(255.0) as u8,
        (base.b() as f32 * k).min(255.0) as u8,
        base.a(),
    )
}

fn push_quad(
    faces: &mut Vec<Face>,
    pass: i8,
    basis: &CameraBasis,
    v0: V3,
    v1: V3,
    v2: V3,
    v3: V3,
    base_col: Color32,
    stroke: Stroke,
    cull_backface: bool,
) {
    let (Some((p0, z0)), Some((p1, z1)), Some((p2, z2)), Some((p3, z3))) = (
        basis.project(v0),
        basis.project(v1),
        basis.project(v2),
        basis.project(v3),
    ) else {
        return;
    };
    if cull_backface {
        // Screen-space winding check (Y-down screen coords: CCW in world -> negative cross2d)
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let cross2d = e1.x * e2.y - e1.y * e2.x;
        if cross2d > 0.0 {
            return;
        }
    }
    let normal = v1.sub(v0).cross(v2.sub(v0)).norm();
    let fill = shade(base_col, normal);
    let depth = (z0 + z1 + z2 + z3) * 0.25;
    faces.push(Face {
        pass,
        pts: vec![p0, p1, p2, p3],
        depth,
        fill,
        stroke,
    });
}

fn emit_box(
    faces: &mut Vec<Face>,
    pass: i8,
    basis: &CameraBasis,
    center: V3,
    sx: f32,
    sy: f32,
    sz: f32,
    rot_deg: f32,
    top_col: Color32,
    side_col: Color32,
    bot_col: Color32,
    edge_col: Color32,
) {
    let hx = sx * 0.5;
    let hy = sy * 0.5;
    let hz = sz * 0.5;
    let (sr, cr) = (-rot_deg).to_radians().sin_cos();
    let xform = |lx: f32, ly: f32, lz: f32| -> V3 {
        V3::new(
            center.x + lx * cr - ly * sr,
            center.y + lx * sr + ly * cr,
            center.z + lz,
        )
    };
    let b0 = xform(-hx, -hy, -hz);
    let b1 = xform(hx, -hy, -hz);
    let b2 = xform(hx, hy, -hz);
    let b3 = xform(-hx, hy, -hz);
    let t0 = xform(-hx, -hy, hz);
    let t1 = xform(hx, -hy, hz);
    let t2 = xform(hx, hy, hz);
    let t3 = xform(-hx, hy, hz);
    let st = if edge_col.a() == 0 {
        Stroke::NONE
    } else {
        Stroke::new(0.6_f32, edge_col)
    };

    // Top (+Z)
    push_quad(faces, pass, basis, t0, t1, t2, t3, top_col, st, true);
    // Bottom (-Z)
    push_quad(faces, pass, basis, b3, b2, b1, b0, bot_col, st, true);
    // Front (-Y)
    push_quad(faces, pass, basis, b0, b1, t1, t0, side_col, st, true);
    // Back (+Y)
    push_quad(faces, pass, basis, b2, b3, t3, t2, side_col, st, true);
    // Right (+X)
    push_quad(faces, pass, basis, b1, b2, t2, t1, side_col, st, true);
    // Left (-X)
    push_quad(faces, pass, basis, b3, b0, t0, t3, side_col, st, true);
}

fn emit_cylinder(
    faces: &mut Vec<Face>,
    pass: i8,
    basis: &CameraBasis,
    center: V3,
    radius: f32,
    height: f32,
    sides: usize,
    top_col: Color32,
    side_col: Color32,
) {
    let hz = height * 0.5;
    let mut top_ring = Vec::with_capacity(sides);
    let mut bot_ring = Vec::with_capacity(sides);
    for i in 0..sides {
        let a = (i as f32 / sides as f32) * std::f32::consts::TAU;
        let (sa, ca) = a.sin_cos();
        top_ring.push(V3::new(center.x + radius * ca, center.y + radius * sa, center.z + hz));
        bot_ring.push(V3::new(center.x + radius * ca, center.y + radius * sa, center.z - hz));
    }
    let st = Stroke::NONE;
    for i in 0..sides {
        let j = (i + 1) % sides;
        push_quad(faces, pass, basis, bot_ring[i], bot_ring[j], top_ring[j], top_ring[i], side_col, st, true);
    }
    // Top cap
    let mut cap_pts = Vec::with_capacity(sides);
    let mut depth_sum = 0.0_f32;
    for &v in &top_ring {
        if let Some((p, z)) = basis.project(v) {
            cap_pts.push(p);
            depth_sum += z;
        }
    }
    if cap_pts.len() == sides {
        let e1 = cap_pts[1] - cap_pts[0];
        let e2 = cap_pts[2] - cap_pts[0];
        if e1.x * e2.y - e1.y * e2.x <= 0.0 {
            faces.push(Face {
                pass,
                pts: cap_pts,
                depth: depth_sum / sides as f32,
                fill: shade(top_col, V3::new(0.0, 0.0, 1.0)),
                stroke: st,
            });
        }
    }
}

fn emit_ribbon_seg(
    faces: &mut Vec<Face>,
    pass: i8,
    basis: &CameraBasis,
    a: V3,
    b: V3,
    width: f32,
    col: Color32,
    depth_bias: f32,
) {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-4 {
        return;
    }
    let hw = (width * 0.5).max(0.10);
    let nx = -dy / len * hw;
    let ny = dx / len * hw;
    let v0 = V3::new(a.x + nx, a.y + ny, a.z);
    let v1 = V3::new(b.x + nx, b.y + ny, b.z);
    let v2 = V3::new(b.x - nx, b.y - ny, b.z);
    let v3 = V3::new(a.x - nx, a.y - ny, a.z);
    if let (Some((p0, z0)), Some((p1, z1)), Some((p2, z2)), Some((p3, z3))) = (
        basis.project(v0),
        basis.project(v1),
        basis.project(v2),
        basis.project(v3),
    ) {
        faces.push(Face {
            pass,
            pts: vec![p0, p1, p2, p3],
            depth: (z0 + z1 + z2 + z3) * 0.25 + depth_bias,
            fill: col,
            stroke: Stroke::NONE,
        });
    }
}

fn classify_comp<'a>(board: &'a PcbBoard, c: &'a PcbComponent) -> (&'a str, Option<&'a str>) {
    if let Some(meta) = board.sim_link.as_ref().and_then(|l| l.ref_meta.get(&c.refdes)) {
        if !meta.kind.is_empty() {
            return (meta.kind.as_str(), meta.color.as_deref());
        }
    }
    let fp = c.footprint.to_ascii_uppercase();
    let val = c.value.to_ascii_uppercase();
    let ref_u = c.refdes.to_ascii_uppercase();
    if fp.contains("MOUNTINGHOLE") || (ref_u.starts_with('H') && !fp.contains("HDR") && !fp.contains("PINHEADER")) {
        ("mounting_hole", None)
    } else if ref_u.starts_with("BZ") || fp.contains("BUZZER") || val.contains("BUZZER") || val.contains("PIEZO") {
        ("buzzer", None)
    } else if fp.contains("QFP") || fp.contains("QFN") || fp.contains("SOIC") || fp.contains("DIP") || fp.contains("SOT") || ref_u.starts_with('U') || c.pads.len() >= 6 {
        ("mcu", None)
    } else if fp.contains("LED") || val.starts_with("LED") || c.refdes.starts_with('D') {
        let col = if val.contains("RED") {
            Some("red")
        } else if val.contains("BLUE") {
            Some("blue")
        } else if val.contains("AMBER") || val.contains("YELLOW") {
            Some("amber")
        } else {
            Some("green")
        };
        ("led", col)
    } else if fp.contains("SW_PUSH") || fp.contains("BUTTON") || c.refdes.starts_with("SW") {
        ("button", None)
    } else if fp.contains("POTENTIOMETER") || fp.contains("3296") || fp.contains("3386") || c.refdes.starts_with("RV") {
        ("pot", None)
    } else if fp.contains("USB") {
        ("usb", None)
    } else if fp.contains("PINHEADER") || c.refdes.starts_with('J') {
        ("header", None)
    } else if c.refdes.starts_with('C') || fp.starts_with("C_") {
        ("capacitor", None)
    } else {
        ("resistor", None)
    }
}

/// Handle interactive 3D orbit/pan/zoom/click input and paint the live 3D PCB canvas.
pub fn interact_and_paint_3d(
    ui: &Ui,
    p: Painter,
    rect: Rect,
    resp: &Response,
    board: &PcbBoard,
    cam: &mut PcbCamera3d,
    selected_comp_id: Option<u32>,
    show_gnd_pour: bool,
    tel: &Live3dTelemetry<'_>,
    pal: &jac_ui::theme::JacPalette,
) -> Input3dOutcome {
    if !cam.fitted {
        cam.fit(board);
    }

    // 1. Camera controls: Left-drag = Orbit, Right/Middle-drag = Pan, Scroll = Zoom
    if resp.dragged_by(PointerButton::Primary) {
        let d = resp.drag_delta();
        cam.yaw = (cam.yaw + d.x * 0.0085).rem_euclid(std::f32::consts::TAU);
        cam.pitch = (cam.pitch + d.y * 0.0085).clamp(-1.55, 1.55);
    }
    if resp.dragged_by(PointerButton::Secondary) || resp.dragged_by(PointerButton::Middle) {
        cam.pan += resp.drag_delta();
    }
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.1 {
            let factor = (1.0 - scroll * 0.0022).clamp(0.75, 1.32);
            cam.dist = (cam.dist * factor).clamp(16.0, 280.0);
        }
    }

    // Precompute camera basis once per frame for all vertex projections!
    let basis = cam.basis_for(rect);

    // 2. Studio dark gradient background & subtle perspective floor grid
    p.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(13, 17, 24));
    let floor_z = -2.2_f32;
    let grid_half = (board.width_mm.max(board.height_mm) * 0.95).clamp(32.0, 90.0);
    let step = 8.0_f32;
    let gcol = Color32::from_rgba_unmultiplied(90, 118, 155, 28);
    let mut g = -grid_half;
    while g <= grid_half + 0.01 {
        if let (Some((a, _)), Some((b, _))) = (
            basis.project(V3::new(g, -grid_half, floor_z)),
            basis.project(V3::new(g, grid_half, floor_z)),
        ) {
            p.line_segment([a, b], Stroke::new(1.0_f32, gcol));
        }
        if let (Some((a, _)), Some((b, _))) = (
            basis.project(V3::new(-grid_half, g, floor_z)),
            basis.project(V3::new(grid_half, g, floor_z)),
        ) {
            p.line_segment([a, b], Stroke::new(1.0_f32, gcol));
        }
        g += step;
    }

    // Soft cast shadow on floor beneath PCB
    let bw = board.width_mm;
    let bh = board.height_mm;
    let sh_pts: Vec<Pos2> = [
        V3::new(-bw * 0.52 + 1.8, -bh * 0.52 - 1.8, floor_z + 0.05),
        V3::new(bw * 0.52 + 1.8, -bh * 0.52 - 1.8, floor_z + 0.05),
        V3::new(bw * 0.52 + 1.8, bh * 0.52 - 1.8, floor_z + 0.05),
        V3::new(-bw * 0.52 + 1.8, bh * 0.52 - 1.8, floor_z + 0.05),
    ]
    .iter()
    .filter_map(|&v| basis.project(v).map(|(pt, _)| pt))
    .collect();
    if sh_pts.len() == 4 {
        p.add(Shape::convex_polygon(
            sh_pts,
            Color32::from_rgba_unmultiplied(4, 6, 10, 125),
            Stroke::NONE,
        ));
    }

    // 3. Collect all 3D faces, glowing 3D LEDs, floating silkscreen labels & component hitboxes
    let mut faces: Vec<Face> = Vec::with_capacity(2048);
    let mut glows: Vec<Glow3d> = Vec::new();
    let mut labels: Vec<Label3d> = Vec::new();
    let mut hitboxes: Vec<CompHitBox> = Vec::with_capacity(board.components.len());

    let top_visible = cam.pitch >= -0.05;
    let bot_visible = cam.pitch <= 0.05;

    // 3a. 1.6 mm FR-4 PCB Substrate Slab (Pass 0 — always behind visible-side copper & parts!)
    let board_t = 1.6_f32;
    let top_z = board_t * 0.5;
    let bot_z = -board_t * 0.5;
    let mask_top = Color32::from_rgb(24, 72, 46);
    let mask_bot = if show_gnd_pour {
        Color32::from_rgb(22, 62, 76)
    } else {
        Color32::from_rgb(20, 62, 40)
    };
    let fr4_edge = Color32::from_rgb(154, 138, 92);
    emit_box(
        &mut faces,
        0,
        &basis,
        V3::ZERO,
        bw,
        bh,
        board_t,
        0.0,
        mask_top,
        fr4_edge,
        mask_bot,
        Color32::from_rgb(214, 188, 86),
    );

    // 3b. 3D Routed Copper Traces (Pass 1 — cleanly on top of visible board face!)
    for tr in &board.tracks {
        let is_front = tr.layer == CopperLayer::Front;
        if (is_front && !top_visible) || (!is_front && !bot_visible) {
            continue;
        }
        let z = if is_front { top_z + 0.05 } else { bot_z - 0.05 };
        let a = board_pt(board, tr.x1, tr.y1, z);
        let b = board_pt(board, tr.x2, tr.y2, z);
        let live_v = if tel.live_on { tel.net_volts.get(&tr.net).copied() } else { None };
        let col = if let Some(v) = live_v {
            live_voltage_color(v, &tr.net, tr.layer)
        } else if is_front {
            Color32::from_rgb(176, 132, 68)
        } else {
            Color32::from_rgb(76, 142, 224)
        };
        if let Some(v) = live_v {
            if v >= 0.35 {
                let glow_c = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 68);
                emit_ribbon_seg(&mut faces, 1, &basis, a, b, tr.width + 0.42, glow_c, 0.25);
            }
        }
        emit_ribbon_seg(&mut faces, 1, &basis, a, b, tr.width.max(0.22), col, 0.0);
    }

    // 3c. Vias (Pass 1 — metallic gold annular rings on visible side)
    for via in &board.vias {
        let z = if top_visible { top_z + 0.07 } else { bot_z - 0.07 };
        let vpt = board_pt(board, via.x, via.y, z);
        let r = via.outer_dia.max(0.55) * 0.5;
        emit_cylinder(
            &mut faces,
            1,
            &basis,
            vpt,
            r,
            0.06,
            8,
            Color32::from_rgb(225, 190, 92),
            Color32::from_rgb(180, 145, 65),
        );
    }

    // 3d. Components (Pass 1 for pads; Pass 2 for visible-side 3D parts, Pass -1 for far-side parts!)
    let top_part_pass: i8 = if top_visible { 2 } else { -1 };
    let mesh3d_opt = tel.mesh3d.filter(|m| !m.tris.is_empty());

    // If real KiCad 10 .step GLB meshes are streamed from :5051/api/mesh3d, emit ALL real triangles!
    if let Some(m3d) = mesh3d_opt {
        for tri in &m3d.tris {
            let (Some((p0, z0)), Some((p1, z1)), Some((p2, z2))) = (
                basis.project(tri.v0),
                basis.project(tri.v1),
                basis.project(tri.v2),
            ) else {
                continue;
            };
            // Backface cull (screen-space winding check; keep both sides for thin metallic sheets if needed)
            let e1 = p1 - p0;
            let e2 = p2 - p0;
            let cross2d = e1.x * e2.y - e1.y * e2.x;
            if cross2d > 0.0 {
                continue;
            }
            let normal = tri.v1.sub(tri.v0).cross(tri.v2.sub(tri.v0)).norm();
            let base = Color32::from_rgb(tri.rgb[0], tri.rgb[1], tri.rgb[2]);
            let fill = shade(base, normal);
            let cz = (tri.v0.z + tri.v1.z + tri.v2.z) * (1.0 / 3.0);
            let tri_pass: i8 = if cz >= 0.0 {
                if top_visible { 2 } else { -1 }
            } else if bot_visible {
                2
            } else {
                -1
            };
            faces.push(Face {
                pass: tri_pass,
                pts: vec![p0, p1, p2],
                depth: (z0 + z1 + z2) * (1.0 / 3.0),
                fill,
                stroke: Stroke::NONE,
            });
        }
    }

    for comp in &board.components {
        let (kind, led_col_opt) = classify_comp(board, comp);
        let is_sel = selected_comp_id == Some(comp.id);
        let (bw_c, bh_c) = comp.world_body_size();
        let real_bbox = mesh3d_opt.and_then(|m| m.bboxes.get(&comp.refdes).copied());
        let has_real_mesh = real_bbox.is_some();

        // Track projected screen bbox for 3D click & hover picking
        let mut hmin = Pos2::new(f32::MAX, f32::MAX);
        let mut hmax = Pos2::new(f32::MIN, f32::MIN);
        let mut hdepth = f32::MAX;
        let mut include_hit = |v: V3| {
            if let Some((sp, z)) = basis.project(v) {
                hmin.x = hmin.x.min(sp.x);
                hmin.y = hmin.y.min(sp.y);
                hmax.x = hmax.x.max(sp.x);
                hmax.y = hmax.y.max(sp.y);
                hdepth = hdepth.min(z);
            }
        };

        // Pads on board surface (Pass 1)
        for pad in &comp.pads {
            let (px, py) = comp.pad_world_pos(pad);
            let (pw, ph) = comp.pad_world_size(pad);
            let live_v = if tel.live_on { tel.net_volts.get(&pad.net).copied() } else { None };
            let pad_col = if let Some(v) = live_v {
                if v >= 0.35 {
                    live_voltage_color(v, &pad.net, comp.layer)
                } else {
                    Color32::from_rgb(184, 192, 204)
                }
            } else {
                Color32::from_rgb(226, 188, 92)
            };
            if top_visible {
                let zp = top_z + 0.07;
                if pad.kind == PadKind::Tht {
                    emit_cylinder(
                        &mut faces,
                        1,
                        &basis,
                        board_pt(board, px, py, zp),
                        pw.max(ph) * 0.5,
                        0.08,
                        10,
                        pad_col,
                        Color32::from_rgb(176, 140, 62),
                    );
                } else {
                    emit_box(
                        &mut faces,
                        1,
                        &basis,
                        board_pt(board, px, py, zp),
                        pw.max(0.24),
                        ph.max(0.24),
                        0.07,
                        0.0,
                        pad_col,
                        pad_col,
                        pad_col,
                        Color32::from_rgba_unmultiplied(0, 0, 0, 40),
                    );
                }
            }
            if bot_visible && !has_real_mesh && pad.kind == PadKind::Tht {
                emit_cylinder(
                    &mut faces,
                    2,
                    &basis,
                    board_pt(board, px, py, bot_z - 0.55),
                    (pad.drill * 0.38).max(0.25),
                    1.1,
                    8,
                    Color32::from_rgb(212, 218, 226),
                    Color32::from_rgb(175, 182, 194),
                );
            }
        }

        // 3D package geometry on Top (F.Cu) — real KiCad .step GLB mesh already emitted above;
        // emit live glowing 3D LED halos & real bboxes, or procedural fallback when offline!
        let c_base = board_pt(board, comp.x, comp.y, top_z);
        let sel_edge = if is_sel {
            Color32::from_rgb(255, 224, 92)
        } else {
            Color32::from_rgba_unmultiplied(15, 18, 24, 150)
        };

        let mut pkg_h = 1.0_f32;
        let mut lbl_xy = (comp.x, comp.y);
        if let Some(bb) = real_bbox {
            // Exact real KiCad STEP bounding box -> exact hitbox & label height!
            lbl_xy = (
                (bb[0] + bb[3]) * 0.5 + board.width_mm * 0.5,
                board.height_mm * 0.5 - (bb[1] + bb[4]) * 0.5,
            );
            pkg_h = (bb[5] - top_z).max(0.4);
            include_hit(V3::new(bb[0], bb[1], bb[2].max(top_z)));
            include_hit(V3::new(bb[3], bb[4], bb[5]));
            include_hit(V3::new(bb[0], bb[4], bb[5]));
            include_hit(V3::new(bb[3], bb[1], bb[2].max(top_z)));

            // Even with real KiCad STEP models, overlay LIVE RENODE 3D GLOWING LED BLOOM!
            if kind == "led" {
                let col_name = led_col_opt.unwrap_or("green");
                let base_c = led_base_color(col_name);
                let live_st = if tel.live_on { tel.comp_parts.get(&comp.refdes) } else { None };
                let bright = live_st.map(|s| s.1.clamp(0.0, 1.0)).unwrap_or(0.0);
                if bright > 0.02 {
                    let lens_top = V3::new((bb[0] + bb[3]) * 0.5, (bb[1] + bb[4]) * 0.5, bb[5] + 0.15);
                    if let Some((sp, z)) = basis.project(lens_top) {
                        let ma = live_st.map(|s| s.2.abs() * 1000.0).unwrap_or(0.0);
                        glows.push(Glow3d {
                            pos: sp,
                            depth: z - 0.5,
                            radius: (rect.height() / z.max(12.0) * 1.15).clamp(8.0, 26.0),
                            color: base_c,
                            bright,
                            label: if ma >= 0.05 { Some(format!("{ma:.1}mA")) } else { None },
                        });
                    }
                }
            }
        } else if top_visible || cam.pitch > -0.35 {
            match kind {
                "mcu" => {
                    // Black matte TQFP / QFN / SOIC epoxy package + silver gull-wing leads!
                    let body_sx = (bw_c * 0.72).clamp(4.0, 16.0);
                    let body_sy = (bh_c * 0.72).clamp(4.0, 16.0);
                    pkg_h = 1.25;
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        c_base.add(V3::new(0.0, 0.0, 0.12 + pkg_h * 0.5)),
                        body_sx,
                        body_sy,
                        pkg_h,
                        comp.rot_deg,
                        Color32::from_rgb(44, 47, 54),
                        Color32::from_rgb(30, 33, 39),
                        Color32::from_rgb(22, 24, 28),
                        sel_edge,
                    );
                    // Silver metallic gull-wing leads stepping down onto every SMD pad!
                    let lead_col = Color32::from_rgb(214, 220, 230);
                    let lead_side = Color32::from_rgb(162, 170, 184);
                    for pad in &comp.pads {
                        let (px, py) = comp.pad_world_pos(pad);
                        let (pw, ph) = comp.pad_world_size(pad);
                        let lpt = board_pt(board, px, py, top_z + 0.28);
                        emit_box(
                            &mut faces,
                            top_part_pass,
                            &basis,
                            lpt,
                            pw.min(0.95).max(0.22),
                            ph.min(0.95).max(0.22),
                            0.38,
                            0.0,
                            lead_col,
                            lead_side,
                            lead_side,
                            Color32::from_rgba_unmultiplied(0, 0, 0, 40),
                        );
                    }
                    // Pin-1 white dimple near first pad
                    if let Some(p1) = comp.pads.first() {
                        let (p1x, p1y) = comp.pad_world_pos(p1);
                        let dx = p1x - comp.x;
                        let dy = p1y - comp.y;
                        let dl = (dx * dx + dy * dy).sqrt().max(1.0);
                        let dm = board_pt(
                            board,
                            comp.x + (dx / dl) * (body_sx * 0.34),
                            comp.y + (dy / dl) * (body_sy * 0.34),
                            top_z + 0.12 + pkg_h + 0.04,
                        );
                        emit_cylinder(
                            &mut faces,
                            top_part_pass,
                            &basis,
                            dm,
                            0.42,
                            0.05,
                            8,
                            Color32::from_rgb(228, 232, 238),
                            Color32::from_rgb(180, 186, 196),
                        );
                    }
                }
                "pot" => {
                    // Authentic Bourns 3296W multi-turn vertical trimpot:
                    // visible THT silver legs, 4 corner standoff feet, beveled cobalt-blue body,
                    // recessed collar, brass adjustment screw with live-rotating screwdriver slot!
                    let (avg_x, avg_y) = if !comp.pads.is_empty() {
                        let mut sx = 0.0;
                        let mut sy = 0.0;
                        for pad in &comp.pads {
                            let (px, py) = comp.pad_world_pos(pad);
                            sx += px;
                            sy += py;
                        }
                        (sx / comp.pads.len() as f32, sy / comp.pads.len() as f32)
                    } else {
                        (comp.x, comp.y)
                    };
                    lbl_xy = (avg_x, avg_y);
                    // 1) Visible silver THT leads dropping into the 3 gold plated-through pads
                    for pad in &comp.pads {
                        let (px, py) = comp.pad_world_pos(pad);
                        emit_cylinder(
                            &mut faces,
                            top_part_pass,
                            &basis,
                            board_pt(board, px, py, top_z + 0.45),
                            0.32,
                            0.9,
                            8,
                            Color32::from_rgb(220, 226, 234),
                            Color32::from_rgb(176, 184, 196),
                        );
                    }
                    // 2) 4 tiny cobalt-blue molded standoff feet (0.55 mm lift)
                    for &(fx, fy) in &[(-4.1, -1.9), (4.1, -1.9), (4.1, 1.9), (-4.1, 1.9)] {
                        emit_box(
                            &mut faces,
                            top_part_pass,
                            &basis,
                            board_pt(board, avg_x + fx, avg_y + fy, top_z + 0.30),
                            1.1,
                            0.85,
                            0.55,
                            comp.rot_deg,
                            Color32::from_rgb(24, 92, 178),
                            Color32::from_rgb(18, 72, 146),
                            Color32::from_rgb(14, 56, 118),
                            Color32::from_rgba_unmultiplied(0, 0, 0, 70),
                        );
                    }
                    // 3) Main Bourns 3296W cobalt-blue housing (lifted 0.55 mm on feet)
                    let body_h = 8.4_f32;
                    let body_z = top_z + 0.55 + body_h * 0.5;
                    let pot_c = board_pt(board, avg_x, avg_y, body_z);
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        pot_c,
                        9.5,
                        4.8,
                        body_h,
                        comp.rot_deg,
                        Color32::from_rgb(38, 122, 218),
                        Color32::from_rgb(26, 96, 184),
                        Color32::from_rgb(16, 68, 138),
                        sel_edge,
                    );
                    // 4) Beveled top cap + subtle molded lip
                    let cap_z = top_z + 0.55 + body_h + 0.32;
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        board_pt(board, avg_x, avg_y, cap_z),
                        9.0,
                        4.3,
                        0.64,
                        comp.rot_deg,
                        Color32::from_rgb(52, 138, 232),
                        Color32::from_rgb(30, 104, 196),
                        Color32::from_rgb(20, 78, 154),
                        Color32::from_rgba_unmultiplied(12, 42, 88, 140),
                    );
                    // 5) White Bourns marking band along front face
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        board_pt(board, avg_x - 0.8, avg_y + 2.43, top_z + 5.6),
                        5.2,
                        0.08,
                        0.55,
                        comp.rot_deg,
                        Color32::from_rgb(235, 240, 248),
                        Color32::from_rgb(215, 224, 236),
                        Color32::from_rgb(195, 206, 220),
                        Color32::TRANSPARENT,
                    );
                    // 6) Recessed collar + shiny brass multi-turn adjustment screw + live-rotating slot!
                    let screw_x = avg_x + 2.85;
                    let screw_base_z = top_z + 0.55 + body_h + 0.64;
                    emit_cylinder(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        board_pt(board, screw_x, avg_y, screw_base_z + 0.14),
                        1.45,
                        0.28,
                        14,
                        Color32::from_rgb(18, 66, 134),
                        Color32::from_rgb(14, 52, 108),
                    );
                    let screw_top_z = screw_base_z + 0.72;
                    emit_cylinder(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        board_pt(board, screw_x, avg_y, screw_top_z),
                        1.15,
                        1.05,
                        16,
                        Color32::from_rgb(244, 204, 82),
                        Color32::from_rgb(196, 156, 48),
                    );
                    // Screwdriver slot rotated live by Renode wiper voltage (pad 2)!
                    let wiper_v = comp
                        .pads
                        .get(1)
                        .and_then(|p| tel.net_volts.get(&p.net).copied())
                        .unwrap_or(1.65);
                    let slot_deg = (wiper_v / 3.3 * 300.0) as f32 + comp.rot_deg;
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        board_pt(board, screw_x, avg_y, screw_top_z + 0.54),
                        2.05,
                        0.34,
                        0.12,
                        slot_deg,
                        Color32::from_rgb(76, 58, 18),
                        Color32::from_rgb(56, 42, 12),
                        Color32::from_rgb(42, 32, 10),
                        Color32::TRANSPARENT,
                    );
                    pkg_h = body_h + 2.4;
                    include_hit(pot_c.add(V3::new(-4.8, -2.5, -body_h * 0.5)));
                    include_hit(pot_c.add(V3::new(4.8, 2.5, body_h * 0.5 + 1.8)));
                }
                "button" => {
                    let (avg_x, avg_y) = if !comp.pads.is_empty() {
                        let mut sx = 0.0;
                        let mut sy = 0.0;
                        for pad in &comp.pads {
                            let (px, py) = comp.pad_world_pos(pad);
                            sx += px;
                            sy += py;
                        }
                        (sx / comp.pads.len() as f32, sy / comp.pads.len() as f32)
                    } else {
                        (comp.x, comp.y)
                    };
                    lbl_xy = (avg_x, avg_y);
                    // 4 silver THT legs dropping into the corner pads
                    for pad in &comp.pads {
                        let (px, py) = comp.pad_world_pos(pad);
                        emit_cylinder(
                            &mut faces,
                            top_part_pass,
                            &basis,
                            board_pt(board, px, py, top_z + 0.65),
                            0.34,
                            1.2,
                            8,
                            Color32::from_rgb(218, 224, 232),
                            Color32::from_rgb(168, 176, 188),
                        );
                    }
                    pkg_h = 5.4;
                    let sw_body = board_pt(board, avg_x, avg_y, top_z + 0.15 + 1.7);
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        sw_body,
                        6.0,
                        6.0,
                        3.4,
                        comp.rot_deg,
                        Color32::from_rgb(232, 234, 238),
                        Color32::from_rgb(36, 39, 46),
                        Color32::from_rgb(28, 30, 35),
                        sel_edge,
                    );
                    for &(ox, oy) in &[(-2.1, -2.1), (2.1, -2.1), (2.1, 2.1), (-2.1, 2.1)] {
                        emit_cylinder(
                            &mut faces,
                            top_part_pass,
                            &basis,
                            board_pt(board, avg_x + ox, avg_y + oy, top_z + 3.72),
                            0.55,
                            0.35,
                            8,
                            Color32::from_rgb(38, 40, 46),
                            Color32::from_rgb(24, 26, 30),
                        );
                    }
                    let plunger = board_pt(board, avg_x, avg_y, top_z + 3.55 + 0.8);
                    emit_cylinder(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        plunger,
                        1.75,
                        1.6,
                        14,
                        Color32::from_rgb(42, 46, 54),
                        Color32::from_rgb(24, 27, 32),
                    );
                    include_hit(sw_body.add(V3::new(-3.2, -3.2, -1.7)));
                    include_hit(plunger.add(V3::new(3.2, 3.2, 1.0)));
                }
                "led" => {
                    let col_name = led_col_opt.unwrap_or("green");
                    let base_c = led_base_color(col_name);
                    let live_st = if tel.live_on { tel.comp_parts.get(&comp.refdes) } else { None };
                    let bright = live_st.map(|s| s.1.clamp(0.0, 1.0)).unwrap_or(0.0);
                    pkg_h = 0.95;
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        c_base.add(V3::new(0.0, 0.0, 0.20)),
                        bw_c.clamp(1.6, 2.6),
                        bh_c.clamp(0.85, 1.4),
                        0.36,
                        comp.rot_deg,
                        Color32::from_rgb(230, 232, 236),
                        Color32::from_rgb(190, 195, 204),
                        Color32::from_rgb(160, 166, 176),
                        sel_edge,
                    );
                    let lens_col = if bright > 0.02 {
                        Color32::from_rgb(
                            (base_c.r() as f32 * (0.55 + 0.45 * bright)).min(255.0) as u8,
                            (base_c.g() as f32 * (0.55 + 0.45 * bright)).min(255.0) as u8,
                            (base_c.b() as f32 * (0.55 + 0.45 * bright)).min(255.0) as u8,
                        )
                    } else {
                        base_c.gamma_multiply(0.45)
                    };
                    let lens_c = c_base.add(V3::new(0.0, 0.0, 0.62));
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        lens_c,
                        bw_c.clamp(1.0, 1.5),
                        bh_c.clamp(0.75, 1.15),
                        0.52,
                        comp.rot_deg,
                        lens_col,
                        lens_col.gamma_multiply(0.85),
                        lens_col.gamma_multiply(0.70),
                        Color32::from_rgba_unmultiplied(255, 255, 255, if bright > 0.02 { 150 } else { 40 }),
                    );
                    if bright > 0.02 {
                        if let Some((sp, z)) = basis.project(lens_c.add(V3::new(0.0, 0.0, 0.25))) {
                            let ma = live_st.map(|s| s.2.abs() * 1000.0).unwrap_or(0.0);
                            glows.push(Glow3d {
                                pos: sp,
                                depth: z - 0.5,
                                radius: (rect.height() / z.max(12.0) * 1.15).clamp(8.0, 26.0),
                                color: base_c,
                                bright,
                                label: if ma >= 0.05 { Some(format!("{ma:.1}mA")) } else { None },
                            });
                        }
                    }
                }
                "capacitor" => {
                    pkg_h = 0.65;
                    let sx = bw_c.clamp(1.0, 2.2);
                    let sy = bh_c.clamp(0.55, 1.3);
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        c_base.add(V3::new(0.0, 0.0, pkg_h * 0.5 + 0.04)),
                        sx * 0.62,
                        sy,
                        pkg_h,
                        comp.rot_deg,
                        Color32::from_rgb(176, 134, 86),
                        Color32::from_rgb(142, 104, 62),
                        Color32::from_rgb(112, 82, 48),
                        sel_edge,
                    );
                    for side in [-1.0_f32, 1.0_f32] {
                        let (sr, cr) = (-comp.rot_deg).to_radians().sin_cos();
                        let off = side * sx * 0.40;
                        emit_box(
                            &mut faces,
                            top_part_pass,
                            &basis,
                            c_base.add(V3::new(off * cr, off * sr, pkg_h * 0.5 + 0.05)),
                            sx * 0.24,
                            sy * 1.02,
                            pkg_h * 1.02,
                            comp.rot_deg,
                            Color32::from_rgb(218, 224, 232),
                            Color32::from_rgb(175, 182, 194),
                            Color32::from_rgb(140, 148, 160),
                            Color32::from_rgba_unmultiplied(0, 0, 0, 35),
                        );
                    }
                }
                "usb" => {
                    pkg_h = 3.2;
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        c_base.add(V3::new(0.0, 0.0, pkg_h * 0.5 + 0.05)),
                        bw_c.max(8.5),
                        bh_c.max(7.0),
                        pkg_h,
                        comp.rot_deg,
                        Color32::from_rgb(198, 206, 218),
                        Color32::from_rgb(156, 164, 176),
                        Color32::from_rgb(122, 130, 142),
                        sel_edge,
                    );
                }
                "mounting_hole" => {
                    pkg_h = 0.05;
                }
                "buzzer" => {
                    pkg_h = 9.2;
                    emit_cylinder(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        board_pt(board, comp.x, comp.y, top_z + pkg_h * 0.5),
                        6.0,
                        pkg_h,
                        18,
                        Color32::from_rgb(32, 36, 44),
                        Color32::from_rgb(20, 23, 29),
                    );
                    emit_cylinder(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        board_pt(board, comp.x, comp.y, top_z + pkg_h + 0.06),
                        1.45,
                        0.12,
                        12,
                        Color32::from_rgb(16, 18, 22),
                        Color32::from_rgb(198, 168, 92),
                    );
                }
                "header" => {
                    pkg_h = 2.5;
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        c_base.add(V3::new(0.0, 0.0, pkg_h * 0.5 + 0.05)),
                        bw_c.max(2.5),
                        bh_c.max(2.5),
                        pkg_h,
                        comp.rot_deg,
                        Color32::from_rgb(38, 42, 48),
                        Color32::from_rgb(26, 28, 34),
                        Color32::from_rgb(20, 22, 26),
                        sel_edge,
                    );
                    for pad in &comp.pads {
                        let (px, py) = comp.pad_world_pos(pad);
                        emit_box(
                            &mut faces,
                            top_part_pass,
                            &basis,
                            board_pt(board, px, py, top_z + 4.4),
                            0.64,
                            0.64,
                            6.0,
                            0.0,
                            Color32::from_rgb(238, 198, 76),
                            Color32::from_rgb(198, 158, 52),
                            Color32::from_rgb(160, 128, 40),
                            Color32::from_rgba_unmultiplied(0, 0, 0, 40),
                        );
                    }
                }
                _ => {
                    pkg_h = 0.55;
                    let sx = bw_c.clamp(1.0, 2.2);
                    let sy = bh_c.clamp(0.55, 1.3);
                    emit_box(
                        &mut faces,
                        top_part_pass,
                        &basis,
                        c_base.add(V3::new(0.0, 0.0, pkg_h * 0.5 + 0.04)),
                        sx * 0.62,
                        sy,
                        pkg_h,
                        comp.rot_deg,
                        Color32::from_rgb(44, 48, 56),
                        Color32::from_rgb(220, 224, 232),
                        Color32::from_rgb(32, 34, 40),
                        sel_edge,
                    );
                    for side in [-1.0_f32, 1.0_f32] {
                        let (sr, cr) = (-comp.rot_deg).to_radians().sin_cos();
                        let off = side * sx * 0.40;
                        emit_box(
                            &mut faces,
                            top_part_pass,
                            &basis,
                            c_base.add(V3::new(off * cr, off * sr, pkg_h * 0.5 + 0.05)),
                            sx * 0.24,
                            sy * 1.02,
                            pkg_h * 1.02,
                            comp.rot_deg,
                            Color32::from_rgb(218, 224, 232),
                            Color32::from_rgb(175, 182, 194),
                            Color32::from_rgb(140, 148, 160),
                            Color32::from_rgba_unmultiplied(0, 0, 0, 35),
                        );
                    }
                }
            }
        }

        // Hitbox corners for 3D selection
        include_hit(c_base.add(V3::new(-bw_c * 0.55, -bh_c * 0.55, 0.0)));
        include_hit(c_base.add(V3::new(bw_c * 0.55, bh_c * 0.55, pkg_h)));
        if hmin.x < hmax.x && hmin.y < hmax.y {
            hitboxes.push(CompHitBox {
                comp_id: comp.id,
                rect: Rect::from_min_max(hmin, hmax).expand(5.0),
                depth: hdepth,
            });
        }

        // Floating silkscreen RefDes label cleanly centered above component body
        if top_visible {
            let lbl_pt = board_pt(board, lbl_xy.0, lbl_xy.1, top_z + pkg_h + 0.65);
            if let Some((sp, z)) = basis.project(lbl_pt) {
                labels.push(Label3d {
                    pos: sp,
                    depth: z - 0.3,
                    text: comp.refdes.clone(),
                    size: if kind == "mcu" { 11.5 } else { 9.5 },
                    color: if is_sel {
                        Color32::from_rgb(255, 224, 96)
                    } else {
                        Color32::from_rgb(232, 238, 246)
                    },
                });
            }
        }
    }

    // 3e. Translucent 3D Mechanical Enclosure Shell (Pass 3 — ECAD/MCAD Fit-Check!)
    if let Some(enc) = tel.enclosure {
        let (shell_fill, shell_edge) = if enc.pass {
            (
                Color32::from_rgba_unmultiplied(64, 212, 248, 24),
                Stroke::new(1.1_f32, Color32::from_rgba_unmultiplied(84, 228, 255, 130)),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(255, 84, 92, 26),
                Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(255, 108, 114, 165)),
            )
        };
        for tri in &enc.tris {
            if let (Some((p0, z0)), Some((p1, z1)), Some((p2, z2))) = (
                basis.project(tri[0]),
                basis.project(tri[1]),
                basis.project(tri[2]),
            ) {
                faces.push(Face {
                    pass: 3,
                    pts: vec![p0, p1, p2],
                    depth: (z0 + z1 + z2) * (1.0 / 3.0),
                    fill: shell_fill,
                    stroke: shell_edge,
                });
            }
        }
    }

    // 4. Layered Painter's algorithm sort (pass ascending, then farthest -> nearest within each pass)
    //    Emit directly into a single GPU `egui::Mesh` (zero epaint AA sliver spikes + 10x faster!)
    faces.sort_by(|a, b| {
        a.pass
            .cmp(&b.pass)
            .then_with(|| b.depth.partial_cmp(&a.depth).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut mesh = egui::Mesh::default();
    let mut stroke_edges: Vec<(Pos2, Pos2, Stroke)> = Vec::new();
    for f in faces {
        let n = f.pts.len();
        if n < 3 {
            continue;
        }
        let base_idx = mesh.vertices.len() as u32;
        for &pt in &f.pts {
            mesh.vertices.push(egui::epaint::Vertex {
                pos: pt,
                uv: egui::epaint::WHITE_UV,
                color: f.fill,
            });
        }
        for i in 1..(n - 1) {
            mesh.indices.push(base_idx);
            mesh.indices.push(base_idx + i as u32);
            mesh.indices.push(base_idx + (i + 1) as u32);
        }
        if f.stroke.width > 0.0 && f.stroke.color.a() > 0 {
            for i in 0..n {
                let a = f.pts[i];
                let b = f.pts[(i + 1) % n];
                stroke_edges.push((a, b, f.stroke));
            }
        }
    }
    if !mesh.indices.is_empty() {
        p.add(Shape::mesh(mesh));
    }
    for (a, b, st) in stroke_edges {
        p.line_segment([a, b], st);
    }

    // 4b. Draw crisp 3D wireframe highlight around any Enclosure-Clashing component!
    if let (Some(enc), Some(m3d)) = (tel.enclosure, mesh3d_opt) {
        for cref in &enc.clash_refs {
            if let Some(bb) = m3d.bboxes.get(cref) {
                let corners = [
                    V3::new(bb[0], bb[1], bb[2]), V3::new(bb[3], bb[1], bb[2]),
                    V3::new(bb[3], bb[4], bb[2]), V3::new(bb[0], bb[4], bb[2]),
                    V3::new(bb[0], bb[1], bb[5]), V3::new(bb[3], bb[1], bb[5]),
                    V3::new(bb[3], bb[4], bb[5]), V3::new(bb[0], bb[4], bb[5]),
                ];
                let proj: Vec<Option<Pos2>> = corners.iter().map(|&c| basis.project(c).map(|(p, _)| p)).collect();
                let st = Stroke::new(1.8_f32, Color32::from_rgb(255, 82, 90));
                for &(a, b) in &[
                    (0,1),(1,2),(2,3),(3,0),
                    (4,5),(5,6),(6,7),(7,4),
                    (0,4),(1,5),(2,6),(3,7),
                ] {
                    if let (Some(pa), Some(pb)) = (proj[a], proj[b]) {
                        p.line_segment([pa, pb], st);
                    }
                }
            }
        }
    }

    // 4c. Spatial Review Annotation Pins in 3D space
    for (idx, ax, ay, _note, resolved) in tel.annotations {
        let base_p = board_pt(board, *ax, *ay, top_z + 0.15);
        let head_p = board_pt(board, *ax, *ay, top_z + 3.8);
        if let (Some((pb, _)), Some((ph, _))) = (basis.project(base_p), basis.project(head_p)) {
            let col = if *resolved { Color32::from_rgb(80, 210, 140) } else { Color32::from_rgb(255, 196, 56) };
            p.line_segment([pb, ph], Stroke::new(1.5_f32, col));
            p.circle_filled(ph, 8.5, Color32::from_rgb(22, 26, 34));
            p.circle_stroke(ph, 8.5, Stroke::new(1.6_f32, col));
            p.text(ph, Align2::CENTER_CENTER, format!("{idx}"), FontId::monospace(9.5), col);
        }
    }

    // 5. Paint 3D live glowing LED bloom halos on top
    glows.sort_by(|a, b| b.depth.partial_cmp(&a.depth).unwrap_or(std::cmp::Ordering::Equal));
    for g in glows {
        p.circle_filled(
            g.pos,
            g.radius * (1.7 + g.bright * 0.8),
            Color32::from_rgba_unmultiplied(g.color.r(), g.color.g(), g.color.b(), (45.0 + g.bright * 60.0) as u8),
        );
        p.circle_filled(
            g.pos,
            g.radius * (0.95 + g.bright * 0.35),
            Color32::from_rgba_unmultiplied(g.color.r(), g.color.g(), g.color.b(), (110.0 + g.bright * 105.0) as u8),
        );
        p.circle_filled(
            g.pos,
            g.radius * 0.42,
            Color32::from_rgba_unmultiplied(255, 255, 255, (150.0 + g.bright * 105.0) as u8),
        );
        if let Some(lbl) = g.label {
            p.text(
                g.pos - Vec2::new(0.0, g.radius + 7.0),
                Align2::CENTER_CENTER,
                lbl,
                FontId::monospace(9.5),
                Color32::from_rgb(230, 255, 240),
            );
        }
    }

    // 6. Paint clean 3D refdes labels
    for l in labels {
        p.text(l.pos, Align2::CENTER_CENTER, l.text, FontId::monospace(l.size), l.color);
    }

    // 7. 3D Hover & Click picking (nearest hitbox under cursor)
    let mut hovered_comp: Option<u32> = None;
    if let Some(hp) = resp.hover_pos() {
        hitboxes.sort_by(|a, b| a.depth.partial_cmp(&b.depth).unwrap_or(std::cmp::Ordering::Equal));
        for hb in &hitboxes {
            if hb.rect.contains(hp) {
                hovered_comp = Some(hb.comp_id);
                // Crisp hover outline
                p.rect_stroke(
                    hb.rect,
                    CornerRadius::same(4),
                    Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(92, 235, 190, 175)),
                    StrokeKind::Outside,
                );
                break;
            }
        }
        // Floating 3D live probe tooltip
        if let Some(cid) = hovered_comp {
            if let Some(c) = board.components.iter().find(|c| c.id == cid) {
                let tip = if tel.live_on {
                    if let Some((pid, bright, amps, volts)) = tel.comp_parts.get(&c.refdes) {
                        let ma = amps.abs() * 1000.0;
                        if *bright > 0.02 {
                            format!("⚡ {} ({pid}) · ON · {ma:.2} mA  [LIVE 3D]", c.refdes)
                        } else if ma > 0.01 {
                            format!("⚡ {} ({pid}) · {ma:.2} mA · {volts:.2} V  [LIVE 3D]", c.refdes)
                        } else {
                            format!("⚡ {} · {} ({})  [LIVE 3D]", c.refdes, c.value, c.footprint)
                        }
                    } else {
                        format!("⚡ {} · {} ({})", c.refdes, c.value, c.footprint)
                    }
                } else {
                    format!("{} · {} ({})", c.refdes, c.value, c.footprint)
                };
                let tw = (tip.len() as f32 * 6.5 + 14.0).min(rect.width() - 24.0);
                let tx = (hp.x + 14.0).min(rect.max.x - tw - 8.0);
                let ty = (hp.y - 26.0).max(rect.min.y + 8.0);
                let tr = Rect::from_min_size(Pos2::new(tx, ty), Vec2::new(tw, 22.0));
                p.rect_filled(tr, CornerRadius::same(6), Color32::from_rgba_unmultiplied(10, 22, 18, 240));
                p.rect_stroke(tr, CornerRadius::same(6), Stroke::new(1.1_f32, pal.accent), StrokeKind::Inside);
                p.text(tr.left_center() + Vec2::new(7.0, 0.0), Align2::LEFT_CENTER, tip, FontId::monospace(10.5), pal.fg);
            }
        }
    }

    let mut clicked_comp = None;
    let mut shift_clicked_comp = None;
    if resp.clicked_by(PointerButton::Primary) {
        if let Some(cid) = hovered_comp {
            if ui.input(|i| i.modifiers.shift) {
                shift_clicked_comp = Some(cid);
            } else {
                clicked_comp = Some(cid);
            }
        }
    }

    // 8. Top-right LIVE 3D badge (offset below 30px 3D camera toolbar so it never overlaps 2D Copper) + Bottom-left 3D Orbit HUD
    let mut badge_y = rect.min.y + 48.0;
    if tel.live_on {
        let dot = if tel.running { "●" } else { "◐" };
        let mesh_tag = if let Some(m) = mesh3d_opt {
            format!(" · KiCad STEP ({} tris)", m.tris.len())
        } else {
            String::new()
        };
        let btxt = format!("{dot} LIVE 3D RENODE ({}){mesh_tag}", tel.solver.to_uppercase());
        let bw = (btxt.len() as f32 * 6.3 + 16.0).min(rect.width() * 0.62);
        let br = Rect::from_min_size(Pos2::new(rect.max.x - bw - 10.0, badge_y), Vec2::new(bw, 22.0));
        p.rect_filled(br, CornerRadius::same(6), Color32::from_rgba_unmultiplied(12, 42, 30, 228));
        p.rect_stroke(br, CornerRadius::same(6), Stroke::new(1.1_f32, Color32::from_rgb(52, 225, 150)), StrokeKind::Inside);
        p.text(br.center(), Align2::CENTER_CENTER, btxt, FontId::monospace(10.0), Color32::from_rgb(130, 255, 200));
        badge_y += 28.0;
    }
    if let Some(enc) = tel.enclosure {
        let (bg, border, fg) = if enc.pass {
            (
                Color32::from_rgba_unmultiplied(12, 40, 48, 232),
                Color32::from_rgb(68, 220, 255),
                Color32::from_rgb(160, 240, 255),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(56, 16, 20, 238),
                pal.error,
                Color32::from_rgb(255, 180, 182),
            )
        };
        let ew = (enc.summary.len() as f32 * 6.2 + 16.0).min(rect.width() * 0.68);
        let er = Rect::from_min_size(Pos2::new(rect.max.x - ew - 10.0, badge_y), Vec2::new(ew, 22.0));
        p.rect_filled(er, CornerRadius::same(6), bg);
        p.rect_stroke(er, CornerRadius::same(6), Stroke::new(1.2_f32, border), StrokeKind::Inside);
        p.text(er.center(), Align2::CENTER_CENTER, &enc.summary, FontId::monospace(10.0), fg);
    }

    let side_lbl = if cam.pitch >= 0.0 { "F.Cu Top" } else { "B.Cu Bottom" };
    let hud = format!(
        "3D Interactive ({side_lbl})  |  Yaw {:.0}°  Pitch {:.0}°  Dist {:.0}mm  |  Drag: Orbit  R-Drag: Pan  Scroll: Zoom  Shift+Click: Pin",
        cam.yaw.to_degrees(),
        cam.pitch.to_degrees(),
        cam.dist
    );
    let hrect = Rect::from_min_size(
        Pos2::new(rect.min.x + 10.0, rect.max.y - 26.0),
        Vec2::new((hud.len() as f32 * 6.2).min(rect.width() - 20.0), 20.0),
    );
    p.rect_filled(hrect, CornerRadius::same(5), Color32::from_rgba_unmultiplied(14, 17, 23, 215));
    p.text(hrect.left_center() + Vec2::new(7.0, 0.0), Align2::LEFT_CENTER, hud, FontId::monospace(10.2), pal.dim);

    Input3dOutcome {
        clicked_comp,
        shift_clicked_comp,
        hovered_comp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_3d_projects_board_origin_to_center_and_formats_kicad_rotate() {
        let cam = PcbCamera3d::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let (pt, depth) = cam.project(rect, V3::ZERO).expect("origin should project");
        assert!((pt.x - 400.0).abs() < 0.5);
        assert!((pt.y - 300.0).abs() < 0.5);
        assert!(depth > 20.0);
        let (side, rot) = cam.kicad_rotate_arg();
        assert_eq!(side, "top");
        assert!(rot.contains(",0,"));
    }
}
