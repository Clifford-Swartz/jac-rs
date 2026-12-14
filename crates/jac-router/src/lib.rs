//! JAC Compiled Rust N-Layer 45° Octilinear PathFinder & Differential-Pair PCB Router.
//!
//! Coordinates use JAC world units (1 world unit = 0.05 mm; 20 units = 1.0 mm).
//! Layer IDs:
//!   0 = F.Cu   (top signal)
//!   1 = B.Cu   (bottom signal / 2-layer GND plane)
//!   2 = In1.Cu (4-layer inner GND plane)
//!   3 = In2.Cu (4-layer inner PWR plane or inner signal)

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

pub const WORLD_TO_MM: f64 = 0.05;

// ── Wire Protocol ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
pub struct RouteRequest {
    pub stackup_layers: u8, // 2 or 4
    pub board_bounds: [f64; 4], // [x0, y0, x1, y1] world units
    pub pads: Vec<PadIn>,
    pub keepouts: Vec<[f64; 4]>, // [x1, y1, x2, y2]
    pub nets: Vec<NetSpec>,
    #[serde(default)]
    pub zones: Vec<ZoneSpec>,
    #[serde(default)]
    pub diff_pairs: Vec<DiffPairSpec>,
    #[serde(default)]
    pub existing_tracks: Vec<TrackOut>,
    #[serde(default = "default_grid")]
    pub grid_w: f64,
    #[serde(default)]
    pub in2_signal: bool,
    /// Optional surgical shove mode: route ONLY these nets against `existing_tracks`.
    #[serde(default)]
    pub route_only_nets: Vec<String>,
}

fn default_grid() -> f64 {
    5.0 // 0.25 mm
}

