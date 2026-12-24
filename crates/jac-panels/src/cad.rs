use crate::context::PanelContext;
use crossbeam_channel::{unbounded, Receiver, Sender};
use egui::{
    Align2, Color32, CornerRadius, FontId, Key, Margin, Painter, PointerButton, Pos2, Rect,
    RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl V3 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0, z: 0.0 };
    pub const ONE: Self = Self { x: 1.0, y: 1.0, z: 1.0 };

    pub fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
    pub fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
    pub fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
    pub fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }
    pub fn mul_comp(self, o: Self) -> Self {
        Self::new(self.x * o.x, self.y * o.y, self.z * o.z)
    }
    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    pub fn len(self) -> f32 {
        self.dot(self).sqrt()
    }
    pub fn norm(self) -> Self {
        let l = self.len();
        if l > 1e-6 { self.scale(1.0 / l) } else { Self::new(0.0, 1.0, 0.0) }
    }
    pub fn rotate_euler_deg(self, deg: V3) -> Self {
        let (sx, cx) = deg.x.to_radians().sin_cos();
        let (sy, cy) = deg.y.to_radians().sin_cos();
        let (sz, cz) = deg.z.to_radians().sin_cos();
        // Rx
        let y1 = self.y * cx - self.z * sx;
        let z1 = self.y * sx + self.z * cx;
        let x1 = self.x;
        // Ry
        let x2 = x1 * cy + z1 * sy;
        let z2 = -x1 * sy + z1 * cy;
        let y2 = y1;
        // Rz
        Self::new(x2 * cz - y2 * sz, x2 * sz + y2 * cz, z2)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CadPart {
    pub id: u32,
    pub name: String,
    pub pos: V3,
    pub rot_deg: V3,
    pub scale: V3,
    pub color: [u8; 3],
    pub visible: bool,
    pub vertices: Vec<V3>,
    pub triangles: Vec<[usize; 3]>,
    #[serde(skip)]
    mesh_rev: u64,
    #[serde(skip)]
    cached_metrics: Option<([u32; 9], usize, usize, u64, V3, f32)>,
}

impl CadPart {
    pub fn transform_point(&self, p: V3) -> V3 {
        p.mul_comp(self.scale).rotate_euler_deg(self.rot_deg).add(self.pos)
    }

    fn metrics_key(&self) -> ([u32; 9], usize, usize, u64) {
        (
            [
                self.pos.x.to_bits(),
                self.pos.y.to_bits(),
                self.pos.z.to_bits(),
                self.rot_deg.x.to_bits(),
                self.rot_deg.y.to_bits(),
                self.rot_deg.z.to_bits(),
                self.scale.x.to_bits(),
                self.scale.y.to_bits(),
                self.scale.z.to_bits(),
            ],
            self.vertices.len(),
            self.triangles.len(),
            self.mesh_rev,
        )
    }

    pub fn invalidate_metrics(&mut self) {
        self.mesh_rev = self.mesh_rev.wrapping_add(1);
        self.cached_metrics = None;
    }

    /// Cached `(dimensions_mm, volume_mm3)` — only recomputes when transform or mesh geometry changes.
    pub fn cached_metrics_mm(&mut self) -> (V3, f32) {
        let key = self.metrics_key();
        if let Some((k_tr, k_v, k_t, k_r, dims, vol)) = self.cached_metrics {
            if (k_tr, k_v, k_t, k_r) == key {
                return (dims, vol);
            }
        }
        let dims = self.dimensions_mm();
        let vol = self.volume_mm3();
        self.cached_metrics = Some((key.0, key.1, key.2, key.3, dims, vol));
        (dims, vol)
    }

    pub fn world_bounds(&self) -> (V3, V3) {
        if self.vertices.is_empty() {
            return (self.pos, self.pos);
        }
        let mut mn = V3::new(f32::MAX, f32::MAX, f32::MAX);
        let mut mx = V3::new(f32::MIN, f32::MIN, f32::MIN);
        for &v in &self.vertices {
            let w = self.transform_point(v);
            mn.x = mn.x.min(w.x);
            mn.y = mn.y.min(w.y);
            mn.z = mn.z.min(w.z);
            mx.x = mx.x.max(w.x);
            mx.y = mx.y.max(w.y);
            mx.z = mx.z.max(w.z);
        }
        (mn, mx)
    }

    pub fn dimensions_mm(&self) -> V3 {
        let (mn, mx) = self.world_bounds();
        mx.sub(mn)
    }

    /// Exact signed mesh volume in mm³ (absolute value), accounting for world scale.
    pub fn volume_mm3(&self) -> f32 {
        let mut sum = 0.0f32;
        for &[a, b, c] in &self.triangles {
            if a < self.vertices.len() && b < self.vertices.len() && c < self.vertices.len() {
                let va = self.transform_point(self.vertices[a]);
                let vb = self.transform_point(self.vertices[b]);
                let vc = self.transform_point(self.vertices[c]);
                sum += va.dot(vb.cross(vc)) / 6.0;
            }
        }
        sum.abs()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CadTool {
    Select,
    Move,
    Rotate,
    Scale,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CadScenePayload {
    parts: Vec<CadPart>,
}

enum CadSyncMsg {
    Loaded(Vec<CadPart>, String),
    Status(String),
}

pub struct CadPanel {
    parts: Vec<CadPart>,
    next_id: u32,
    selected_id: Option<u32>,
    tool: CadTool,
    wireframe_only: bool,
    show_edges: bool,
    yaw: f32,
    pitch: f32,
    distance: f32,
    target: V3,
    status_msg: String,
    sculta_code: String,
    sync_tx: Sender<CadSyncMsg>,
    sync_rx: Receiver<CadSyncMsg>,
    syncing: bool,
}

impl Default for CadPanel {
    fn default() -> Self {
        let (sync_tx, sync_rx) = unbounded();
        let parts = sample_assembly();
        let next_id = parts.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        let default_sculta = concat!(
            "units(\"mm\")\n",
            "m = 2.0\n",
            "_hole = cyl(2.6, 12.0)\n",
            "pinion = gear(12, module=m, h=8.0, bore=4.0, z0=0)\n",
            "  | mat(\"steel\", color=(0.58, 0.68, 0.82), metallic=0.9, roughness=0.25)\n",
            "wheel = gear(24, module=m, h=8.0, bore=6.0, z0=0)\n",
            "  | cut(_hole, at=[(13*cos(2*pi*i/6), 13*sin(2*pi*i/6), 4) for i in range(6)])\n",
            "  | rot(0, 0, 180/24) | move(36.0, 0, 0)\n",
            "  | mat(\"brass\", color=(0.86, 0.68, 0.28), metallic=0.88, roughness=0.28)\n",
        )
        .to_string();
        Self {
            parts,
            next_id,
            selected_id: Some(1),
            tool: CadTool::Select,
            wireframe_only: false,
            show_edges: true,
            yaw: 0.72,
            pitch: 0.46,
            distance: 155.0,
            target: V3::new(0.0, 14.0, 0.0),
            status_msg: "3D CAD ready · Drag: orbit · Shift/Mid: pan · Wheel: zoom".into(),
            sculta_code: default_sculta,
            sync_tx,
            sync_rx,
            syncing: false,
        }
    }
}

fn mesh_box(w: f32, h: f32, d: f32) -> (Vec<V3>, Vec<[usize; 3]>) {
    let (hx, hy, hz) = (w * 0.5, h * 0.5, d * 0.5);
    let v = vec![
        V3::new(-hx, -hy, -hz), // 0
        V3::new(hx, -hy, -hz),  // 1
        V3::new(hx, hy, -hz),   // 2
        V3::new(-hx, hy, -hz),  // 3
        V3::new(-hx, -hy, hz),  // 4
        V3::new(hx, -hy, hz),   // 5
        V3::new(hx, hy, hz),    // 6
        V3::new(-hx, hy, hz),   // 7
    ];
    let t = vec![
        [4, 5, 6], [4, 6, 7], // +Z
        [1, 0, 3], [1, 3, 2], // -Z
        [5, 1, 2], [5, 2, 6], // +X
        [0, 4, 7], [0, 7, 3], // -X
        [3, 7, 6], [3, 6, 2], // +Y
        [0, 1, 5], [0, 5, 4], // -Y
    ];
    (v, t)
}

fn mesh_cylinder(radius: f32, height: f32, segs: usize) -> (Vec<V3>, Vec<[usize; 3]>) {
    let segs = segs.max(8);
    let hy = height * 0.5;
    let mut v = Vec::with_capacity(segs * 2 + 2);
    let mut t = Vec::with_capacity(segs * 4);
    for i in 0..segs {
        let a = (i as f32 / segs as f32) * TAU;
        v.push(V3::new(a.cos() * radius, -hy, a.sin() * radius));
        v.push(V3::new(a.cos() * radius, hy, a.sin() * radius));
    }
    let bot_c = v.len();
    v.push(V3::new(0.0, -hy, 0.0));
    let top_c = v.len();
    v.push(V3::new(0.0, hy, 0.0));
    for i in 0..segs {
        let n = (i + 1) % segs;
        let b0 = i * 2;
        let t0 = i * 2 + 1;
        let b1 = n * 2;
        let t1 = n * 2 + 1;
        // Outward side faces
        t.push([b0, t0, t1]);
        t.push([b0, t1, b1]);
        // Top cap (+Y)
        t.push([top_c, t1, t0]);
        // Bottom cap (-Y)
        t.push([bot_c, b0, b1]);
    }
    (v, t)
}

fn mesh_sphere(radius: f32, stacks: usize, slices: usize) -> (Vec<V3>, Vec<[usize; 3]>) {
    let mut v = Vec::new();
    let mut t = Vec::new();
    for i in 0..=stacks {
        let phi = std::f32::consts::PI * (i as f32 / stacks as f32);
        let y = radius * phi.cos();
        let r = radius * phi.sin();
        for j in 0..=slices {
            let th = TAU * (j as f32 / slices as f32);
            v.push(V3::new(r * th.cos(), y, r * th.sin()));
        }
    }
    let stride = slices + 1;
    for i in 0..stacks {
        for j in 0..slices {
            let a = i * stride + j;
            let b = (i + 1) * stride + j;
            let c = (i + 1) * stride + j + 1;
            let d = i * stride + j + 1;
            if i != 0 {
                t.push([a, c, b]);
            }
            if i != stacks - 1 {
                t.push([a, d, c]);
            }
        }
    }
    (v, t)
}

fn sample_assembly() -> Vec<CadPart> {
    let (bv, bt) = mesh_box(68.0, 10.0, 48.0);
    let (cv, ct) = mesh_cylinder(15.0, 32.0, 24);
    let (rv, rt) = mesh_box(10.0, 24.0, 36.0);
    let (sv, st) = mesh_sphere(9.0, 10, 16);
    vec![
        CadPart {
            id: 1,
            name: "Base Plate".into(),
            pos: V3::new(0.0, 5.0, 0.0),
            rot_deg: V3::ZERO,
            scale: V3::ONE,
            color: [96, 152, 232],
            visible: true,
            vertices: bv,
            triangles: bt,
            mesh_rev: 0,
            cached_metrics: None,
        },
        CadPart {
            id: 2,
            name: "Spindle Boss".into(),
            pos: V3::new(-12.0, 26.0, 0.0),
            rot_deg: V3::ZERO,
            scale: V3::ONE,
            color: [110, 206, 165],
            visible: true,
            vertices: cv,
            triangles: ct,
            mesh_rev: 0,
            cached_metrics: None,
        },
        CadPart {
            id: 3,
            name: "Side Flange".into(),
            pos: V3::new(26.0, 22.0, 0.0),
            rot_deg: V3::ZERO,
            scale: V3::ONE,
            color: [168, 138, 242],
            visible: true,
            vertices: rv,
            triangles: rt,
            mesh_rev: 0,
            cached_metrics: None,
        },
        CadPart {
            id: 4,
            name: "Sensor Dome".into(),
            pos: V3::new(26.0, 38.0, 0.0),
            rot_deg: V3::ZERO,
            scale: V3::ONE,
            color: [242, 184, 78],
            visible: true,
            vertices: sv,
            triangles: st,
            mesh_rev: 0,
            cached_metrics: None,
        },
    ]
}

struct Camera {
    eye: V3,
    right: V3,
    up: V3,
    forward: V3,
    focal: f32,
    center: Pos2,
}

impl Camera {
    fn from_orbit(yaw: f32, pitch: f32, dist: f32, target: V3, rect: Rect) -> Self {
        let cp = pitch.cos();
        let eye = V3::new(
            target.x + dist * cp * yaw.sin(),
            target.y + dist * pitch.sin(),
            target.z + dist * cp * yaw.cos(),
        );
        let forward = target.sub(eye).norm();
        let world_up = V3::new(0.0, 1.0, 0.0);
        let right = forward.cross(world_up).norm();
        let up = right.cross(forward).norm();
        let focal = rect.height().max(120.0) * 1.15;
        Self {
            eye,
            right,
            up,
            forward,
            focal,
            center: rect.center(),
        }
    }

    fn world_to_view(&self, p: V3) -> V3 {
        let d = p.sub(self.eye);
        V3::new(d.dot(self.right), d.dot(self.up), d.dot(self.forward))
    }

    fn project(&self, p: V3) -> Option<(Pos2, f32)> {
        let v = self.world_to_view(p);
        if v.z <= 0.5 {
            return None;
        }
        let inv = self.focal / v.z;
        Some((Pos2::new(self.center.x + v.x * inv, self.center.y - v.y * inv), v.z))
    }
}

impl CadPanel {
    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn add_primitive(&mut self, kind: &str) {
        let id = self.alloc_id();
        let idx = self.parts.len() + 1;
        let offset_x = ((idx % 4) as f32 - 1.5) * 20.0;
        let (name, (v, t), col) = match kind {
            "box" => (format!("Box {idx}"), mesh_box(24.0, 24.0, 24.0), [94, 150, 245]),
            "cyl" => (format!("Cylinder {idx}"), mesh_cylinder(12.0, 28.0, 24), [100, 205, 160]),
            _ => (format!("Sphere {idx}"), mesh_sphere(13.0, 12, 18), [242, 182, 82]),
        };
        self.parts.push(CadPart {
            id,
            name,
            pos: V3::new(offset_x, 14.0, 0.0),
            rot_deg: V3::ZERO,
            scale: V3::ONE,
            color: col,
            visible: true,
            vertices: v,
            triangles: t,
            mesh_rev: 0,
            cached_metrics: None,
        });
        self.selected_id = Some(id);
        self.status_msg = format!("Added {kind} primitive");
    }

    fn duplicate_selected(&mut self) {
        if let Some(sid) = self.selected_id {
            if let Some(orig) = self.parts.iter().find(|p| p.id == sid).cloned() {
                let id = self.alloc_id();
                let mut copy = orig;
                copy.id = id;
                copy.name = format!("{} Copy", copy.name);
                copy.pos.x += 18.0;
                self.parts.push(copy);
                self.selected_id = Some(id);
                self.status_msg = "Duplicated part".into();
            }
        }
    }

    fn mirror_selected(&mut self) {
        if let Some(sid) = self.selected_id {
            if let Some(part) = self.parts.iter_mut().find(|p| p.id == sid) {
                part.pos.x = -part.pos.x;
                for v in &mut part.vertices {
                    v.x = -v.x;
                }
                for tri in &mut part.triangles {
                    tri.swap(1, 2);
                }
                part.invalidate_metrics();
                self.status_msg = format!("Mirrored '{}' across YZ plane", part.name);
            }
        }
    }

    fn delete_selected(&mut self) {
        if let Some(sid) = self.selected_id.take() {
            self.parts.retain(|p| p.id != sid);
            self.selected_id = self.parts.first().map(|p| p.id);
            self.status_msg = "Deleted part".into();
        }
    }

    fn import_stl_or_obj(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("3D Mesh (GLB, STL, OBJ)", &["glb", "stl", "obj"])
            .pick_file()
        else {
            return;
        };
        self.load_mesh_path(&path, false);
    }

    fn load_mesh_path(&mut self, path: &std::path::Path, replace_scene: bool) {
        let Ok(bytes) = std::fs::read(path) else {
            self.status_msg = "Failed to read mesh file".into();
            return;
        };
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if ext == "glb" {
            match parse_glb_parts(&bytes) {
                Ok(glb_parts) if !glb_parts.is_empty() => {
                    if replace_scene {
                        self.parts.clear();
                    }
                    let mut total_tris = 0usize;
                    let mut first_id = None;
                    for (pname, color, verts, tris) in glb_parts {
                        let id = self.alloc_id();
                        if first_id.is_none() {
                            first_id = Some(id);
                        }
                        total_tris += tris.len();
                        self.parts.push(CadPart {
                            id,
                            name: pname,
                            pos: V3::ZERO,
                            rot_deg: V3::ZERO,
                            scale: V3::ONE,
                            color,
                            visible: true,
                            vertices: verts,
                            triangles: tris,
                            mesh_rev: 0,
                            cached_metrics: None,
                        });
                    }
                    self.selected_id = first_id;
                    self.auto_frame_scene();
                    self.status_msg = format!(
                        "Loaded {} part(s) ({} tris) from {}",
                        self.parts.len(),
                        total_tris,
                        path.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
                Ok(_) => self.status_msg = "GLB contained 0 mesh parts".into(),
                Err(e) => self.status_msg = format!("GLB import failed: {e}"),
            }
            return;
        }
        let parsed = if ext == "obj" {
            parse_obj(&String::from_utf8_lossy(&bytes))
        } else {
            parse_stl(&bytes)
        };
        match parsed {
            Ok((mut verts, tris)) if !tris.is_empty() => {
                if replace_scene {
                    self.parts.clear();
                }
                let mut mn = V3::new(f32::MAX, f32::MAX, f32::MAX);
                let mut mx = V3::new(f32::MIN, f32::MIN, f32::MIN);
                for &v in &verts {
                    mn.x = mn.x.min(v.x);
                    mn.y = mn.y.min(v.y);
                    mn.z = mn.z.min(v.z);
                    mx.x = mx.x.max(v.x);
                    mx.y = mx.y.max(v.y);
                    mx.z = mx.z.max(v.z);
                }
                let mid = mn.add(mx).scale(0.5);
                let span = mx.sub(mn);
                let max_dim = span.x.max(span.y).max(span.z).max(1e-4);
                let auto_scale = if max_dim < 2.0 || max_dim > 400.0 { 45.0 / max_dim } else { 1.0 };
                for v in &mut verts {
                    *v = v.sub(mid).scale(auto_scale);
                }
                let id = self.alloc_id();
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Imported Mesh")
                    .to_string();
                let tri_count = tris.len();
                self.parts.push(CadPart {
                    id,
                    name: name.clone(),
                    pos: V3::new(0.0, (span.y * auto_scale * 0.5).max(8.0), 0.0),
                    rot_deg: V3::ZERO,
                    scale: V3::ONE,
                    color: [140, 188, 250],
                    visible: true,
                    vertices: verts,
                    triangles: tris,
                    mesh_rev: 0,
                    cached_metrics: None,
                });
                self.selected_id = Some(id);
                self.status_msg = format!("Imported '{name}' ({tri_count} triangles)");
            }
            Ok(_) => self.status_msg = "Mesh contained 0 triangles".into(),
            Err(e) => self.status_msg = format!("Import failed: {e}"),
        }
    }

    fn auto_frame_scene(&mut self) {
        let mut mn = V3::new(f32::MAX, f32::MAX, f32::MAX);
        let mut mx = V3::new(f32::MIN, f32::MIN, f32::MIN);
        let mut any = false;
        for part in &self.parts {
            if !part.visible || part.vertices.is_empty() {
                continue;
            }
            let (pmn, pmx) = part.world_bounds();
            mn.x = mn.x.min(pmn.x);
            mn.y = mn.y.min(pmn.y);
            mn.z = mn.z.min(pmn.z);
            mx.x = mx.x.max(pmx.x);
            mx.y = mx.y.max(pmx.y);
            mx.z = mx.z.max(pmx.z);
            any = true;
        }
        if any {
            self.target = mn.add(mx).scale(0.5);
            let span = mx.sub(mn).len().max(12.0);
            self.distance = (span * 1.85).clamp(25.0, 850.0);
        }
    }

    fn find_sculta_bin() -> Option<std::path::PathBuf> {
        let bin_name = if cfg!(windows) { "sculta.exe" } else { "sculta" };
        let home_cand = jac_core::config::jac_home_dir().join("bin").join(bin_name);
        if home_cand.is_file() {
            return Some(home_cand);
        }
        std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|d| d.join(bin_name))
                .find(|p| p.is_file())
        })
    }

    fn eval_sculta_live(&mut self, export_ext: Option<&str>) {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let Some(sculta_bin) = Self::find_sculta_bin() else {
            self.status_msg = "sculta not found in ~/.jac/bin/".into();
            return;
        };
        let out_dir = jac_core::config::jac_home_dir().join("cad_out");
        let _ = std::fs::create_dir_all(&out_dir);
        let target_path = if let Some(ext) = export_ext {
            let Some(p) = rfd::FileDialog::new()
                .set_directory(&out_dir)
                .set_file_name(format!("sculta_part.{ext}"))
                .add_filter(ext.to_uppercase(), &[ext])
                .save_file()
            else {
                return;
            };
            p
        } else {
            out_dir.join("jac_live_preview.glb")
        };

        let t0 = std::time::Instant::now();
        let mut child = match Command::new(&sculta_bin)
            .args(["eval", "--strict", "--scene", "--out"])
            .arg(&target_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                self.status_msg = format!("Failed running sculta: {e}");
                return;
            }
        };
        if let Some(mut sin) = child.stdin.take() {
            let _ = sin.write_all(self.sculta_code.as_bytes());
        }
        match child.wait_with_output() {
            Ok(out) if out.status.success() => {
                let ms = t0.elapsed().as_secs_f32() * 1000.0;
                if export_ext.is_some() {
                    self.status_msg = format!(
                        "Exported {} in {:.1} ms (WT=ok)",
                        target_path.file_name().unwrap_or_default().to_string_lossy(),
                        ms
                    );
                } else {
                    self.load_mesh_path(&target_path, true);
                    let first_line = String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .next()
                        .unwrap_or("WT=ok")
                        .to_string();
                    self.status_msg = format!("Sculta {first_line} ({ms:.1} ms total)");
                }
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let fb = String::from_utf8_lossy(&out.stdout).trim().to_string();
                self.status_msg = if !err.is_empty() { err } else { fb };
            }
            Err(e) => self.status_msg = format!("Sculta wait error: {e}"),
        }
    }

    fn export_ascii_stl(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_file_name("jac_cad_export.stl")
            .add_filter("ASCII STL", &["stl"])
            .save_file()
        else {
            return;
        };
        let mut out = String::from("solid jac_cad_assembly\n");
        let mut count = 0usize;
        for part in &self.parts {
            if !part.visible {
                continue;
            }
            for &[a, b, c] in &part.triangles {
                if a < part.vertices.len() && b < part.vertices.len() && c < part.vertices.len() {
                    let va = part.transform_point(part.vertices[a]);
                    let vb = part.transform_point(part.vertices[b]);
                    let vc = part.transform_point(part.vertices[c]);
                    let n = vb.sub(va).cross(vc.sub(va)).norm();
                    out.push_str(&format!(
                        "  facet normal {:.6} {:.6} {:.6}\n    outer loop\n      vertex {:.6} {:.6} {:.6}\n      vertex {:.6} {:.6} {:.6}\n      vertex {:.6} {:.6} {:.6}\n    endloop\n  endfacet\n",
                        n.x, n.y, n.z, va.x, va.y, va.z, vb.x, vb.y, vb.z, vc.x, vc.y, vc.z
                    ));
                    count += 1;
                }
            }
        }
        out.push_str("endsolid jac_cad_assembly\n");
        match std::fs::write(&path, out) {
            Ok(_) => self.status_msg = format!("Exported {count} facets to {}", path.file_name().unwrap_or_default().to_string_lossy()),
            Err(e) => self.status_msg = format!("Export failed: {e}"),
        }
    }

    fn sync_server(&mut self, egui_ctx: egui::Context, push: bool) {
        if self.syncing {
            return;
        }
        self.syncing = true;
        self.status_msg = if push { "Pushing CAD scene to :5050..." } else { "Syncing CAD scene from :5050..." }.into();
        let tx = self.sync_tx.clone();
        let body = if push {
            serde_json::to_string(&CadScenePayload { parts: self.parts.clone() }).ok()
        } else {
            None
        };
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build();
            let msg = match rt {
                Ok(rt) => rt.block_on(async move {
                    let Ok(client) = reqwest::Client::builder().timeout(std::time::Duration::from_secs(4)).build() else {
                        return CadSyncMsg::Status("HTTP init failed".into());
                    };
                    if let Some(json) = body {
                        match client
                            .post("http://127.0.0.1:5050/api/scene")
                            .header("Content-Type", "application/json")
                            .body(json)
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => CadSyncMsg::Status("Pushed scene to :5050".into()),
                            Ok(r) => CadSyncMsg::Status(format!(":5050 POST {}", r.status())),
                            Err(_) => CadSyncMsg::Status("Offline (:5050 not running) — local viewport active".into()),
                        }
                    } else {
                        match client.get("http://127.0.0.1:5050/api/scene").send().await {
                            Ok(r) if r.status().is_success() => match r.json::<CadScenePayload>().await {
                                Ok(p) => CadSyncMsg::Loaded(p.parts, "Synced CAD scene from :5050".into()),
                                Err(e) => CadSyncMsg::Status(format!(":5050 JSON parse error: {e}")),
                            },
                            Ok(r) => CadSyncMsg::Status(format!(":5050 returned {}", r.status())),
                            Err(_) => CadSyncMsg::Status("Offline (:5050 not running) — local viewport active".into()),
                        }
                    }
                }),
                Err(e) => CadSyncMsg::Status(format!("Runtime err: {e}")),
            };
            let _ = tx.send(msg);
            egui_ctx.request_repaint();
        });
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        let pal = ctx.pal;

        while let Ok(msg) = self.sync_rx.try_recv() {
            self.syncing = false;
            match msg {
                CadSyncMsg::Loaded(parts, st) => {
                    self.next_id = parts.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                    self.parts = parts;
                    self.selected_id = self.parts.first().map(|p| p.id);
                    self.status_msg = st;
                }
                CadSyncMsg::Status(st) => self.status_msg = st,
            }
        }

        // Keyboard shortcuts
        if !ui.ctx().wants_keyboard_input() {
            if ui.input(|i| i.key_pressed(Key::G)) {
                self.tool = CadTool::Move;
            }
            if ui.input(|i| i.key_pressed(Key::R)) {
                self.tool = CadTool::Rotate;
            }
            if ui.input(|i| i.key_pressed(Key::S)) {
                self.tool = CadTool::Scale;
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.tool = CadTool::Select;
            }
            if ui.input(|i| i.key_pressed(Key::Delete)) {
                self.delete_selected();
            }
        }

        // Top bar
        egui::Frame::NONE
            .fill(pal.chrome)
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("3D CAD").strong().color(pal.accent).size(12.0));
                    ui.separator();
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("⚡ Eval Sculta").strong().color(Color32::WHITE).size(11.5),
                            )
                            .fill(pal.accent),
                        )
                        .clicked()
                    {
                        self.eval_sculta_live(None);
                    }
                    if ui.button("Export STEP").clicked() {
                        self.eval_sculta_live(Some("step"));
                    }
                    if ui.button("Export 3MF").clicked() {
                        self.eval_sculta_live(Some("3mf"));
                    }
                    ui.separator();
                    if ui.button("Import GLB/STL/OBJ").clicked() {
                        self.import_stl_or_obj();
                    }
                    if ui.button("Export ASCII STL").clicked() {
                        self.export_ascii_stl();
                    }
                    ui.separator();
                    if ui.add_enabled(!self.syncing, egui::Button::new("↻ :5050")).clicked() {
                        self.sync_server(ui.ctx().clone(), false);
                    }
                    if ui.add_enabled(!self.syncing, egui::Button::new("↑ Push")).clicked() {
                        self.sync_server(ui.ctx().clone(), true);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(&self.status_msg).size(10.5).color(pal.dim));
                    });
                });
            });

        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, pal.border),
        );

        let avail = ui.available_rect_before_wrap();
        let max_lw = (avail.width() * 0.28).clamp(96.0, 280.0);
        let max_rw = (avail.width() * 0.45).clamp(180.0, 520.0);
        let mut left_w = jac_ui::splitter::load_split(ui, "cad_left_w", 114.0, 96.0, max_lw);
        let mut right_w = jac_ui::splitter::load_split(ui, "cad_right_w", 252.0, 180.0, max_rw);
        let left_rect = Rect::from_min_max(avail.min, Pos2::new(avail.min.x + left_w, avail.max.y));
        let right_rect = Rect::from_min_max(Pos2::new(avail.max.x - right_w, avail.min.y), avail.max);
        let vp_rect = Rect::from_min_max(Pos2::new(left_rect.max.x, avail.min.y), Pos2::new(right_rect.min.x, avail.max.y));

        // Left tool sidebar
        ui.painter().rect_filled(left_rect, CornerRadius::ZERO, pal.chrome);
        let mut left_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(left_rect.shrink2(Vec2::new(6.0, 6.0)))
                .layout(egui::Layout::top_down_justified(egui::Align::LEFT)),
        );
        self.paint_left_tools(&mut left_ui, pal);

        // Center 3D viewport
        let resp = ui.allocate_rect(vp_rect, Sense::click_and_drag());
        self.handle_viewport_input(ui, vp_rect, &resp);
        self.paint_viewport(ui.painter_at(vp_rect), vp_rect, pal);

        // Right parts list & inspector
        ui.painter().rect_filled(right_rect, CornerRadius::ZERO, pal.chrome);
        let mut right_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(right_rect.shrink2(Vec2::new(8.0, 6.0)))
                .layout(egui::Layout::top_down(egui::Align::LEFT)),
        );
        self.paint_parts_sidebar(&mut right_ui, pal);

        if jac_ui::splitter::v_splitter(
            ui,
            "cad_left_split",
            left_rect.max.x,
            left_rect.y_range(),
            &mut left_w,
            114.0,
            96.0,
            max_lw,
            false,
            pal,
        ) {
            jac_ui::splitter::store_split(ui, "cad_left_w", left_w);
        }
        if jac_ui::splitter::v_splitter(
            ui,
            "cad_right_split",
            right_rect.min.x,
            right_rect.y_range(),
            &mut right_w,
            252.0,
            180.0,
            max_rw,
            true,
            pal,
        ) {
            jac_ui::splitter::store_split(ui, "cad_right_w", right_w);
        }
    }

    fn paint_left_tools(&mut self, ui: &mut Ui, pal: &jac_ui::theme::JacPalette) {
        ScrollArea::vertical().id_salt("cad_tools_scroll").show(ui, |ui| {
            ui.label(RichText::new("TRANSFORM").size(9.5).strong().color(pal.dim));
            for (tool, lbl) in [
                (CadTool::Select, "Select"),
                (CadTool::Move, "Move (G)"),
                (CadTool::Rotate, "Rotate (R)"),
                (CadTool::Scale, "Scale (S)"),
            ] {
                let active = self.tool == tool;
                if ui
                    .add(
                        egui::Button::new(RichText::new(lbl).size(11.0).color(if active { Color32::WHITE } else { pal.fg }))
                            .fill(if active { pal.accent } else { pal.surface })
                            .corner_radius(CornerRadius::same(5)),
                    )
                    .clicked()
                {
                    self.tool = tool;
                }
            }

            ui.add_space(6.0);
            ui.label(RichText::new("PRIMITIVES").size(9.5).strong().color(pal.dim));
            if ui.button("+ Box").clicked() {
                self.add_primitive("box");
            }
            if ui.button("+ Cylinder").clicked() {
                self.add_primitive("cyl");
            }
            if ui.button("+ Sphere").clicked() {
                self.add_primitive("sph");
            }

            ui.add_space(6.0);
            ui.label(RichText::new("OPERATIONS").size(9.5).strong().color(pal.dim));
            if ui.button("Duplicate").clicked() {
                self.duplicate_selected();
            }
            if ui.button("Mirror X").clicked() {
                self.mirror_selected();
            }
            if ui.button("Delete").clicked() {
                self.delete_selected();
            }
            if ui.button("Reset").clicked() {
                self.parts = sample_assembly();
                self.next_id = self.parts.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                self.selected_id = Some(1);
                self.yaw = 0.72;
                self.pitch = 0.46;
                self.distance = 155.0;
                self.target = V3::new(0.0, 14.0, 0.0);
                self.status_msg = "Reset assembly & camera".into();
            }

            ui.add_space(6.0);
            ui.label(RichText::new("SHADING").size(9.5).strong().color(pal.dim));
            if ui.selectable_label(self.wireframe_only, "Wireframe").clicked() {
                self.wireframe_only = !self.wireframe_only;
            }
            if ui.selectable_label(self.show_edges, "Edge Overlay").clicked() {
                self.show_edges = !self.show_edges;
            }
        });
    }

    fn handle_viewport_input(&mut self, ui: &Ui, rect: Rect, resp: &egui::Response) {
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.1 {
                self.distance = (self.distance * (1.0 - scroll * 0.0028)).clamp(20.0, 900.0);
            }
        }

        let shift = ui.input(|i| i.modifiers.shift);
        let cam = Camera::from_orbit(self.yaw, self.pitch, self.distance, self.target, rect);

        // Pan on middle drag or Shift + drag
        if resp.dragged_by(PointerButton::Middle) || (shift && resp.dragged_by(PointerButton::Primary)) {
            let d = resp.drag_delta();
            let scale = self.distance * 0.0014;
            self.target = self
                .target
                .sub(cam.right.scale(d.x * scale))
                .add(cam.up.scale(d.y * scale));
            return;
        }

        // Right drag always orbits
        if resp.dragged_by(PointerButton::Secondary) {
            let d = resp.drag_delta();
            self.yaw -= d.x * 0.008;
            self.pitch = (self.pitch + d.y * 0.008).clamp(-1.48, 1.48);
            return;
        }

        // Primary drag: transform selected part in Move/Rotate/Scale mode, or orbit in Select mode
        if resp.dragged_by(PointerButton::Primary) {
            let d = resp.drag_delta();
            match self.tool {
                CadTool::Select => {
                    self.yaw -= d.x * 0.008;
                    self.pitch = (self.pitch + d.y * 0.008).clamp(-1.48, 1.48);
                }
                CadTool::Move => {
                    if let Some(sid) = self.selected_id {
                        let s = self.distance * 0.0016;
                        let delta = cam.right.scale(d.x * s).sub(cam.up.scale(d.y * s));
                        if let Some(p) = self.parts.iter_mut().find(|p| p.id == sid) {
                            p.pos = p.pos.add(delta);
                        }
                    }
                }
                CadTool::Rotate => {
                    if let Some(sid) = self.selected_id {
                        if let Some(p) = self.parts.iter_mut().find(|p| p.id == sid) {
                            p.rot_deg.y = (p.rot_deg.y + d.x * 0.65) % 360.0;
                            p.rot_deg.x = (p.rot_deg.x + d.y * 0.65) % 360.0;
                        }
                    }
                }
                CadTool::Scale => {
                    if let Some(sid) = self.selected_id {
                        let factor = (1.0 + (d.x - d.y) * 0.006).clamp(0.85, 1.15);
                        if let Some(p) = self.parts.iter_mut().find(|p| p.id == sid) {
                            p.scale.x = (p.scale.x * factor).clamp(0.1, 10.0);
                            p.scale.y = (p.scale.y * factor).clamp(0.1, 10.0);
                            p.scale.z = (p.scale.z * factor).clamp(0.1, 10.0);
                        }
                    }
                }
            }
        }

        // Click to pick part in viewport
        if resp.clicked_by(PointerButton::Primary) {
            if let Some(click) = resp.interact_pointer_pos() {
                let mut best: Option<(f32, u32)> = None;
                for part in &self.parts {
                    if !part.visible {
                        continue;
                    }
                    for &[a, b, c] in &part.triangles {
                        if a < part.vertices.len() && b < part.vertices.len() && c < part.vertices.len() {
                            let Some((pa, za)) = cam.project(part.transform_point(part.vertices[a])) else { continue; };
                            let Some((pb, zb)) = cam.project(part.transform_point(part.vertices[b])) else { continue; };
                            let Some((pc, zc)) = cam.project(part.transform_point(part.vertices[c])) else { continue; };
                            if point_in_tri(click, pa, pb, pc) {
                                let z = (za + zb + zc) / 3.0;
                                if best.map_or(true, |b| z < b.0) {
                                    best = Some((z, part.id));
                                }
                            }
                        }
                    }
                }
                if let Some((_, pid)) = best {
                    self.selected_id = Some(pid);
                }
            }
        }
    }

    fn paint_viewport(&self, p: Painter, rect: Rect, pal: &jac_ui::theme::JacPalette) {
        let vp_bg = if pal.is_light {
            Color32::from_rgb(236, 240, 246)
        } else {
            Color32::from_rgb(13, 16, 22)
        };
        p.rect_filled(rect, CornerRadius::ZERO, vp_bg);

        let cam = Camera::from_orbit(self.yaw, self.pitch, self.distance, self.target, rect);

        // Ground XZ grid
        let extent = 100;
        let step = 10;
        let minor_c = if pal.is_light {
            Color32::from_rgba_unmultiplied(80, 95, 115, 42)
        } else {
            Color32::from_rgba_unmultiplied(120, 140, 170, 32)
        };
        let major_c = if pal.is_light {
            Color32::from_rgba_unmultiplied(60, 75, 95, 78)
        } else {
            Color32::from_rgba_unmultiplied(130, 155, 190, 62)
        };
        let mut g = -extent;
        while g <= extent {
            let gf = g as f32;
            let col = if g == 0 {
                Color32::from_rgba_unmultiplied(76, 138, 245, 155)
            } else if g % 50 == 0 {
                major_c
            } else {
                minor_c
            };
            if let (Some((a, _)), Some((b, _))) = (
                cam.project(V3::new(gf, 0.0, -extent as f32)),
                cam.project(V3::new(gf, 0.0, extent as f32)),
            ) {
                p.line_segment([a, b], Stroke::new(if g == 0 { 1.4 } else { 1.0 }, col));
            }
            let col_x = if g == 0 {
                Color32::from_rgba_unmultiplied(235, 86, 86, 155)
            } else if g % 50 == 0 {
                major_c
            } else {
                minor_c
            };
            if let (Some((a, _)), Some((b, _))) = (
                cam.project(V3::new(-extent as f32, 0.0, gf)),
                cam.project(V3::new(extent as f32, 0.0, gf)),
            ) {
                p.line_segment([a, b], Stroke::new(if g == 0 { 1.4 } else { 1.0 }, col_x));
            }
            g += step;
        }

        // Gather all projected triangles for painter's depth sort
        struct DrawTri {
            z: f32,
            pts: [Pos2; 3],
            fill: Color32,
            edge: Color32,
        }

        let key_light = V3::new(0.55, 0.82, 0.42).norm();
        let fill_light = V3::new(-0.6, 0.35, -0.5).norm();
        let mut draw_list: Vec<DrawTri> = Vec::with_capacity(512);

        for part in &self.parts {
            if !part.visible {
                continue;
            }
            let is_sel = self.selected_id == Some(part.id);
            let world_verts: Vec<V3> = part.vertices.iter().map(|&v| part.transform_point(v)).collect();
            let base = part.color;

            for &[a, b, c] in &part.triangles {
                if a >= world_verts.len() || b >= world_verts.len() || c >= world_verts.len() {
                    continue;
                }
                let wa = world_verts[a];
                let wb = world_verts[b];
                let wc = world_verts[c];
                let normal = wb.sub(wa).cross(wc.sub(wa)).norm();

                // Back-face culling when solid shading
                let view_dir = cam.eye.sub(wa);
                if !self.wireframe_only && normal.dot(view_dir) <= 0.0 {
                    continue;
                }

                let Some((pa, za)) = cam.project(wa) else { continue; };
                let Some((pb, zb)) = cam.project(wb) else { continue; };
                let Some((pc, zc)) = cam.project(wc) else { continue; };

                let diff1 = normal.dot(key_light).max(0.0);
                let diff2 = normal.dot(fill_light).max(0.0) * 0.25;
                let half_v = key_light.add(view_dir.norm()).norm();
                let spec = normal.dot(half_v).max(0.0).powf(24.0) * 0.22;
                let lit = (0.28 + diff1 * 0.66 + diff2).clamp(0.22, 1.05);

                let r = ((base[0] as f32 * lit) + spec * 255.0).clamp(0.0, 255.0) as u8;
                let g = ((base[1] as f32 * lit) + spec * 255.0).clamp(0.0, 255.0) as u8;
                let b_c = ((base[2] as f32 * lit) + spec * 255.0).clamp(0.0, 255.0) as u8;

                let edge = if is_sel {
                    Color32::from_rgba_unmultiplied(255, 214, 92, if self.wireframe_only { 240 } else { 155 })
                } else {
                    Color32::from_rgba_unmultiplied(15, 22, 34, if self.wireframe_only { 200 } else { 95 })
                };
                draw_list.push(DrawTri {
                    z: (za + zb + zc) / 3.0,
                    pts: [pa, pb, pc],
                    fill: Color32::from_rgb(r, g, b_c),
                    edge,
                });
            }
        }

        // Far-to-near painter sort
        draw_list.sort_by(|a, b| b.z.total_cmp(&a.z));

        if self.wireframe_only {
            for tri in &draw_list {
                let s = Stroke::new(1.1, tri.fill);
                p.line_segment([tri.pts[0], tri.pts[1]], s);
                p.line_segment([tri.pts[1], tri.pts[2]], s);
                p.line_segment([tri.pts[2], tri.pts[0]], s);
            }
        } else {
            let mut mesh = egui::Mesh::default();
            mesh.vertices.reserve(draw_list.len() * 3);
            mesh.indices.reserve(draw_list.len() * 3);
            for tri in &draw_list {
                let base = mesh.vertices.len() as u32;
                for &pt in &tri.pts {
                    mesh.vertices.push(egui::epaint::Vertex {
                        pos: pt,
                        uv: egui::epaint::WHITE_UV,
                        color: tri.fill,
                    });
                }
                mesh.indices.push(base);
                mesh.indices.push(base + 1);
                mesh.indices.push(base + 2);
            }
            if !mesh.indices.is_empty() {
                p.add(Shape::mesh(mesh));
            }
            if self.show_edges {
                for tri in &draw_list {
                    let s = Stroke::new(0.65, tri.edge);
                    p.line_segment([tri.pts[0], tri.pts[1]], s);
                    p.line_segment([tri.pts[1], tri.pts[2]], s);
                    p.line_segment([tri.pts[2], tri.pts[0]], s);
                }
            }
        }

        // XYZ orientation triad gizmo in bottom-left
        let gizmo_c = Pos2::new(rect.min.x + 42.0, rect.max.y - 42.0);
        p.circle_filled(gizmo_c, 30.0, Color32::from_rgba_unmultiplied(16, 20, 28, 175));
        p.circle_stroke(gizmo_c, 30.0, Stroke::new(1.0, pal.border_strong));
        let axes = [
            (V3::new(1.0, 0.0, 0.0), Color32::from_rgb(240, 88, 88), "X"),
            (V3::new(0.0, 1.0, 0.0), Color32::from_rgb(88, 212, 118), "Y"),
            (V3::new(0.0, 0.0, 1.0), Color32::from_rgb(86, 154, 250), "Z"),
        ];
        for (axis, col, lbl) in axes {
            let sx = axis.dot(cam.right) * 21.0;
            let sy = -axis.dot(cam.up) * 21.0;
            let end = gizmo_c + Vec2::new(sx, sy);
            p.line_segment([gizmo_c, end], Stroke::new(2.0, col));
            p.text(end + Vec2::new(sx, sy).normalized() * 6.0, Align2::CENTER_CENTER, lbl, FontId::monospace(9.5), col);
        }

        // Top-left viewport HUD badge
        let total_tris: usize = self.parts.iter().filter(|p| p.visible).map(|p| p.triangles.len()).sum();
        p.text(
            rect.left_top() + Vec2::new(10.0, 8.0),
            Align2::LEFT_TOP,
            format!("Tool: {:?} · {} parts · {} tris", self.tool, self.parts.len(), total_tris),
            FontId::monospace(10.5),
            pal.dim,
        );
    }

    fn paint_parts_sidebar(&mut self, ui: &mut Ui, pal: &jac_ui::theme::JacPalette) {
        ui.label(RichText::new(format!("PARTS LIST ({})", self.parts.len())).size(10.5).strong().color(pal.dim));
        ui.add_space(4.0);

        ScrollArea::vertical().id_salt("cad_parts_list").max_height(210.0).show(ui, |ui| {
            for part in &mut self.parts {
                let is_sel = self.selected_id == Some(part.id);
                let (dims, vol_mm3) = part.cached_metrics_mm();
                let vol_cm3 = vol_mm3 / 1000.0;
                egui::Frame::NONE
                    .fill(if is_sel { pal.accent.gamma_multiply(0.18) } else { pal.surface })
                    .stroke(Stroke::new(1.0, if is_sel { pal.accent } else { pal.border }))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(7, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut part.visible, "");
                            let sw = Color32::from_rgb(part.color[0], part.color[1], part.color[2]);
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            ui.painter().rect_filled(r, CornerRadius::same(2), sw);
                            if ui
                                .add(
                                    egui::Label::new(RichText::new(&part.name).strong().size(11.5))
                                        .sense(Sense::click()),
                                )
                                .clicked()
                            {
                                self.selected_id = Some(part.id);
                            }
                        });
                        ui.label(
                            RichText::new(format!(
                                "{:.1}×{:.1}×{:.1} mm  ·  {:.2} cm³",
                                dims.x, dims.y, dims.z, vol_cm3
                            ))
                            .monospace()
                            .size(9.8)
                            .color(pal.dim),
                        );
                    });
                ui.add_space(4.0);
            }
        });

        ui.separator();

        // Selected part transform inspector
        ScrollArea::vertical().id_salt("cad_inspector_scroll").show(ui, |ui| {
            if let Some(sid) = self.selected_id {
                if let Some(part) = self.parts.iter_mut().find(|p| p.id == sid) {
                    ui.label(RichText::new("TRANSFORM").size(10.5).strong().color(pal.accent));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Name").size(11.0).color(pal.dim));
                        ui.text_edit_singleline(&mut part.name);
                    });
                    ui.add_space(4.0);

                    egui::Grid::new("cad_xform_grid").num_columns(4).spacing([4.0, 4.0]).show(ui, |ui| {
                        ui.label(RichText::new("Pos").size(10.5).color(pal.dim));
                        ui.add(egui::DragValue::new(&mut part.pos.x).speed(0.5).prefix("X "));
                        ui.add(egui::DragValue::new(&mut part.pos.y).speed(0.5).prefix("Y "));
                        ui.add(egui::DragValue::new(&mut part.pos.z).speed(0.5).prefix("Z "));
                        ui.end_row();

                        ui.label(RichText::new("Rot°").size(10.5).color(pal.dim));
                        ui.add(egui::DragValue::new(&mut part.rot_deg.x).speed(1.0).prefix("X "));
                        ui.add(egui::DragValue::new(&mut part.rot_deg.y).speed(1.0).prefix("Y "));
                        ui.add(egui::DragValue::new(&mut part.rot_deg.z).speed(1.0).prefix("Z "));
                        ui.end_row();

                        ui.label(RichText::new("Scl").size(10.5).color(pal.dim));
                        ui.add(egui::DragValue::new(&mut part.scale.x).speed(0.05).range(0.05..=20.0).prefix("X "));
                        ui.add(egui::DragValue::new(&mut part.scale.y).speed(0.05).range(0.05..=20.0).prefix("Y "));
                        ui.add(egui::DragValue::new(&mut part.scale.z).speed(0.05).range(0.05..=20.0).prefix("Z "));
                        ui.end_row();
                    });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Color:").size(10.5).color(pal.dim));
                        for rgb in [
                            [96u8, 152, 232],
                            [110, 206, 165],
                            [168, 138, 242],
                            [242, 184, 78],
                            [232, 98, 108],
                            [185, 194, 208],
                        ] {
                            let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                            let (r, resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                            ui.painter().rect_filled(r, CornerRadius::same(4), c);
                            if part.color == rgb {
                                ui.painter().rect_stroke(r, CornerRadius::same(4), Stroke::new(1.5, Color32::WHITE), StrokeKind::Outside);
                            }
                            if resp.clicked() {
                                part.color = rgb;
                            }
                        }
                    });
                } else {
                    ui.label(RichText::new("Select a part to inspect transforms.").size(11.0).color(pal.dim));
                }
            } else {
                ui.label(RichText::new("Select a part to inspect transforms.").size(11.0).color(pal.dim));
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("SCULTA-PIPE B-REP").size(10.5).strong().color(pal.accent));
                if ui.small_button("⚡ Eval").clicked() {
                    self.eval_sculta_live(None);
                }
            });
            ui.add_space(3.0);
            ui.add(
                egui::TextEdit::multiline(&mut self.sculta_code)
                    .code_editor()
                    .desired_rows(9)
                    .desired_width(f32::INFINITY),
            );
        });
    }
}