#[derive(Debug, Clone, Deserialize)]
pub struct PadIn {
    pub comp_id: String,
    pub r#ref: String,
    pub pad_id: String,
    #[serde(default)]
    pub spin: String,
    pub net: String,
    pub wx: f64,
    pub wy: f64,
    pub hw: f64,
    pub hh: f64,
    pub thru: bool,
    pub npth: bool,
    pub cx: f64,
    pub cy: f64,
    /// SMD pad layer: 0 = F.Cu (default), 1 = B.Cu (double-sided SMT!)
    #[serde(default)]
    pub side: u8,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NetSpec {
    pub name: String,
    pub width_w: f64,
    pub clr_w: f64,
    pub via_r_w: f64,
    #[serde(default)]
    pub is_power: bool,
    #[serde(default)]
    pub is_gnd: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ZoneSpec {
    pub net: String,
    pub layer: u8, // 0=F.Cu, 1=B.Cu, 2=In1.Cu, 3=In2.Cu
}

#[derive(Debug, Clone, Deserialize)]
pub struct DiffPairSpec {
    pub name: String,
    pub pos_net: String,
    pub neg_net: String,
    #[serde(default = "default_ohm")]
    pub target_ohm: f64,
    #[serde(default)]
    pub width_w: f64,
    #[serde(default)]
    pub gap_w: f64,
    #[serde(default = "default_skew")]
    pub max_skew_mm: f64,
}

fn default_ohm() -> f64 {
    90.0
}
fn default_skew() -> f64 {
    0.5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegOut {
    pub ax: f64,
    pub ay: f64,
    pub bx: f64,
    pub by: f64,
    pub layer: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViaOut {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinRefOut {
    #[serde(rename = "compId")]
    pub comp_id: String,
    pub pin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackOut {
    pub net: String,
    pub width: f64,
    pub segs: Vec<SegOut>,
    pub vias: Vec<ViaOut>,
    pub a: PinRefOut,
    pub b: PinRefOut,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffPairReport {
    pub name: String,
    pub pos_net: String,
    pub neg_net: String,
    pub target_ohm: f64,
    pub width_mm: f64,
    pub gap_mm: f64,
    pub pos_len_mm: f64,
    pub neg_len_mm: f64,
    pub skew_mm: f64,
    pub meander_added: bool,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RouteResponse {
    pub ok: bool,
    pub engine: String,
    pub stackup_layers: u8,
    pub routed: usize,
    pub failed: Vec<String>,
    pub n_vias: usize,
    pub pathfinder_iters: usize,
    pub elapsed_ms: f64,
    pub tracks: Vec<TrackOut>,
    pub diff_pair_reports: Vec<DiffPairReport>,
}

// ── Stackup Impedance Calculator (Hammerstad-Jensen / IPC-2141) ──────────────

/// Compute single-ended and edge-coupled differential trace width/gap (mm) for a stackup.
/// JLCPCB 4-layer JLC04161H-7628: h = 0.2104 mm prepreg, er = 4.4, t = 0.035 mm.
/// JLCPCB 2-layer standard FR4:   h = 1.6 mm, er = 4.5, t = 0.035 mm.
pub fn calc_diff_pair_geometry_mm(stackup_layers: u8, target_ohm: f64) -> (f64, f64) {
    let (h, er, gap) = if stackup_layers >= 4 {
        (0.2104_f64, 4.4_f64, 0.16_f64)
    } else {
        (1.6_f64, 4.5_f64, 0.20_f64)
    };
    let t = 0.035_f64;
    // Binary search trace width w in [0.13, 1.5] mm so Zdiff(w, gap) == target_ohm
    let mut lo = 0.13_f64;
    let mut hi = 1.5_f64;
    for _ in 0..24 {
        let w = 0.5 * (lo + hi);
        let z0 = (87.0 / (er + 1.41).sqrt()) * ((5.98 * h) / (0.8 * w + t)).ln();
        let zdiff = 2.0 * z0 * (1.0 - 0.48 * (-0.96 * (gap / h)).exp());
        if zdiff > target_ohm {
            lo = w;
        } else {
            hi = w;
        }
    }
    let w = (0.5 * (lo + hi)).clamp(0.15, 0.45);
    ((w * 1000.0).round() / 1000.0, gap)
}

// ── Exact Geometry Helpers ───────────────────────────────────────────────────

#[inline]
fn seg_hits_box(ax: f64, ay: f64, bx: f64, by: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> bool {
    let dx = bx - ax;
    let dy = by - ay;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    let checks = [(-dx, ax - x1), (dx, x2 - ax), (-dy, ay - y1), (dy, y2 - ay)];
    for (p, q) in checks {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return false;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return false;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return false;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    t0 <= t1
}

#[inline]
fn pt_seg_dist(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let l2 = dx * dx + dy * dy;
    if l2 < 1e-12 {
        return (px - ax).hypot(py - ay);
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0);
    (px - (ax + t * dx)).hypot(py - (ay + t * dy))
}

#[inline]
fn orient(ax: f64, ay: f64, bx: f64, by: f64, cx: f64, cy: f64) -> f64 {
    (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
}

#[inline]
fn on_seg(ax: f64, ay: f64, bx: f64, by: f64, cx: f64, cy: f64) -> bool {
    cx >= ax.min(bx) - 1e-9
        && cx <= ax.max(bx) + 1e-9
        && cy >= ay.min(by) - 1e-9
        && cy <= ay.max(by) + 1e-9
}

#[inline]
fn segs_intersect(
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    cx: f64,
    cy: f64,
    dx: f64,
    dy: f64,
) -> bool {
    let o1 = orient(ax, ay, bx, by, cx, cy);
    let o2 = orient(ax, ay, bx, by, dx, dy);
    let o3 = orient(cx, cy, dx, dy, ax, ay);
    let o4 = orient(cx, cy, dx, dy, bx, by);
    if (o1 > 0.0) != (o2 > 0.0) && (o3 > 0.0) != (o4 > 0.0) {
        return true;
    }
    if o1.abs() < 1e-9 && on_seg(ax, ay, bx, by, cx, cy) {
        return true;
    }
    if o2.abs() < 1e-9 && on_seg(ax, ay, bx, by, dx, dy) {
        return true;
    }
    if o3.abs() < 1e-9 && on_seg(cx, cy, dx, dy, ax, ay) {
        return true;
    }
    if o4.abs() < 1e-9 && on_seg(cx, cy, dx, dy, bx, by) {
        return true;
    }
    false
}

#[inline]
fn seg_seg_dist(
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    cx: f64,
    cy: f64,
    dx: f64,
    dy: f64,
) -> f64 {
    if segs_intersect(ax, ay, bx, by, cx, cy, dx, dy) {
        return 0.0;
    }
    pt_seg_dist(ax, ay, cx, cy, dx, dy)
        .min(pt_seg_dist(bx, by, cx, cy, dx, dy))
        .min(pt_seg_dist(cx, cy, ax, ay, bx, by))
        .min(pt_seg_dist(dx, dy, ax, ay, bx, by))
}

#[inline]
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

// ── Internal Copper State ────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct CopperSeg {
    net: String,
    layer: u8,
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    hw: f64,
}

#[derive(Debug, Clone)]
struct CopperVia {
    net: String,
    x: f64,
    y: f64,
    r: f64,
}

#[derive(Debug, Clone)]
struct ViaInfo {
    x: f64,
    y: f64,
    stub_layer: u8,
}

// ── Dense Flat Grid ──────────────────────────────────────────────────────────

struct Grid {
    min_gx: i32,
    min_gy: i32,
    w: usize,
    h: usize,
    grid_w: f64,
    n_layers: usize,
    // Hard obstacles (pads, keepouts, foreign copper when strict) per layer
    blk: Vec<Vec<u8>>,
    blk_via: Vec<u8>,
    // Soft negotiated-congestion penalty per layer (used in PathFinder mode)
    soft_pen: Vec<Vec<f32>>,
    // Diff-pair attraction bonus per layer (negative cost incentive to hug partner)
    attract: Vec<Vec<f32>>,
}

impl Grid {
    fn new(bounds: [f64; 4], grid_w: f64, n_layers: usize) -> Self {
        let min_gx = ((bounds[0] - 120.0) / grid_w).floor() as i32;
        let max_gx = ((bounds[2] + 120.0) / grid_w).ceil() as i32;
        let min_gy = ((bounds[1] - 120.0) / grid_w).floor() as i32;
        let max_gy = ((bounds[3] + 120.0) / grid_w).ceil() as i32;
        let w = (max_gx - min_gx + 1).max(1) as usize;
        let h = (max_gy - min_gy + 1).max(1) as usize;
        let sz = w * h;
        Self {
            min_gx,
            min_gy,
            w,
            h,
            grid_w,
            n_layers,
            blk: (0..n_layers).map(|_| vec![0u8; sz]).collect(),
            blk_via: vec![0u8; sz],
            soft_pen: (0..n_layers).map(|_| vec![0.0f32; sz]).collect(),
            attract: (0..n_layers).map(|_| vec![0.0f32; sz]).collect(),
        }
    }

    #[inline]
    fn idx(&self, gx: i32, gy: i32) -> Option<usize> {
        let ux = gx - self.min_gx;
        let uy = gy - self.min_gy;
        if ux < 0 || uy < 0 || (ux as usize) >= self.w || (uy as usize) >= self.h {
            return None;
        }
        Some((uy as usize) * self.w + (ux as usize))
    }

    fn mark_box_layer(&mut self, lay: usize, x1: f64, y1: f64, x2: f64, y2: f64, inf: f64) {
        if lay >= self.n_layers {
            return;
        }
        let gx0 = (((x1 - inf) / self.grid_w).floor() as i32 + 1).max(self.min_gx);
        let gx1 = (((x2 + inf) / self.grid_w).ceil() as i32 - 1).min(self.min_gx + self.w as i32 - 1);
        let gy0 = (((y1 - inf) / self.grid_w).floor() as i32 + 1).max(self.min_gy);
        let gy1 = (((y2 + inf) / self.grid_w).ceil() as i32 - 1).min(self.min_gy + self.h as i32 - 1);
        if gx0 > gx1 || gy0 > gy1 {
            return;
        }
        let buf = &mut self.blk[lay];
        for gy in gy0..=gy1 {
            let row = ((gy - self.min_gy) as usize) * self.w;
            for gx in gx0..=gx1 {
                buf[row + (gx - self.min_gx) as usize] = 1;
            }
        }
    }

    fn mark_box_via(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, inf: f64) {
        let gx0 = (((x1 - inf) / self.grid_w).floor() as i32 + 1).max(self.min_gx);
        let gx1 = (((x2 + inf) / self.grid_w).ceil() as i32 - 1).min(self.min_gx + self.w as i32 - 1);
        let gy0 = (((y1 - inf) / self.grid_w).floor() as i32 + 1).max(self.min_gy);
        let gy1 = (((y2 + inf) / self.grid_w).ceil() as i32 - 1).min(self.min_gy + self.h as i32 - 1);
        if gx0 > gx1 || gy0 > gy1 {
            return;
        }
        for gy in gy0..=gy1 {
            let row = ((gy - self.min_gy) as usize) * self.w;
            for gx in gx0..=gx1 {
                self.blk_via[row + (gx - self.min_gx) as usize] = 1;
            }
        }
    }

    fn mark_seg_layer(&mut self, lay: usize, ax: f64, ay: f64, bx: f64, by: f64, seg_hw: f64, inf: f64) {
        let tot = seg_hw + inf;
        if (ax - bx).abs() < 1e-6 || (ay - by).abs() < 1e-6 {
            self.mark_box_layer(lay, ax.min(bx), ay.min(by), ax.max(bx), ay.max(by), tot);
        } else {
            let dist = (bx - ax).hypot(by - ay);
            let steps = ((dist / (self.grid_w * 0.5)).ceil() as usize).max(1);
            for k in 0..=steps {
                let t = k as f64 / steps as f64;
                let px = ax + (bx - ax) * t;
                let py = ay + (by - ay) * t;
                self.mark_box_layer(lay, px, py, px, py, tot);
            }
        }
    }

    fn mark_seg_via(&mut self, ax: f64, ay: f64, bx: f64, by: f64, seg_hw: f64, inf: f64) {
        let tot = seg_hw + inf;
        if (ax - bx).abs() < 1e-6 || (ay - by).abs() < 1e-6 {
            self.mark_box_via(ax.min(bx), ay.min(by), ax.max(bx), ay.max(by), tot);
        } else {
            let dist = (bx - ax).hypot(by - ay);
            let steps = ((dist / (self.grid_w * 0.5)).ceil() as usize).max(1);
            for k in 0..=steps {
                let t = k as f64 / steps as f64;
                let px = ax + (bx - ax) * t;
                let py = ay + (by - ay) * t;
                self.mark_box_via(px, py, px, py, tot);
            }
        }
    }

    fn add_soft_seg(&mut self, lay: usize, ax: f64, ay: f64, bx: f64, by: f64, seg_hw: f64, inf: f64, pen: f32) {
        if lay >= self.n_layers {
            return;
        }
        let tot = seg_hw + inf;
        let dist = (bx - ax).hypot(by - ay);
        let steps = ((dist / (self.grid_w * 0.5)).ceil() as usize).max(1);
        for k in 0..=steps {
            let t = k as f64 / steps as f64;
            let px = ax + (bx - ax) * t;
            let py = ay + (by - ay) * t;
            let gx0 = (((px - tot) / self.grid_w).floor() as i32 + 1).max(self.min_gx);
            let gx1 = (((px + tot) / self.grid_w).ceil() as i32 - 1).min(self.min_gx + self.w as i32 - 1);
            let gy0 = (((py - tot) / self.grid_w).floor() as i32 + 1).max(self.min_gy);
            let gy1 = (((py + tot) / self.grid_w).ceil() as i32 - 1).min(self.min_gy + self.h as i32 - 1);
            let buf = &mut self.soft_pen[lay];
            for gy in gy0..=gy1 {
                let row = ((gy - self.min_gy) as usize) * self.w;
                for gx in gx0..=gx1 {
                    buf[row + (gx - self.min_gx) as usize] += pen;
                }
            }
        }
    }

    fn add_attract_ring(&mut self, lay: usize, ax: f64, ay: f64, bx: f64, by: f64, target_pitch: f64, bonus: f32) {
        if lay >= self.n_layers {
            return;
        }
        let dist = (bx - ax).hypot(by - ay);
        let steps = ((dist / (self.grid_w * 0.5)).ceil() as usize).max(1);
        let r_outer = target_pitch + self.grid_w * 1.4;
        let r_inner = (target_pitch - self.grid_w * 1.1).max(0.0);
        for k in 0..=steps {
            let t = k as f64 / steps as f64;
            let px = ax + (bx - ax) * t;
            let py = ay + (by - ay) * t;
            let gx0 = (((px - r_outer) / self.grid_w).floor() as i32).max(self.min_gx);
            let gx1 = (((px + r_outer) / self.grid_w).ceil() as i32).min(self.min_gx + self.w as i32 - 1);
            let gy0 = (((py - r_outer) / self.grid_w).floor() as i32).max(self.min_gy);
            let gy1 = (((py + r_outer) / self.grid_w).ceil() as i32).min(self.min_gy + self.h as i32 - 1);
            let buf = &mut self.attract[lay];
            for gy in gy0..=gy1 {
                let row = ((gy - self.min_gy) as usize) * self.w;
                let wy = gy as f64 * self.grid_w;
                for gx in gx0..=gx1 {
                    let wx = gx as f64 * self.grid_w;
                    let d = (wx - px).hypot(wy - py);
                    if d >= r_inner && d <= r_outer {
                        let slot = &mut buf[row + (gx - self.min_gx) as usize];
                        if bonus > *slot {
                            *slot = bonus;
                        }
                    }
                }
            }
        }
    }
}

// ── A* Priority Queue State ──────────────────────────────────────────────────

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct State {
    gx: i32,
    gy: i32,
    lay: u8,
    dir: u8,
}

#[derive(Copy, Clone, Debug)]
struct HeapItem {
    f: f64,
    g: f64,
    st: State,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.f.to_bits() == other.f.to_bits()
    }
}
impl Eq for HeapItem {}
impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other.f.total_cmp(&self.f)
    }
}

// ── Core N-Layer 45° Octilinear A* Router ────────────────────────────────────

struct RouteOpts<'a> {
    width_w: f64,
    clr_w: f64,
    via_r_w: f64,
    grid_w: f64,
    allowed_layers: Vec<u8>,
    layer_bias: [f64; 4],
    via_cost: f64,
    prefer_layer: Option<u8>,
    soft_foreign: bool,
    history: &'a HashMap<(i32, i32, u8), f32>,
    partner_segs: Option<&'a [CopperSeg]>,
    partner_pitch_w: f64,
}

fn stub_clear(
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    layer: u8,
    half_w: f64,
    clr_w: f64,
    foreign_pads: &[&PadIn],
    keepouts: &[[f64; 4]],
    foreign_segs: &[&CopperSeg],
    foreign_vias: &[&CopperVia],
    ignore_foreign_copper: bool,
) -> bool {
    let exact_inf = half_w + clr_w.max(2.54);
    let npth_inf = half_w + clr_w.max(4.6);
    for p in foreign_pads {
        if !(p.thru || p.npth) && layer != p.side {
            continue;
        }
        let pinf = if p.npth { npth_inf } else { exact_inf };
        if seg_hits_box(
            ax,
            ay,
            bx,
            by,
            p.wx - p.hw - pinf,
            p.wy - p.hh - pinf,
            p.wx + p.hw + pinf,
            p.wy + p.hh + pinf,
        ) {
            return false;
        }
    }
    for k in keepouts {
        if seg_hits_box(ax, ay, bx, by, k[0] - half_w, k[1] - half_w, k[2] + half_w, k[3] + half_w) {
            return false;
        }
    }
    if !ignore_foreign_copper {
        for s in foreign_segs {
            if s.layer != layer {
                continue;
            }
            let inf = s.hw + exact_inf;
            if seg_hits_box(
                ax,
                ay,
                bx,
                by,
                s.ax.min(s.bx) - inf,
                s.ay.min(s.by) - inf,
                s.ax.max(s.bx) + inf,
                s.ay.max(s.by) + inf,
            ) && seg_seg_dist(ax, ay, bx, by, s.ax, s.ay, s.bx, s.by) < inf
            {
                return false;
            }
        }
        for v in foreign_vias {
            let inf = v.r + exact_inf;
            if pt_seg_dist(v.x, v.y, ax, ay, bx, by) < inf {
                return false;
            }
        }
    }
    true
}

fn astar_route_nlayer(
    pad_a: &PadIn,
    pad_b: &PadIn,
    all_pads: &[PadIn],
    foreign_pads: &[&PadIn],
    keepouts: &[[f64; 4]],
    foreign_segs: &[&CopperSeg],
    foreign_vias: &[&CopperVia],
    same_vias: &[&CopperVia],
    board_bounds: [f64; 4],
    opts: &RouteOpts,
) -> Option<(Vec<SegOut>, Vec<ViaOut>)> {
    let grid_w = opts.grid_w;
    let half_w = opts.width_w * 0.5;
    let min_clr = opts.clr_w.max(2.54);
    let inf_trk = half_w + min_clr + 0.35;
    let inf_via = opts.via_r_w + min_clr + 0.45;
    let inf_npth_trk = half_w + opts.clr_w.max(4.6) + 0.35;
    let inf_npth_via = opts.via_r_w + opts.clr_w.max(4.6) + 0.45;

    let n_layers = 4usize;
    let mut grid = Grid::new(board_bounds, grid_w, n_layers);

    // 1) Foreign pads & NPTH holes (respects double-sided F.Cu=0 / B.Cu=1 SMD pads!)
    for p in foreign_pads {
        let (x1, y1, x2, y2) = (p.wx - p.hw, p.wy - p.hh, p.wx + p.hw, p.wy + p.hh);
        let t_inf = if p.npth { inf_npth_trk } else { inf_trk };
        let v_inf = if p.npth { inf_npth_via } else { inf_via };
        if p.thru || p.npth {
            for lay in 0..n_layers {
                grid.mark_box_layer(lay, x1, y1, x2, y2, t_inf);
            }
        } else {
            grid.mark_box_layer(p.side as usize, x1, y1, x2, y2, t_inf);
        }
        grid.mark_box_via(x1, y1, x2, y2, v_inf);
    }

    // 2) Never place a via on top of any pad (no via-in-pad)
    for p in all_pads {
        let (x1, y1, x2, y2) = (p.wx - p.hw, p.wy - p.hh, p.wx + p.hw, p.wy + p.hh);
        grid.mark_box_via(x1, y1, x2, y2, opts.via_r_w + 3.0);
    }

    // 3) Keepouts block all copper layers & vias
    for k in keepouts {
        for lay in 0..n_layers {
            grid.mark_box_layer(lay, k[0], k[1], k[2], k[3], half_w + 2.0);
        }
        grid.mark_box_via(k[0], k[1], k[2], k[3], opts.via_r_w + 2.0);
    }

    // 4) Foreign tracks & vias (strict hard block OR soft PathFinder congestion penalty)
    for s in foreign_segs {
        if opts.soft_foreign {
            grid.add_soft_seg(s.layer as usize, s.ax, s.ay, s.bx, s.by, s.hw, inf_trk, 90.0);
        } else {
            grid.mark_seg_layer(s.layer as usize, s.ax, s.ay, s.bx, s.by, s.hw, inf_trk);
        }
        grid.mark_seg_via(s.ax, s.ay, s.bx, s.by, s.hw, inf_via);
    }
    for v in foreign_vias {
        for lay in 0..n_layers {
            grid.mark_box_layer(lay, v.x, v.y, v.x, v.y, v.r + inf_trk);
        }
        grid.mark_box_via(v.x, v.y, v.x, v.y, v.r + inf_via);
    }
    for v in same_vias {
        grid.mark_box_via(v.x, v.y, v.x, v.y, v.r + opts.via_r_w + 6.0);
    }

    // 5) PathFinder history penalties
    if !opts.history.is_empty() {
        for (&(gx, gy, lay), &hpen) in opts.history {
            if (lay as usize) < n_layers {
                if let Some(i) = grid.idx(gx, gy) {
                    grid.soft_pen[lay as usize][i] += hpen;
                }
            }
        }
    }

    // 6) Differential-pair partner coupling attraction OR 3W parallel bus-hugging river bundles
    if let Some(psegs) = opts.partner_segs {
        for s in psegs {
            grid.add_attract_ring(
                s.layer as usize,
                s.ax,
                s.ay,
                s.bx,
                s.by,
                opts.partner_pitch_w,
                0.32,
            );
        }
    } else if !opts.soft_foreign && foreign_segs.len() <= 240 {
        for s in foreign_segs {
            let hug_pitch = s.hw + half_w + min_clr + 3.0;
            grid.add_attract_ring(s.layer as usize, s.ax, s.ay, s.bx, s.by, hug_pitch, 0.14);
        }
    }

    let find_escapes = |pad: &PadIn| -> Vec<(i32, i32, u8, Vec<[f64; 2]>, Option<ViaInfo>)> {
        let (wx, wy) = (pad.wx, pad.wy);
        let pad_layers: Vec<u8> = if let Some(pl) = opts.prefer_layer {
            if pad.thru || pad.side == pl {
                vec![pl]
            } else {
                vec![pad.side]
            }
        } else if pad.thru {
            opts.allowed_layers.clone()
        } else {
            vec![pad.side]
        };

        let dx0 = wx - pad.cx;
        let dy0 = wy - pad.cy;
        let dirs: [(i32, i32); 4] = if dy0.abs() >= dx0.abs() {
            [
                (0, if dy0 <= 0.0 { -1 } else { 1 }),
                (if dx0 < 0.0 { -1 } else { 1 }, 0),
                (0, if dy0 <= 0.0 { 1 } else { -1 }),
                (if dx0 < 0.0 { 1 } else { -1 }, 0),
            ]
        } else {
            [
                (if dx0 <= 0.0 { -1 } else { 1 }, 0),
                (0, if dy0 < 0.0 { -1 } else { 1 }),
                (if dx0 <= 0.0 { 1 } else { -1 }, 0),
                (0, if dy0 < 0.0 { 1 } else { -1 }),
            ]
        };

        let max_steps = ((140.0 / grid_w).round() as i32).clamp(16, 48);
        let mut cands = Vec::new();
        for &lay in &pad_layers {
            let gx0 = (wx / grid_w).round() as i32;
            let gy0 = (wy / grid_w).round() as i32;
            if let Some(i0) = grid.idx(gx0, gy0) {
                if grid.blk[lay as usize][i0] == 0
                    && stub_clear(
                        wx,
                        wy,
                        gx0 as f64 * grid_w,
                        gy0 as f64 * grid_w,
                        lay,
                        half_w,
                        opts.clr_w,
                        foreign_pads,
                        keepouts,
                        foreign_segs,
                        foreign_vias,
                        opts.soft_foreign,
                    )
                {
                    cands.push((gx0, gy0, lay, vec![[wx, wy], [gx0 as f64 * grid_w, gy0 as f64 * grid_w]], None));
                }
            }
            for (ddx, ddy) in dirs {
                let mut found_same = false;
                let mut found_dog = false;
                for step in 1..=max_steps {
                    let ex = wx + ddx as f64 * step as f64 * grid_w;
                    let ey = wy + ddy as f64 * step as f64 * grid_w;
                    if !stub_clear(
                        wx,
                        wy,
                        ex,
                        ey,
                        lay,
                        half_w,
                        opts.clr_w,
                        foreign_pads,
                        keepouts,
                        foreign_segs,
                        foreign_vias,
                        opts.soft_foreign,
                    ) {
                        break;
                    }
                    let gx = (ex / grid_w).round() as i32;
                    let gy = (ey / grid_w).round() as i32;
                    let tx = gx as f64 * grid_w;
                    let ty = gy as f64 * grid_w;
                    let Some(ig) = grid.idx(gx, gy) else { continue };
                    let tail_ok = stub_clear(
                        ex,
                        ey,
                        tx,
                        ty,
                        lay,
                        half_w,
                        opts.clr_w,
                        foreign_pads,
                        keepouts,
                        foreign_segs,
                        foreign_vias,
                        opts.soft_foreign,
                    );
                    if !found_same && grid.blk[lay as usize][ig] == 0 && tail_ok {
                        let mut pts = vec![[wx, wy]];
                        if (ex - wx).abs() > 1e-4 || (ey - wy).abs() > 1e-4 {
                            pts.push([ex, ey]);
                        }
                        if (tx - ex).abs() > 1e-4 || (ty - ey).abs() > 1e-4 {
                            pts.push([tx, ty]);
                        }
                        cands.push((gx, gy, lay, pts, None));
                        found_same = true;
                    }
                    if !pad.thru && !found_dog && grid.blk_via[ig] == 0 && tail_ok {
                        for &alt_lay in &opts.allowed_layers {
                            if alt_lay == lay || grid.blk[alt_lay as usize][ig] != 0 {
                                continue;
                            }
                            let mut pts = vec![[wx, wy]];
                            if (ex - wx).abs() > 1e-4 || (ey - wy).abs() > 1e-4 {
                                pts.push([ex, ey]);
                            }
                            if (tx - ex).abs() > 1e-4 || (ty - ey).abs() > 1e-4 {
                                pts.push([tx, ty]);
                            }
                            cands.push((
                                gx,
                                gy,
                                alt_lay,
                                pts,
                                Some(ViaInfo {
                                    x: round3(tx),
                                    y: round3(ty),
                                    stub_layer: lay,
                                }),
                            ));
                            found_dog = true;
                        }
                    }
                    if found_same && found_dog {
                        break;
                    }
                }
            }
        }
        cands
    };

    let esc_a = find_escapes(pad_a);
    let esc_b = find_escapes(pad_b);
    if esc_a.is_empty() || esc_b.is_empty() {
        return None;
    }

    let mut goal_map: HashMap<(i32, i32, u8), (Vec<[f64; 2]>, Option<ViaInfo>, f64)> = HashMap::new();
    let mut goal_coords: Vec<(i32, i32)> = Vec::new();
    for (gx, gy, lay, pts, vinfo) in esc_b {
        let mut blen: f64 = pts
            .windows(2)
            .map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]))
            .sum();
        if vinfo.is_some() {
            blen += opts.via_cost;
        }
        let key = (gx, gy, lay);
        let replace = goal_map.get(&key).map_or(true, |old| blen < old.2);
        if replace {
            goal_map.insert(key, (pts, vinfo, blen));
        }
        goal_coords.push((gx, gy));
    }

    let h_mul = if opts.partner_segs.is_some() {
        0.68
    } else if !opts.soft_foreign && !foreign_segs.is_empty() {
        0.85
    } else {
        1.0
    };
    let h_score = |gx: i32, gy: i32| -> f64 {
        let mut best = f64::INFINITY;
        for &(tx, ty) in &goal_coords {
            let dx = (gx - tx).abs() as f64;
            let dy = (gy - ty).abs() as f64;
            let d = dx.max(dy) + 0.41421356 * dx.min(dy);
            if d < best {
                best = d;
            }
        }
        best * grid_w * h_mul
    };

    const GOAL_STATE: State = State {
        gx: i32::MIN,
        gy: i32::MIN,
        lay: 255,
        dir: 255,
    };

    let mut open = BinaryHeap::new();
    let mut came_from: HashMap<State, State> = HashMap::new();
    let mut start_stub: HashMap<State, (Vec<[f64; 2]>, Option<ViaInfo>)> = HashMap::new();
    let mut g_score: HashMap<State, f64> = HashMap::new();
    let mut visited: HashSet<State> = HashSet::new();

    for (gx, gy, lay, pts, vinfo) in esc_a {
        let st = State { gx, gy, lay, dir: 0 };
        let mut stub_len: f64 = pts
            .windows(2)
            .map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]))
            .sum();
        if vinfo.is_some() {
            stub_len += opts.via_cost;
        }
        if g_score.get(&st).map_or(true, |&old| stub_len < old) {
            g_score.insert(st, stub_len);
            start_stub.insert(st, (pts, vinfo));
            open.push(HeapItem {
                f: stub_len + h_score(gx, gy),
                g: stub_len,
                st,
            });
        }
    }

    const MOVES: [(i32, i32, u8, f64); 8] = [
        (1, 0, 1, 1.0),
        (-1, 0, 1, 1.0),
        (0, 1, 2, 1.0),
        (0, -1, 2, 1.0),
        (1, 1, 3, 1.41421356),
        (-1, -1, 3, 1.41421356),
        (1, -1, 4, 1.41421356),
        (-1, 1, 4, 1.41421356),
    ];
    let turn_cost = 6.0;
    let max_iter: usize = if grid_w <= 3.0 { 160_000 } else { 85_000 };
    let mut iters = 0usize;
    let mut goal_state: Option<State> = None;

    while let Some(HeapItem { g, st: cur, .. }) = open.pop() {
        iters += 1;
        if iters > max_iter {
            break;
        }
        if cur == GOAL_STATE {
            goal_state = came_from.get(&GOAL_STATE).copied();
            break;
        }
        if !visited.insert(cur) {
            continue;
        }
        // True-cost goal transition: charges full b_stub_len + b_via VIA_COST so A* NEVER takes bogus vias!
        if let Some((_, _, b_cost)) = goal_map.get(&(cur.gx, cur.gy, cur.lay)) {
            let ng = g + *b_cost;
            if g_score.get(&GOAL_STATE).map_or(true, |&old| ng < old) {
                g_score.insert(GOAL_STATE, ng);
                came_from.insert(GOAL_STATE, cur);
                open.push(HeapItem { f: ng, g: ng, st: GOAL_STATE });
            }
        }

        let lay_u = cur.lay as usize;
        let lmul_base = opts.layer_bias[lay_u];

        for &(ddx, ddy, ndir, lmul) in &MOVES {
            let ngx = cur.gx + ddx;
            let ngy = cur.gy + ddy;
            let Some(ni) = grid.idx(ngx, ngy) else { continue };
            if grid.blk[lay_u][ni] != 0 {
                continue;
            }
            if ddx != 0 && ddy != 0 {
                let c1 = grid.idx(cur.gx + ddx, cur.gy).map_or(true, |i| grid.blk[lay_u][i] != 0);
                let c2 = grid.idx(cur.gx, cur.gy + ddy).map_or(true, |i| grid.blk[lay_u][i] != 0);
                if c1 || c2 {
                    continue;
                }
            }
            let tpen = if cur.dir != 0 && cur.dir != ndir { turn_cost } else { 0.0 };
            let soft = grid.soft_pen[lay_u][ni] as f64;
            let attract_mul = (1.0 - grid.attract[lay_u][ni] as f64).max(0.68);
            let ng = g + grid_w * lmul * lmul_base * attract_mul + tpen + soft;
            let nst = State {
                gx: ngx,
                gy: ngy,
                lay: cur.lay,
                dir: ndir,
            };
            if g_score.get(&nst).map_or(true, |&old| ng < old) {
                g_score.insert(nst, ng);
                came_from.insert(nst, cur);
                open.push(HeapItem {
                    f: ng + h_score(ngx, ngy),
                    g: ng,
                    st: nst,
                });
            }
        }

        // Layer switch via across any allowed copper layer
        if let Some(ci) = grid.idx(cur.gx, cur.gy) {
            if grid.blk_via[ci] == 0 {
                for &nlay in &opts.allowed_layers {
                    if nlay == cur.lay {
                        continue;
                    }
                    if grid.blk[nlay as usize][ci] != 0 {
                        continue;
                    }
                    let soft = grid.soft_pen[nlay as usize][ci] as f64;
                    let ng = g + opts.via_cost + soft;
                    let nst = State {
                        gx: cur.gx,
                        gy: cur.gy,
                        lay: nlay,
                        dir: 0,
                    };
                    if g_score.get(&nst).map_or(true, |&old| ng < old) {
                        g_score.insert(nst, ng);
                        came_from.insert(nst, cur);
                        open.push(HeapItem {
                            f: ng + h_score(cur.gx, cur.gy),
                            g: ng,
                            st: nst,
                        });
                    }
                }
            }
        }
    }