fn parse_glb_parts(bytes: &[u8]) -> Result<Vec<(String, [u8; 3], Vec<V3>, Vec<[usize; 3]>)>, String> {
    if bytes.len() < 20 || &bytes[0..4] != b"glTF" {
        return Err("Invalid GLB magic header".into());
    }
    let mut off = 12usize;
    let mut gltf_val: Option<serde_json::Value> = None;
    let mut bin_slice: &[u8] = &[];
    while off + 8 <= bytes.len() {
        let clen = u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]) as usize;
        let ctype = u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]]);
        off += 8;
        if off + clen > bytes.len() {
            break;
        }
        let chunk = &bytes[off..off + clen];
        off += clen;
        if ctype == 0x4E4F534A {
            gltf_val = serde_json::from_slice(chunk).ok();
        } else if ctype == 0x004E4942 {
            bin_slice = chunk;
        }
    }
    let gltf = gltf_val.ok_or_else(|| "Missing GLB JSON chunk".to_string())?;
    let accessors = gltf.get("accessors").and_then(|x| x.as_array()).ok_or("No accessors")?;
    let bviews = gltf.get("bufferViews").and_then(|x| x.as_array()).ok_or("No bufferViews")?;
    let meshes = gltf.get("meshes").and_then(|x| x.as_array()).ok_or("No meshes")?;
    let materials = gltf.get("materials").and_then(|x| x.as_array());
    let nodes = gltf.get("nodes").and_then(|x| x.as_array());

    let read_vec3 = |acc_idx: usize| -> Option<Vec<[f32; 3]>> {
        let acc = accessors.get(acc_idx)?;
        if acc.get("componentType")?.as_u64()? != 5126 || acc.get("type")?.as_str()? != "VEC3" {
            return None;
        }
        let count = acc.get("count")?.as_u64()? as usize;
        let bv = bviews.get(acc.get("bufferView")?.as_u64()? as usize)?;
        let base = (bv.get("byteOffset").and_then(|x| x.as_u64()).unwrap_or(0)
            + acc.get("byteOffset").and_then(|x| x.as_u64()).unwrap_or(0)) as usize;
        let stride = bv.get("byteStride").and_then(|x| x.as_u64()).unwrap_or(12) as usize;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let p = base + i * stride;
            if p + 12 > bin_slice.len() {
                break;
            }
            let x = f32::from_le_bytes([bin_slice[p], bin_slice[p + 1], bin_slice[p + 2], bin_slice[p + 3]]);
            let y = f32::from_le_bytes([bin_slice[p + 4], bin_slice[p + 5], bin_slice[p + 6], bin_slice[p + 7]]);
            let z = f32::from_le_bytes([bin_slice[p + 8], bin_slice[p + 9], bin_slice[p + 10], bin_slice[p + 11]]);
            out.push([x, y, z]);
        }
        Some(out)
    };

    let read_indices = |acc_idx: usize| -> Option<Vec<usize>> {
        let acc = accessors.get(acc_idx)?;
        let ctype = acc.get("componentType")?.as_u64()?;
        let count = acc.get("count")?.as_u64()? as usize;
        let bv = bviews.get(acc.get("bufferView")?.as_u64()? as usize)?;
        let base = (bv.get("byteOffset").and_then(|x| x.as_u64()).unwrap_or(0)
            + acc.get("byteOffset").and_then(|x| x.as_u64()).unwrap_or(0)) as usize;
        let elem_sz = match ctype {
            5121 => 1usize,
            5123 => 2usize,
            5125 => 4usize,
            _ => return None,
        };
        let stride = bv.get("byteStride").and_then(|x| x.as_u64()).unwrap_or(elem_sz as u64) as usize;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let p = base + i * stride;
            if p + elem_sz > bin_slice.len() {
                break;
            }
            let idx = match ctype {
                5121 => bin_slice[p] as usize,
                5123 => u16::from_le_bytes([bin_slice[p], bin_slice[p + 1]]) as usize,
                _ => u32::from_le_bytes([bin_slice[p], bin_slice[p + 1], bin_slice[p + 2], bin_slice[p + 3]]) as usize,
            };
            out.push(idx);
        }
        Some(out)
    };

    let mut out_parts = Vec::new();
    let iter_len = nodes.map_or(meshes.len(), |n| n.len());
    for i in 0..iter_len {
        let (mesh_idx, part_name, tx) = if let Some(nds) = nodes {
            let nd = &nds[i];
            let Some(mi) = nd.get("mesh").and_then(|x| x.as_u64()) else { continue; };
            let name = nd
                .get("name")
                .and_then(|x| x.as_str())
                .or_else(|| meshes.get(mi as usize).and_then(|m| m.get("name")).and_then(|x| x.as_str()))
                .unwrap_or("Part")
                .to_string();
            let tr = nd
                .get("translation")
                .and_then(|x| x.as_array())
                .map(|a| {
                    [
                        a.first().and_then(|v| v.as_f64()).unwrap_or(0.0) as f32,
                        a.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32,
                        a.get(2).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32,
                    ]
                })
                .unwrap_or([0.0, 0.0, 0.0]);
            (mi as usize, name, tr)
        } else {
            let name = meshes[i].get("name").and_then(|x| x.as_str()).unwrap_or("Part").to_string();
            (i, name, [0.0, 0.0, 0.0])
        };
        let Some(mesh) = meshes.get(mesh_idx) else { continue; };
        let Some(prims) = mesh.get("primitives").and_then(|x| x.as_array()) else { continue; };
        for (pi, prim) in prims.iter().enumerate() {
            let Some(pos_idx) = prim.pointer("/attributes/POSITION").and_then(|x| x.as_u64()) else { continue; };
            let Some(raw_pos) = read_vec3(pos_idx as usize) else { continue; };
            // Convert glTF/Sculta coordinates into CadPanel Y-up mm coordinates
            let mut verts: Vec<V3> = raw_pos
                .into_iter()
                .map(|p| V3::new(p[0] + tx[0], p[1] + tx[1], p[2] + tx[2]))
                .collect();
            let mut mn = V3::new(f32::MAX, f32::MAX, f32::MAX);
            let mut mx = V3::new(f32::MIN, f32::MIN, f32::MIN);
            for &v in &verts {
                mn.x = mn.x.min(v.x);
                mn.y = mn.y.min(v.y);
                mn.z = mn.z.min(v.z);
                mx.x = mx.x.max(v.x);
                mx.y = mx.y.max(v.y);
                mx.z = mx.z.max(v.z);
            }
            let max_dim = mx.sub(mn).x.max(mx.sub(mn).y).max(mx.sub(mn).z);
            if max_dim > 0.0 && max_dim < 1.5 {
                // Convert meters -> mm automatically when small unitless/meter GLB is loaded
                for v in &mut verts {
                    *v = v.scale(1000.0);
                }
            }
            let indices = prim
                .get("indices")
                .and_then(|x| x.as_u64())
                .and_then(|id| read_indices(id as usize))
                .unwrap_or_else(|| (0..verts.len()).collect());
            let mut tris = Vec::with_capacity(indices.len() / 3);
            for tri in indices.chunks_exact(3) {
                tris.push([tri[0], tri[1], tri[2]]);
            }
            let mut rgb = [110u8, 168, 238];
            if let (Some(mats), Some(mi)) = (materials, prim.get("material").and_then(|x| x.as_u64())) {
                if let Some(bf) = mats
                    .get(mi as usize)
                    .and_then(|m| m.pointer("/pbrMetallicRoughness/baseColorFactor"))
                    .and_then(|x| x.as_array())
                {
                    if bf.len() >= 3 {
                        rgb = [
                            (bf[0].as_f64().unwrap_or(0.5) * 255.0).clamp(0.0, 255.0) as u8,
                            (bf[1].as_f64().unwrap_or(0.65) * 255.0).clamp(0.0, 255.0) as u8,
                            (bf[2].as_f64().unwrap_or(0.85) * 255.0).clamp(0.0, 255.0) as u8,
                        ];
                    }
                }
            }
            let label = if prims.len() > 1 {
                format!("{part_name} #{}", pi + 1)
            } else {
                part_name.clone()
            };
            if !tris.is_empty() {
                out_parts.push((label, rgb, verts, tris));
            }
        }
    }
    Ok(out_parts)
}