    let gs = goal_state?;
    let mut chain = Vec::new();
    let mut st = gs;
    while let Some(&prev) = came_from.get(&st) {
        chain.push(st);
        st = prev;
    }
    chain.push(st);
    chain.reverse();

    let (a_pts, a_via) = start_stub.remove(&chain[0])?;
    let (mut b_pts, b_via, _) = goal_map.remove(&(gs.gx, gs.gy, gs.lay))?;
    b_pts.reverse();

    let mut segs = Vec::new();
    let mut vias = Vec::new();

    let add_poly = |pts: &[[f64; 2]], layer: u8, segs: &mut Vec<SegOut>| {
        if pts.len() < 2 {
            return;
        }
        let mut cleaned: Vec<[f64; 2]> = vec![pts[0]];
        for &p in &pts[1..] {
            let last = *cleaned.last().unwrap();
            if (p[0] - last[0]).hypot(p[1] - last[1]) < 1e-4 {
                continue;
            }
            if cleaned.len() >= 2 {
                let p0 = cleaned[cleaned.len() - 2];
                let p1 = cleaned[cleaned.len() - 1];
                let (v1x, v1y) = (p1[0] - p0[0], p1[1] - p0[1]);
                let (v2x, v2y) = (p[0] - p1[0], p[1] - p1[1]);
                let l1 = v1x.hypot(v1y);
                let l2 = v2x.hypot(v2y);
                if l1 > 1e-4
                    && l2 > 1e-4
                    && (v1x * v2y - v1y * v2x).abs() < 1e-3 * l1 * l2
                    && (v1x * v2x + v1y * v2y) > 0.0
                {
                    *cleaned.last_mut().unwrap() = p;
                    continue;
                }
            }
            cleaned.push(p);
        }
        // Collision-checked 45° corner chamfering
        if cleaned.len() >= 3 {
            let mut ch = vec![cleaned[0]];
            for i in 1..(cleaned.len() - 1) {
                let p_prev = *ch.last().unwrap();
                let p_cur = cleaned[i];
                let p_next = cleaned[i + 1];
                let (v1x, v1y) = (p_prev[0] - p_cur[0], p_prev[1] - p_cur[1]);
                let (v2x, v2y) = (p_next[0] - p_cur[0], p_next[1] - p_cur[1]);
                let l1 = v1x.hypot(v1y);
                let l2 = v2x.hypot(v2y);
                if l1 > 6.0 && l2 > 6.0 && ((v1x * v2x + v1y * v2y) / (l1 * l2)).abs() < 0.2 {
                    let d = (l1 * 0.42).min(l2 * 0.42).min(22.0);
                    let b1 = [p_cur[0] + (v1x / l1) * d, p_cur[1] + (v1y / l1) * d];
                    let b2 = [p_cur[0] + (v2x / l2) * d, p_cur[1] + (v2y / l2) * d];
                    if stub_clear(
                        b1[0],
                        b1[1],
                        b2[0],
                        b2[1],
                        layer,
                        half_w,
                        opts.clr_w,
                        foreign_pads,
                        keepouts,
                        foreign_segs,
                        foreign_vias,
                        opts.soft_foreign,
                    ) {
                        ch.push(b1);
                        ch.push(b2);
                        continue;
                    }
                }
                ch.push(p_cur);
            }
            ch.push(*cleaned.last().unwrap());
            cleaned = ch;
        }
        for w in cleaned.windows(2) {
            if (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]) < 0.05 {
                continue;
            }
            segs.push(SegOut {
                ax: round3(w[0][0]),
                ay: round3(w[0][1]),
                bx: round3(w[1][0]),
                by: round3(w[1][1]),
                layer,
            });
        }
    };

    let push_via_dedup = |vias: &mut Vec<ViaOut>, vx: f64, vy: f64| {
        if !vias.iter().any(|v| (v.x - vx).hypot(v.y - vy) < 1.0) {
            vias.push(ViaOut { x: vx, y: vy });
        }
    };

    let mut cur_lay = chain[0].lay;
    let mut cur_pts = if let Some(av) = a_via {
        add_poly(&a_pts, av.stub_layer, &mut segs);
        if cur_lay != av.stub_layer {
            push_via_dedup(&mut vias, av.x, av.y);
        }
        vec![[av.x, av.y]]
    } else {
        a_pts
    };

    for st in &chain[1..] {
        let px = st.gx as f64 * grid_w;
        let py = st.gy as f64 * grid_w;
        if st.lay != cur_lay {
            cur_pts.push([px, py]);
            add_poly(&cur_pts, cur_lay, &mut segs);
            push_via_dedup(&mut vias, round3(px), round3(py));
            cur_lay = st.lay;
            cur_pts = vec![[px, py]];
        } else {
            cur_pts.push([px, py]);
        }
    }

    if let Some(bv) = b_via {
        cur_pts.push([bv.x, bv.y]);
        add_poly(&cur_pts, cur_lay, &mut segs);
        if cur_lay != bv.stub_layer {
            push_via_dedup(&mut vias, bv.x, bv.y);
        }
        add_poly(&b_pts, bv.stub_layer, &mut segs);
    } else {
        if b_pts.len() > 1 {
            cur_pts.extend_from_slice(&b_pts[1..]);
        }
        add_poly(&cur_pts, cur_lay, &mut segs);
    }

    // Eliminate any dangling 1-layer-only vias (e.g. start==goal bounce F.Cu->B.Cu->F.Cu with zero B.Cu segment)
    vias.retain(|v| {
        let mut layers_touching = 0u8;
        for s in &segs {
            if (s.ax - v.x).hypot(s.ay - v.y) < 0.2 || (s.bx - v.x).hypot(s.by - v.y) < 0.2 {
                layers_touching |= 1u8 << (s.layer.min(7));
            }
        }
        layers_touching.count_ones() >= 2
    });

    Some((segs, vias))
}

// ── Plane Stitching (GND -> B.Cu/In1.Cu, PWR -> In2.Cu) ─────────────────────

fn stitch_pad_to_plane(
    pad: &PadIn,
    net_name: &str,
    width_w: f64,
    clr_w: f64,
    via_r_w: f64,
    all_pads: &[PadIn],
    foreign_pads: &[&PadIn],
    keepouts: &[[f64; 4]],
    foreign_segs: &[&CopperSeg],
    foreign_vias: &[&CopperVia],
    same_vias: &[&CopperVia],
    board_bounds: [f64; 4],
) -> Option<(Vec<SegOut>, Vec<ViaOut>)> {
    let (wx, wy) = (pad.wx, pad.wy);
    let half_w = width_w * 0.5;
    let min_clr = clr_w.max(2.54);
    let exact_inf = half_w + min_clr + 0.35;
    let npth_inf = half_w + clr_w.max(4.6) + 0.45;
    let via_inf = via_r_w + min_clr + 0.65;
    let via_npth_inf = via_r_w + clr_w.max(4.6) + 0.85;
    let [bx0, by0, bx1, by1] = board_bounds;
    let edge_pad = via_r_w + 10.0;

    let via_clear = |vx: f64, vy: f64| -> bool {
        if vx < bx0 + edge_pad || vx > bx1 - edge_pad || vy < by0 + edge_pad || vy > by1 - edge_pad {
            return false;
        }
        for k in keepouts {
            if vx >= k[0] - via_r_w - 3.0
                && vx <= k[2] + via_r_w + 3.0
                && vy >= k[1] - via_r_w - 3.0
                && vy <= k[3] + via_r_w + 3.0
            {
                return false;
            }
        }
        for p in all_pads {
            let extra = if p.thru || p.npth {
                via_npth_inf + 4.0
            } else if p.net != net_name {
                via_inf
            } else {
                via_r_w + 3.5
            };
            if vx >= p.wx - p.hw - extra
                && vx <= p.wx + p.hw + extra
                && vy >= p.wy - p.hh - extra
                && vy <= p.wy + p.hh + extra
            {
                return false;
            }
        }
        for s in foreign_segs {
            if pt_seg_dist(vx, vy, s.ax, s.ay, s.bx, s.by) < s.hw + via_inf {
                return false;
            }
        }
        for v in foreign_vias {
            if (vx - v.x).hypot(vy - v.y) < v.r + via_inf {
                return false;
            }
        }
        for v in same_vias {
            if (vx - v.x).hypot(vy - v.y) < v.r + via_r_w + 6.0 {
                return false;
            }
        }
        true
    };

    let stub_ok = |vx: f64, vy: f64| -> bool {
        let slay = pad.side;
        for p in foreign_pads {
            if !(p.thru || p.npth) && p.side != slay {
                continue;
            }
            let pinf = if p.npth { npth_inf } else { exact_inf };
            if seg_hits_box(
                wx,
                wy,
                vx,
                vy,
                p.wx - p.hw - pinf,
                p.wy - p.hh - pinf,
                p.wx + p.hw + pinf,
                p.wy + p.hh + pinf,
            ) {
                return false;
            }
        }
        for k in keepouts {
            if seg_hits_box(wx, wy, vx, vy, k[0] - half_w - 2.0, k[1] - half_w - 2.0, k[2] + half_w + 2.0, k[3] + half_w + 2.0) {
                return false;
            }
        }
        for s in foreign_segs {
            if s.layer != slay {
                continue;
            }
            if seg_seg_dist(wx, wy, vx, vy, s.ax, s.ay, s.bx, s.by) < s.hw + exact_inf {
                return false;
            }
        }
        for v in foreign_vias {
            if pt_seg_dist(v.x, v.y, wx, wy, vx, vy) < v.r + exact_inf {
                return false;
            }
        }
        true
    };

    let base_ang = (wy - pad.cy).atan2(wx - pad.cx);
    let ang_offsets: [f64; 12] = [0.0, 25.0, -25.0, 45.0, -45.0, 90.0, -90.0, 135.0, -135.0, 160.0, -160.0, 180.0];
    let radii: [f64; 7] = [18.0, 23.0, 29.0, 36.0, 44.0, 54.0, 68.0];
    for &r in &radii {
        for &deg in &ang_offsets {
            let a = base_ang + deg.to_radians();
            let vx = ((wx + r * a.cos()) / 2.5).round() * 2.5;
            let vy = ((wy + r * a.sin()) / 2.5).round() * 2.5;
            if via_clear(vx, vy) && stub_ok(vx, vy) {
                return Some((
                    vec![SegOut {
                        ax: round3(wx),
                        ay: round3(wy),
                        bx: round3(vx),
                        by: round3(vy),
                        layer: pad.side,
                    }],
                    vec![ViaOut {
                        x: round3(vx),
                        y: round3(vy),
                    }],
                ));
            }
        }
    }
    None
}

// ── Differential Pair Trombone Length Matching ──────────────────────────────

fn track_len_mm(tracks: &[TrackOut], net: &str) -> f64 {
    let mut tot = 0.0;
    for t in tracks {
        if t.net == net {
            for s in &t.segs {
                tot += (s.bx - s.ax).hypot(s.by - s.ay) * WORLD_TO_MM;
            }
        }
    }
    tot
}

/// Insert a DRC-checked 45° trombone bump into the longest clear straight segment of `short_net`.
fn try_add_meander(
    tracks: &mut [TrackOut],
    short_net: &str,
    delta_mm: f64,
    clr_w: f64,
    all_pads: &[PadIn],
    keepouts: &[[f64; 4]],
) -> bool {
    let delta_w = delta_mm / WORLD_TO_MM;
    if delta_w < 2.0 {
        return false;
    }
    // Collect foreign copper for exact DRC verification
    let f_pads: Vec<&PadIn> = all_pads.iter().filter(|p| p.net != short_net).collect();
    let mut f_segs_owned: Vec<CopperSeg> = Vec::new();
    let mut f_vias_owned: Vec<CopperVia> = Vec::new();
    for t in tracks.iter() {
        if t.net == short_net {
            continue;
        }
        for s in &t.segs {
            f_segs_owned.push(CopperSeg {
                net: t.net.clone(),
                layer: s.layer,
                ax: s.ax,
                ay: s.ay,
                bx: s.bx,
                by: s.by,
                hw: t.width * 0.5,
            });
        }
        for v in &t.vias {
            f_vias_owned.push(CopperVia {
                net: t.net.clone(),
                x: v.x,
                y: v.y,
                r: 6.0,
            });
        }
    }
    let f_segs: Vec<&CopperSeg> = f_segs_owned.iter().collect();
    let f_vias: Vec<&CopperVia> = f_vias_owned.iter().collect();

    // Find best candidate straight segment on short_net
    let mut best: Option<(usize, usize, f64)> = None;
    for (ti, t) in tracks.iter().enumerate() {
        if t.net != short_net {
            continue;
        }
        for (si, s) in t.segs.iter().enumerate() {
            let l = (s.bx - s.ax).hypot(s.by - s.ay);
            if l >= 24.0 && best.map_or(true, |(_, _, bl)| l > bl) {
                best = Some((ti, si, l));
            }
        }
    }
    let Some((ti, si, seg_len)) = best else {
        return false;
    };

    let s = tracks[ti].segs[si].clone();
    let half_w = tracks[ti].width * 0.5;
    let ux = (s.bx - s.ax) / seg_len;
    let uy = (s.by - s.ay) / seg_len;
    let (nx, ny) = (-uy, ux);

    // Extra path length of a 45° trapezoidal bump of height `amp` is: 2 * amp * (sqrt(2) - 1) ≈ 0.8284 * amp
    let target_amp = (delta_w / 0.828427).clamp(4.0, (seg_len * 0.35).min(30.0));
    for &side in &[1.0_f64, -1.0_f64] {
        for &scale in &[1.0_f64, 0.75, 0.5] {
            let amp = target_amp * scale;
            let flat = (seg_len - 2.0 * amp - 8.0).clamp(4.0, seg_len * 0.45);
            let span = 2.0 * amp + flat;
            if span >= seg_len - 4.0 {
                continue;
            }
            let lead = (seg_len - span) * 0.5;
            let p0 = [s.ax, s.ay];
            let p1 = [s.ax + ux * lead, s.ay + uy * lead];
            let p2 = [p1[0] + ux * amp + nx * side * amp, p1[1] + uy * amp + ny * side * amp];
            let p3 = [p2[0] + ux * flat, p2[1] + uy * flat];
            let p4 = [p3[0] + ux * amp - nx * side * amp, p3[1] + uy * amp - ny * side * amp];
            let p5 = [s.bx, s.by];
            let poly = [p0, p1, p2, p3, p4, p5];
            let ok = poly.windows(2).all(|w| {
                stub_clear(
                    w[0][0],
                    w[0][1],
                    w[1][0],
                    w[1][1],
                    s.layer,
                    half_w,
                    clr_w,
                    &f_pads,
                    keepouts,
                    &f_segs,
                    &f_vias,
                    false,
                )
            });
            if ok {
                let mut repl = Vec::new();
                for w in poly.windows(2) {
                    if (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]) >= 0.05 {
                        repl.push(SegOut {
                            ax: round3(w[0][0]),
                            ay: round3(w[0][1]),
                            bx: round3(w[1][0]),
                            by: round3(w[1][1]),
                            layer: s.layer,
                        });
                    }
                }
                tracks[ti].segs.splice(si..=si, repl);
                return true;
            }
        }
    }
    false
}

// ── Pad Island Merging & Prim MST ────────────────────────────────────────────

fn merge_pad_islands(pads: &[PadIn]) -> Vec<PadIn> {
    // Exact match to pcb_tools._merge_net_pad_islands: merge physically overlapping/touching
    // same-component pads (e.g. USB-C A4/B9, ESP32 EPAD 41 + its 12 thru-hole thermal vias),
    // preserving larger pad center and propagating `thru |= p.thru`.
    let mut islands: Vec<PadIn> = Vec::new();
    for p in pads {
        let mut merged = false;
        for isl in &mut islands {
            if p.comp_id == isl.comp_id {
                if (isl.wx - p.wx).abs() <= isl.hw + p.hw + 0.5
                    && (isl.wy - p.wy).abs() <= isl.hh + p.hh + 0.5
                {
                    if p.hw * p.hh > isl.hw * isl.hh {
                        isl.wx = p.wx;
                        isl.wy = p.wy;
                        isl.hw = p.hw;
                        isl.hh = p.hh;
                    }
                    isl.thru = isl.thru || p.thru;
                    merged = true;
                    break;
                }
            }
        }
        if !merged {
            islands.push(p.clone());
        }
    }
    islands
}

fn prim_mst(isls: &[PadIn]) -> Vec<(usize, usize)> {
    let n = isls.len();
    if n < 2 {
        return Vec::new();
    }
    let mut in_tree = vec![false; n];
    in_tree[0] = true;
    let mut edges = Vec::with_capacity(n - 1);
    for _ in 0..(n - 1) {
        let mut best: Option<(f64, usize, usize)> = None;
        for i in 0..n {
            if !in_tree[i] {
                continue;
            }
            for j in 0..n {
                if in_tree[j] {
                    continue;
                }
                let d = (isls[i].wx - isls[j].wx).hypot(isls[i].wy - isls[j].wy);
                if best.map_or(true, |(bd, _, _)| d < bd) {
                    best = Some((d, i, j));
                }
            }
        }
        if let Some((_, u, v)) = best {
            in_tree[v] = true;
            edges.push((u, v));
        } else {
            break;
        }
    }
    edges
}