fn point_in_tri(p: Pos2, a: Pos2, b: Pos2, c: Pos2) -> bool {
    let sign = |p1: Pos2, p2: Pos2, p3: Pos2| (p1.x - p3.x) * (p2.y - p3.y) - (p2.x - p3.x) * (p1.y - p3.y);
    let d1 = sign(p, a, b);
    let d2 = sign(p, b, c);
    let d3 = sign(p, c, a);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

fn parse_stl(bytes: &[u8]) -> Result<(Vec<V3>, Vec<[usize; 3]>), String> {
    // Detect binary STL by exact expected length: 84 + tri_count * 50
    if bytes.len() >= 84 {
        let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        if 84usize.saturating_add(count.saturating_mul(50)) == bytes.len() && count > 0 {
            let mut verts = Vec::with_capacity(count * 3);
            let mut tris = Vec::with_capacity(count);
            for i in 0..count {
                let off = 84 + i * 50 + 12; // skip 12-byte normal
                let read_v = |o: usize| -> V3 {
                    let x = f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
                    let y = f32::from_le_bytes([bytes[o + 4], bytes[o + 5], bytes[o + 6], bytes[o + 7]]);
                    let z = f32::from_le_bytes([bytes[o + 8], bytes[o + 9], bytes[o + 10], bytes[o + 11]]);
                    V3::new(x, y, z)
                };
                let base = verts.len();
                verts.push(read_v(off));
                verts.push(read_v(off + 12));
                verts.push(read_v(off + 24));
                tris.push([base, base + 1, base + 2]);
            }
            return Ok((verts, tris));
        }
    }
    // ASCII STL fallback
    let text = String::from_utf8_lossy(bytes);
    let mut verts = Vec::new();
    let mut tris = Vec::new();
    let mut tri_buf = Vec::with_capacity(3);
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("vertex ") {
            let nums: Vec<f32> = rest.split_whitespace().filter_map(|w| w.parse::<f32>().ok()).collect();
            if nums.len() >= 3 {
                tri_buf.push(V3::new(nums[0], nums[1], nums[2]));
                if tri_buf.len() == 3 {
                    let base = verts.len();
                    verts.extend_from_slice(&tri_buf);
                    tris.push([base, base + 1, base + 2]);
                    tri_buf.clear();
                }
            }
        }
    }
    if tris.is_empty() {
        Err("Not a valid binary or ASCII STL".into())
    } else {
        Ok((verts, tris))
    }
}

fn parse_obj(text: &str) -> Result<(Vec<V3>, Vec<[usize; 3]>), String> {
    let mut verts = Vec::new();
    let mut tris = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("v ") {
            let nums: Vec<f32> = rest.split_whitespace().filter_map(|w| w.parse::<f32>().ok()).collect();
            if nums.len() >= 3 {
                verts.push(V3::new(nums[0], nums[1], nums[2]));
            }
        } else if let Some(rest) = t.strip_prefix("f ") {
            let idx: Vec<usize> = rest
                .split_whitespace()
                .filter_map(|tok| {
                    let first = tok.split('/').next()?;
                    let raw = first.parse::<isize>().ok()?;
                    if raw == 0 {
                        return None;
                    }
                    let resolved = if raw < 0 {
                        let idx = (verts.len() as isize).checked_add(raw)?;
                        if idx < 0 || (idx as usize) >= verts.len() {
                            return None;
                        }
                        idx as usize
                    } else {
                        let idx = (raw - 1) as usize;
                        if idx >= verts.len() {
                            return None;
                        }
                        idx
                    };
                    Some(resolved)
                })
                .collect();
            if idx.len() >= 3 {
                for k in 1..(idx.len() - 1) {
                    tris.push([idx[0], idx[k], idx[k + 1]]);
                }
            }
        }
    }
    if tris.is_empty() {
        Err("No valid faces found in OBJ".into())
    } else {
        Ok((verts, tris))
    }
}