// ── Top-Level Board Router (N-Layer + PathFinder + Diff Pairs) ──────────────

pub fn route_board(req: &RouteRequest) -> RouteResponse {
    let t0 = std::time::Instant::now();
    let n_layers = if req.stackup_layers >= 4 { 4u8 } else { 2u8 };

    // Map net -> pads
    let mut pads_by_net: HashMap<String, Vec<PadIn>> = HashMap::new();
    for p in &req.pads {
        if !p.net.is_empty() {
            pads_by_net.entry(p.net.clone()).or_default().push(p.clone());
        }
    }
    let mut islands_by_net: HashMap<String, Vec<PadIn>> = HashMap::new();
    for (nn, plist) in &pads_by_net {
        let isls = merge_pad_islands(plist);
        if isls.len() >= 2 {
            islands_by_net.insert(nn.clone(), isls);
        }
    }

    // Zone map: net_upper -> plane layer
    let mut plane_for_net: HashMap<String, u8> = HashMap::new();
    for z in &req.zones {
        if z.layer != 0 {
            plane_for_net.entry(z.net.to_uppercase()).or_insert(z.layer);
        }
    }

    // Diff-pair lookup
    let mut dp_pos_to_spec: HashMap<String, &DiffPairSpec> = HashMap::new();
    let mut dp_neg_to_spec: HashMap<String, &DiffPairSpec> = HashMap::new();
    for dp in &req.diff_pairs {
        dp_pos_to_spec.insert(dp.pos_net.clone(), dp);
        dp_neg_to_spec.insert(dp.neg_net.clone(), dp);
    }

    let net_map: HashMap<String, &NetSpec> = req.nets.iter().map(|n| (n.name.clone(), n)).collect();

    // Priority ordering: diff pairs first -> short fine-pitch nets -> signals -> power -> plane-poured nets
    let mut ordered: Vec<String> = islands_by_net.keys().cloned().collect();
    ordered.sort_by(|a, b| {
        let prio = |name: &String| -> (u8, usize, i64, String) {
            let n_isl = islands_by_net.get(name).map_or(0, |v| v.len());
            let spec = net_map.get(name);
            let is_gnd = spec.map_or(false, |s| s.is_gnd)
                || matches!(name.to_uppercase().as_str(), "GND" | "AGND" | "DGND" | "PGND" | "VSS");
            let has_plane = plane_for_net.contains_key(&name.to_uppercase());
            let is_pwr = spec.map_or(false, |s| s.is_power);
            let tier = if dp_pos_to_spec.contains_key(name) {
                0
            } else if dp_neg_to_spec.contains_key(name) {
                1
            } else if is_gnd && has_plane {
                5
            } else if is_pwr && has_plane {
                4
            } else if is_pwr && n_isl <= 4 {
                2
            } else if is_pwr {
                3
            } else {
                2
            };
            let isls = &islands_by_net[name];
            let span = if isls.len() >= 2 {
                let mut mx = 0.0_f64;
                for i in 0..isls.len() {
                    for j in (i + 1)..isls.len() {
                        mx = mx.max((isls[i].wx - isls[j].wx).hypot(isls[i].wy - isls[j].wy));
                    }
                }
                (mx * 10.0) as i64
            } else {
                0
            };
            (tier, n_isl, span, name.clone())
        };
        prio(a).cmp(&prio(b))
    });

    // Ensure every diff-pair's N net immediately follows its P net
    let mut final_order = Vec::with_capacity(ordered.len());
    let mut emitted = HashSet::new();
    for nn in &ordered {
        if emitted.contains(nn) {
            continue;
        }
        final_order.push(nn.clone());
        emitted.insert(nn.clone());
        if let Some(dp) = dp_pos_to_spec.get(nn) {
            if islands_by_net.contains_key(&dp.neg_net) && !emitted.contains(&dp.neg_net) {
                final_order.push(dp.neg_net.clone());
                emitted.insert(dp.neg_net.clone());
            }
        }
    }

    if !req.route_only_nets.is_empty() {
        let only: HashSet<String> = req.route_only_nets.iter().map(|s| s.to_uppercase()).collect();
        final_order.retain(|nn| only.contains(&nn.to_uppercase()));
    }

    let sig_layers: Vec<u8> = if n_layers >= 4 {
        if req.in2_signal {
            vec![0, 1, 3]
        } else {
            vec![0, 1]
        }
    } else {
        vec![0, 1]
    };

    let run_pass = |net_order: &[String], history: &HashMap<(i32, i32, u8), f32>| -> (Vec<TrackOut>, Vec<String>, HashSet<String>, usize) {
        let mut tracks: Vec<TrackOut> = req.existing_tracks.clone();
        let mut r_segs: Vec<CopperSeg> = Vec::new();
        let mut r_vias: Vec<CopperVia> = Vec::new();
        for t in &tracks {
            for s in &t.segs {
                r_segs.push(CopperSeg {
                    net: t.net.clone(),
                    layer: s.layer,
                    ax: s.ax,
                    ay: s.ay,
                    bx: s.bx,
                    by: s.by,
                    hw: t.width * 0.5,
                });
            }
            for v in &t.vias {
                r_vias.push(CopperVia {
                    net: t.net.clone(),
                    x: v.x,
                    y: v.y,
                    r: 6.0,
                });
            }
        }
        let mut fails: Vec<String> = Vec::new();
        let mut failed_nets: HashSet<String> = HashSet::new();

        for net_name in net_order {
            let Some(isls) = islands_by_net.get(net_name) else { continue };
            let spec = net_map.get(net_name);
            let mut width_w = spec.map_or(5.0, |s| s.width_w);
            let clr_w = spec.map_or(4.0, |s| s.clr_w);
            let via_r_w = spec.map_or(6.0, |s| s.via_r_w);

            // Apply stackup-calculated impedance width for diff pairs
            let mut partner_segs_owned: Option<Vec<CopperSeg>> = None;
            let mut partner_pitch_w = 0.0;
            if let Some(dp) = dp_pos_to_spec.get(net_name).or_else(|| dp_neg_to_spec.get(net_name)) {
                let (cw_mm, cg_mm) = calc_diff_pair_geometry_mm(n_layers, dp.target_ohm);
                width_w = if dp.width_w > 0.0 { dp.width_w } else { cw_mm / WORLD_TO_MM };
                let gap_w = if dp.gap_w > 0.0 { dp.gap_w } else { cg_mm / WORLD_TO_MM };
                partner_pitch_w = width_w + gap_w;
                if dp.neg_net == *net_name {
                    let ps: Vec<CopperSeg> = r_segs.iter().filter(|s| s.net == dp.pos_net).cloned().collect();
                    if !ps.is_empty() {
                        partner_segs_owned = Some(ps);
                    }
                }
            }

            let foreign_pads: Vec<&PadIn> = req.pads.iter().filter(|p| p.net != *net_name).collect();
            let plane_layer = plane_for_net.get(&net_name.to_uppercase()).copied();
            let is_plane_net = plane_layer.is_some()
                && (spec.map_or(false, |s| s.is_gnd || (n_layers >= 4 && s.is_power))
                    || matches!(net_name.to_uppercase().as_str(), "GND" | "AGND" | "DGND" | "PGND" | "VSS"));

            if is_plane_net {
                let pl = plane_layer.unwrap();
                let mut plane_nodes: Vec<PadIn> = Vec::new();
                let mut unstitched: Vec<PadIn> = Vec::new();
                let stitch_w = width_w.min(6.0);

                for isl in isls {
                    if isl.thru || isl.side == pl {
                        plane_nodes.push(isl.clone());
                        continue;
                    }
                    let f_segs: Vec<&CopperSeg> = r_segs.iter().filter(|s| s.net != *net_name).collect();
                    let f_vias: Vec<&CopperVia> = r_vias.iter().filter(|v| v.net != *net_name).collect();
                    let s_vias: Vec<&CopperVia> = r_vias.iter().filter(|v| v.net == *net_name).collect();
                    let (st_res, w_st) = match stitch_pad_to_plane(
                        isl, net_name, stitch_w, clr_w, via_r_w,
                        &req.pads, &foreign_pads, &req.keepouts, &f_segs, &f_vias, &s_vias, req.board_bounds,
                    ) {
                        Some(r) => (Some(r), stitch_w),
                        None => {
                            let nw = stitch_w.min(3.0);
                            (stitch_pad_to_plane(
                                isl, net_name, nw, clr_w, via_r_w,
                                &req.pads, &foreign_pads, &req.keepouts, &f_segs, &f_vias, &s_vias, req.board_bounds,
                            ), nw)
                        }
                    };
                    if let Some((segs, vias)) = st_res {
                        let vx = vias[0].x;
                        let vy = vias[0].y;
                        for s in &segs {
                            r_segs.push(CopperSeg {
                                net: net_name.clone(),
                                layer: s.layer,
                                ax: s.ax,
                                ay: s.ay,
                                bx: s.bx,
                                by: s.by,
                                hw: w_st * 0.5,
                            });
                        }
                        for v in &vias {
                            r_vias.push(CopperVia {
                                net: net_name.clone(),
                                x: v.x,
                                y: v.y,
                                r: via_r_w,
                            });
                        }
                        let pin = if isl.spin.is_empty() { isl.pad_id.clone() } else { isl.spin.clone() };
                        tracks.push(TrackOut {
                            net: net_name.clone(),
                            width: w_st,
                            segs,
                            vias,
                            a: PinRefOut { comp_id: isl.comp_id.clone(), pin: pin.clone() },
                            b: PinRefOut { comp_id: isl.comp_id.clone(), pin },
                        });
                        let mut vn = isl.clone();
                        vn.wx = vx;
                        vn.wy = vy;
                        vn.cx = vx;
                        vn.cy = vy;
                        vn.hw = via_r_w;
                        vn.hh = via_r_w;
                        vn.thru = true;
                        plane_nodes.push(vn);
                    } else {
                        unstitched.push(isl.clone());
                    }
                }

                // Zero-via plane spine on `pl` (B.Cu on 2L, In1.Cu/In2.Cu on 4L) for KiCad 9 DRC 0 unconnected!
                if plane_nodes.len() >= 2 {
                    let edges = prim_mst(&plane_nodes);
                    let mut lb = [2.4, 2.4, 2.4, 2.4];
                    lb[pl as usize] = 1.0;
                    for (u, v) in edges {
                        let (pa, pb) = (&plane_nodes[u], &plane_nodes[v]);
                        let f_segs: Vec<&CopperSeg> = r_segs.iter().filter(|s| s.net != *net_name).collect();
                        let f_vias: Vec<&CopperVia> = r_vias.iter().filter(|v| v.net != *net_name).collect();
                        let s_vias: Vec<&CopperVia> = r_vias.iter().filter(|v| v.net == *net_name).collect();
                        let opts = RouteOpts {
                            width_w: stitch_w,
                            clr_w,
                            via_r_w,
                            grid_w: req.grid_w,
                            allowed_layers: vec![pl],
                            layer_bias: lb,
                            via_cost: 999.0,
                            prefer_layer: Some(pl),
                            soft_foreign: false,
                            history,
                            partner_segs: None,
                            partner_pitch_w: 0.0,
                        };
                        let res = astar_route_nlayer(
                            pa, pb, &req.pads, &foreign_pads, &req.keepouts, &f_segs, &f_vias, &s_vias,
                            req.board_bounds, &opts,
                        )
                        .or_else(|| {
                            let mut fopts = opts;
                            fopts.grid_w = 2.5;
                            fopts.width_w = 3.6;
                            astar_route_nlayer(
                                pa, pb, &req.pads, &foreign_pads, &req.keepouts, &f_segs, &f_vias, &s_vias,
                                req.board_bounds, &fopts,
                            )
                        });
                        if let Some((segs, vias)) = res {
                            for s in &segs {
                                r_segs.push(CopperSeg {
                                    net: net_name.clone(),
                                    layer: s.layer,
                                    ax: s.ax,
                                    ay: s.ay,
                                    bx: s.bx,
                                    by: s.by,
                                    hw: stitch_w * 0.5,
                                });
                            }
                            for vv in &vias {
                                r_vias.push(CopperVia { net: net_name.clone(), x: vv.x, y: vv.y, r: via_r_w });
                            }
                            let pa_pin = if pa.spin.is_empty() { pa.pad_id.clone() } else { pa.spin.clone() };
                            let pb_pin = if pb.spin.is_empty() { pb.pad_id.clone() } else { pb.spin.clone() };
                            tracks.push(TrackOut {
                                net: net_name.clone(),
                                width: stitch_w,
                                segs,
                                vias,
                                a: PinRefOut { comp_id: pa.comp_id.clone(), pin: pa_pin },
                                b: PinRefOut { comp_id: pb.comp_id.clone(), pin: pb_pin },
                            });
                        } else {
                            fails.push(format!("{net_name}[{}.{}->{}.{}]", pa.r#ref, pa.pad_id, pb.r#ref, pb.pad_id));
                            failed_nets.insert(net_name.clone());
                        }
                    }
                }

                // Fallback A* for any congested unstitched SMD pad
                for isl in &unstitched {
                    let target = plane_nodes.first().or_else(|| isls.iter().find(|x| x.comp_id != isl.comp_id || x.pad_id != isl.pad_id));
                    let Some(tgt) = target else { continue };
                    let f_segs: Vec<&CopperSeg> = r_segs.iter().filter(|s| s.net != *net_name).collect();
                    let f_vias: Vec<&CopperVia> = r_vias.iter().filter(|v| v.net != *net_name).collect();
                    let s_vias: Vec<&CopperVia> = r_vias.iter().filter(|v| v.net == *net_name).collect();
                    let mut al = sig_layers.clone();
                    if !al.contains(&pl) {
                        al.push(pl);
                    }
                    let opts = RouteOpts {
                        width_w: width_w.min(5.0),
                        clr_w,
                        via_r_w,
                        grid_w: 2.5,
                        allowed_layers: al,
                        layer_bias: [1.0, 1.4, 1.2, 1.2],
                        via_cost: 42.0,
                        prefer_layer: None,
                        soft_foreign: false,
                        history,
                        partner_segs: None,
                        partner_pitch_w: 0.0,
                    };
                    if let Some((segs, vias)) = astar_route_nlayer(
                        isl, tgt, &req.pads, &foreign_pads, &req.keepouts, &f_segs, &f_vias, &s_vias,
                        req.board_bounds, &opts,
                    ) {
                        let w_used = width_w.min(5.0);
                        for s in &segs {
                            r_segs.push(CopperSeg { net: net_name.clone(), layer: s.layer, ax: s.ax, ay: s.ay, bx: s.bx, by: s.by, hw: w_used * 0.5 });
                        }
                        for vv in &vias {
                            r_vias.push(CopperVia { net: net_name.clone(), x: vv.x, y: vv.y, r: via_r_w });
                        }
                        let pa_pin = if isl.spin.is_empty() { isl.pad_id.clone() } else { isl.spin.clone() };
                        let pb_pin = if tgt.spin.is_empty() { tgt.pad_id.clone() } else { tgt.spin.clone() };
                        tracks.push(TrackOut {
                            net: net_name.clone(),
                            width: w_used,
                            segs,
                            vias,
                            a: PinRefOut { comp_id: isl.comp_id.clone(), pin: pa_pin },
                            b: PinRefOut { comp_id: tgt.comp_id.clone(), pin: pb_pin },
                        });
                    } else {
                        fails.push(format!("{net_name}[{}.{}->PLANE]", isl.r#ref, isl.pad_id));
                        failed_nets.insert(net_name.clone());
                    }
                }
                continue;
            }

            // Standard & Differential-Pair signal/power routing with Union-Find connectivity guarantee
            let mst = prim_mst(isls);
            let mut uf: Vec<usize> = (0..isls.len()).collect();
            let uf_find = |uf: &mut [usize], mut x: usize| -> usize {
                while uf[x] != x {
                    uf[x] = uf[uf[x]];
                    x = uf[x];
                }
                x
            };
            let back_bias = if n_layers >= 4 { 1.45 } else { 2.4 };
            let via_cost_norm = if n_layers >= 4 { 48.0 } else { 72.0 };
            for (u, v) in mst {
                let mut ui = u;
                let mut vi = v;
                let mut pad_a = &isls[u];
                let mut pad_b = &isls[v];
                let f_segs: Vec<&CopperSeg> = r_segs.iter().filter(|s| s.net != *net_name).collect();
                let f_vias: Vec<&CopperVia> = r_vias.iter().filter(|v| v.net != *net_name).collect();
                let s_vias: Vec<&CopperVia> = r_vias.iter().filter(|v| v.net == *net_name).collect();

                let mut w_used = width_w;
                let mut opts = RouteOpts {
                    width_w,
                    clr_w,
                    via_r_w,
                    grid_w: req.grid_w,
                    allowed_layers: sig_layers.clone(),
                    layer_bias: [1.0, back_bias, 2.0, 1.6],
                    via_cost: via_cost_norm,
                    prefer_layer: None,
                    soft_foreign: false,
                    history,
                    partner_segs: partner_segs_owned.as_deref(),
                    partner_pitch_w,
                };
                let mut routed_pair = astar_route_nlayer(
                    pad_a, pad_b, &req.pads, &foreign_pads, &req.keepouts, &f_segs, &f_vias, &s_vias,
                    req.board_bounds, &opts,
                );
                // Retry 1: Fine-pitch neck-down (0.15mm on 4L / 0.18mm on 2L) + half-grid (0.125 mm)
                if routed_pair.is_none() {
                    opts.grid_w = 2.5;
                    opts.width_w = width_w.min(if n_layers >= 4 { 3.0 } else { 3.6 });
                    opts.layer_bias = [1.0, 1.35, 1.8, 1.45];
                    opts.via_cost = 42.0;
                    routed_pair = astar_route_nlayer(
                        pad_a, pad_b, &req.pads, &foreign_pads, &req.keepouts, &f_segs, &f_vias, &s_vias,
                        req.board_bounds, &opts,
                    );
                    if routed_pair.is_some() {
                        w_used = opts.width_w;
                    }
                }
                // Retry 2: Union-Find guaranteed cross-component bridge (ONLY connects two DIFFERENT components!)
                if routed_pair.is_none() && isls.len() >= 3 {
                    let ru = uf_find(&mut uf, u);
                    let rv = uf_find(&mut uf, v);
                    if ru != rv {
                        let mut cands_pairs: Vec<(f64, usize, usize)> = Vec::new();
                        for i in 0..isls.len() {
                            if uf_find(&mut uf, i) != ru {
                                continue;
                            }
                            for j in 0..isls.len() {
                                if uf_find(&mut uf, j) != rv || (i == u && j == v) {
                                    continue;
                                }
                                let d = (isls[i].wx - isls[j].wx).hypot(isls[i].wy - isls[j].wy);
                                cands_pairs.push((d, i, j));
                            }
                        }
                        cands_pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
                        for (_, ai, bi) in cands_pairs.into_iter().take(6) {
                            if let Some(res) = astar_route_nlayer(
                                &isls[ai], &isls[bi], &req.pads, &foreign_pads, &req.keepouts, &f_segs, &f_vias, &s_vias,
                                req.board_bounds, &opts,
                            ) {
                                ui = ai;
                                vi = bi;
                                pad_a = &isls[ai];
                                pad_b = &isls[bi];
                                w_used = opts.width_w;
                                routed_pair = Some(res);
                                break;
                            }
                        }
                    }
                }

                if let Some((segs, vias)) = routed_pair {
                    let ra = uf_find(&mut uf, ui);
                    let rb = uf_find(&mut uf, vi);
                    if ra != rb {
                        uf[ra] = rb;
                    }
                    for s in &segs {
                        r_segs.push(CopperSeg {
                            net: net_name.clone(),
                            layer: s.layer,
                            ax: s.ax,
                            ay: s.ay,
                            bx: s.bx,
                            by: s.by,
                            hw: w_used * 0.5,
                        });
                    }
                    for vv in &vias {
                        r_vias.push(CopperVia { net: net_name.clone(), x: vv.x, y: vv.y, r: via_r_w });
                    }
                    let pa_pin = if pad_a.spin.is_empty() { pad_a.pad_id.clone() } else { pad_a.spin.clone() };
                    let pb_pin = if pad_b.spin.is_empty() { pad_b.pad_id.clone() } else { pad_b.spin.clone() };
                    tracks.push(TrackOut {
                        net: net_name.clone(),
                        width: w_used,
                        segs,
                        vias,
                        a: PinRefOut { comp_id: pad_a.comp_id.clone(), pin: pa_pin },
                        b: PinRefOut { comp_id: pad_b.comp_id.clone(), pin: pb_pin },
                    });
                } else {
                    fails.push(format!("{net_name}[{}.{}->{}.{}]", pad_a.r#ref, pad_a.pad_id, pad_b.r#ref, pad_b.pad_id));
                    failed_nets.insert(net_name.clone());
                }
            }
        }
        (tracks, fails, failed_nets, r_vias.len())
    };

    // Pass 1: clean priority order
    let mut history: HashMap<(i32, i32, u8), f32> = HashMap::new();
    let (mut best_tracks, mut best_fails, mut failed_nets, mut best_vias) = run_pass(&final_order, &history);
    let mut pf_iters = 1usize;

    // PathFinder Negotiated Rip-Up & Reroute iterations (up to 6 passes if any net failed!)
    if !best_fails.is_empty() {
        let mut cur_order = final_order.clone();
        for iter in 1..=6 {
            pf_iters = iter + 1;
            // Escalate history penalty around tracks adjacent to failed nets' bounding boxes
            let mut fail_boxes: Vec<[f64; 4]> = Vec::new();
            for fn_name in &failed_nets {
                if let Some(isls) = islands_by_net.get(fn_name) {
                    let x0 = isls.iter().map(|p| p.wx).fold(f64::INFINITY, f64::min) - 40.0;
                    let y0 = isls.iter().map(|p| p.wy).fold(f64::INFINITY, f64::min) - 40.0;
                    let x1 = isls.iter().map(|p| p.wx).fold(f64::NEG_INFINITY, f64::max) + 40.0;
                    let y1 = isls.iter().map(|p| p.wy).fold(f64::NEG_INFINITY, f64::max) + 40.0;
                    fail_boxes.push([x0, y0, x1, y1]);
                }
            }
            for t in &best_tracks {
                if failed_nets.contains(&t.net) {
                    continue;
                }
                for s in &t.segs {
                    let hit = fail_boxes.iter().any(|b| seg_hits_box(s.ax, s.ay, s.bx, s.by, b[0], b[1], b[2], b[3]));
                    if hit {
                        let gx = ((s.ax + s.bx) * 0.5 / req.grid_w).round() as i32;
                        let gy = ((s.ay + s.by) * 0.5 / req.grid_w).round() as i32;
                        for dx in -2..=2 {
                            for dy in -2..=2 {
                                *history.entry((gx + dx, gy + dy, s.layer)).or_insert(0.0) += 18.0 * iter as f32;
                            }
                        }
                    }
                }
            }
            // Bubble failed nets (non-plane first, then plane) to front of routing order
            let mut next_order: Vec<String> = Vec::with_capacity(cur_order.len());
            for nn in &cur_order {
                if failed_nets.contains(nn) && !plane_for_net.contains_key(&nn.to_uppercase()) {
                    next_order.push(nn.clone());
                }
            }
            for nn in &cur_order {
                if failed_nets.contains(nn) && plane_for_net.contains_key(&nn.to_uppercase()) {
                    next_order.push(nn.clone());
                }
            }
            for nn in &cur_order {
                if !failed_nets.contains(nn) {
                    next_order.push(nn.clone());
                }
            }
            cur_order = next_order;
            let (tr, fl, fn_new, nv) = run_pass(&cur_order, &history);
            if fl.len() < best_fails.len() || (fl.len() == best_fails.len() && nv < best_vias) {
                best_tracks = tr;
                best_fails = fl;
                best_vias = nv;
            }
            if best_fails.is_empty() {
                break;
            }
            failed_nets.extend(fn_new);
        }
    }

    // Differential-pair skew evaluation + automatic DRC-checked trombone length matching
    let mut dp_reports = Vec::new();
    for dp in &req.diff_pairs {
        let (cw_mm, cg_mm) = calc_diff_pair_geometry_mm(n_layers, dp.target_ohm);
        let w_mm = if dp.width_w > 0.0 { dp.width_w * WORLD_TO_MM } else { cw_mm };
        let g_mm = if dp.gap_w > 0.0 { dp.gap_w * WORLD_TO_MM } else { cg_mm };
        let mut lp = track_len_mm(&best_tracks, &dp.pos_net);
        let mut ln = track_len_mm(&best_tracks, &dp.neg_net);
        let mut meander_added = false;
        if lp > 0.0 && ln > 0.0 && (lp - ln).abs() > dp.max_skew_mm {
            let short_net = if lp < ln { &dp.pos_net } else { &dp.neg_net };
            let clr_w = net_map.get(short_net).map_or(4.0, |s| s.clr_w);
            if try_add_meander(&mut best_tracks, short_net, (lp - ln).abs(), clr_w, &req.pads, &req.keepouts) {
                meander_added = true;
                lp = track_len_mm(&best_tracks, &dp.pos_net);
                ln = track_len_mm(&best_tracks, &dp.neg_net);
            }
        }
        let skew = (lp - ln).abs();
        dp_reports.push(DiffPairReport {
            name: dp.name.clone(),
            pos_net: dp.pos_net.clone(),
            neg_net: dp.neg_net.clone(),
            target_ohm: dp.target_ohm,
            width_mm: round3(w_mm),
            gap_mm: round3(g_mm),
            pos_len_mm: round3(lp),
            neg_len_mm: round3(ln),
            skew_mm: round3(skew),
            meander_added,
            ok: lp > 0.0 && ln > 0.0 && skew <= dp.max_skew_mm + 1.0,
        });
    }

    RouteResponse {
        ok: best_fails.is_empty(),
        engine: format!("jac-router-rs ({n_layers}L PathFinder + DiffPair)"),
        stackup_layers: n_layers,
        routed: best_tracks.len().saturating_sub(req.existing_tracks.len()),
        failed: best_fails,
        n_vias: best_vias,
        pathfinder_iters: pf_iters,
        elapsed_ms: round3(t0.elapsed().as_secs_f64() * 1000.0),
        tracks: best_tracks,
        diff_pair_reports: dp_reports,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_pad(comp: &str, pid: &str, net: &str, wx: f64, wy: f64, thru: bool) -> PadIn {
        PadIn {
            comp_id: comp.to_string(),
            r#ref: comp.to_string(),
            pad_id: pid.to_string(),
            spin: pid.to_string(),
            net: net.to_string(),
            wx,
            wy,
            hw: 6.0,
            hh: 6.0,
            thru,
            npth: false,
            cx: wx,
            cy: wy,
            side: 0,
        }
    }

    #[test]
    fn routes_double_sided_bcu_smt_and_shove_mode() {
        let mut p_top = mk_pad("U1", "1", "SIG1", 100.0, 100.0, false);
        p_top.side = 0;
        let mut p_bot = mk_pad("C9", "1", "SIG1", 220.0, 100.0, false);
        p_bot.side = 1;
        let mut p_bot_g = mk_pad("C9", "2", "GND", 220.0, 140.0, false);
        p_bot_g.side = 1;
        let p_top_g = mk_pad("U1", "2", "GND", 100.0, 140.0, false);
        let req = RouteRequest {
            stackup_layers: 2,
            board_bounds: [0.0, 0.0, 320.0, 240.0],
            pads: vec![p_top, p_bot, p_bot_g, p_top_g],
            keepouts: vec![],
            nets: vec![
                NetSpec { name: "SIG1".into(), width_w: 5.0, clr_w: 4.0, via_r_w: 6.0, is_power: false, is_gnd: false },
                NetSpec { name: "GND".into(), width_w: 6.0, clr_w: 4.0, via_r_w: 6.0, is_power: true, is_gnd: true },
            ],
            zones: vec![ZoneSpec { net: "GND".into(), layer: 1 }],
            diff_pairs: vec![],
            existing_tracks: vec![],
            grid_w: 5.0,
            in2_signal: false,
            route_only_nets: vec!["SIG1".into()],
        };
        let resp = route_board(&req);
        assert!(resp.ok, "expected 0 failed links on double-sided B.Cu shove, got {:?}", resp.failed);
        assert_eq!(resp.tracks.len(), 1, "surgical route_only_nets should route only SIG1");
        assert!(resp.tracks[0].segs.iter().any(|s| s.layer == 1), "expected B.Cu segment hitting B.Cu pad");
        assert!(resp.tracks[0].segs.iter().any(|s| s.layer == 0), "expected F.Cu segment hitting F.Cu pad");
    }

    #[test]
    fn impedance_calc_4layer_usb90() {
        let (w, g) = calc_diff_pair_geometry_mm(4, 90.0);
        assert!(w >= 0.15 && w <= 0.40, "expected 90-ohm 4L width in [0.15, 0.40], got {w}");
        assert!((g - 0.16).abs() < 1e-6);
    }

    #[test]
    fn routes_4layer_with_diff_pair_and_inner_planes() {
        let pads = vec![
            mk_pad("J1", "DP", "USB_DP", 100.0, 400.0, false),
            mk_pad("J1", "DN", "USB_DN", 120.0, 400.0, false),
            mk_pad("U1", "DP", "USB_DP", 100.0, 120.0, false),
            mk_pad("U1", "DN", "USB_DN", 150.0, 120.0, false),
            mk_pad("J1", "G", "GND", 60.0, 400.0, false),
            mk_pad("U1", "G", "GND", 60.0, 120.0, false),
            mk_pad("U2", "V", "3V3", 220.0, 350.0, false),
            mk_pad("U1", "V", "3V3", 220.0, 120.0, false),
        ];
        let req = RouteRequest {
            stackup_layers: 4,
            board_bounds: [0.0, 0.0, 320.0, 500.0],
            pads,
            keepouts: vec![],
            nets: vec![
                NetSpec { name: "USB_DP".into(), width_w: 5.0, clr_w: 4.0, via_r_w: 6.0, is_power: false, is_gnd: false },
                NetSpec { name: "USB_DN".into(), width_w: 5.0, clr_w: 4.0, via_r_w: 6.0, is_power: false, is_gnd: false },
                NetSpec { name: "GND".into(), width_w: 8.0, clr_w: 4.0, via_r_w: 6.0, is_power: true, is_gnd: true },
                NetSpec { name: "3V3".into(), width_w: 8.0, clr_w: 4.0, via_r_w: 6.0, is_power: true, is_gnd: false },
            ],
            zones: vec![
                ZoneSpec { net: "GND".into(), layer: 2 },
                ZoneSpec { net: "3V3".into(), layer: 3 },
            ],
            diff_pairs: vec![DiffPairSpec {
                name: "USB".into(),
                pos_net: "USB_DP".into(),
                neg_net: "USB_DN".into(),
                target_ohm: 90.0,
                width_w: 0.0,
                gap_w: 0.0,
                max_skew_mm: 0.5,
            }],
            existing_tracks: vec![],
            grid_w: 5.0,
            in2_signal: false,
            route_only_nets: vec![],
        };
        let resp = route_board(&req);
        assert!(resp.ok, "expected 0 failed links, got {:?}", resp.failed);
        assert_eq!(resp.diff_pair_reports.len(), 1);
        assert!(resp.tracks.iter().any(|t| t.segs.iter().any(|s| s.layer == 2)), "expected In1.Cu GND spine");
        assert!(resp.tracks.iter().any(|t| t.segs.iter().any(|s| s.layer == 3)), "expected In2.Cu 3V3 spine");
    }
}
