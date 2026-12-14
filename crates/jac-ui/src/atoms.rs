use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};
use std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomMotion {
    /// Actively working: fast 1.45s orbit + soft glowing halo.
    Active,
    /// Completed final assistant reply: calm 7.5s slow idle orbit, no bright glow.
    IdleOrbit,
    /// Settled past step: frozen calmly in place.
    Paused,
}

/// Paint a crisp 16px hydrogen atom timeline node (orbital ring + nucleus + electron).
pub fn paint_hydrogen_atom(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    color: Color32,
    bg_halo: Color32,
    motion: AtomMotion,
    time_sec: f64,
    phase_seed: f32,
) {
    // Clean halo cutout so the 1px vertical timeline rail never slices through the ring
    painter.circle_filled(center, radius + 3.0, bg_halo);

    let (alpha, ring_alpha, glow) = match motion {
        AtomMotion::Active => (1.0_f32, 0.56_f32, true),
        AtomMotion::IdleOrbit => (0.82_f32, 0.42_f32, false),
        AtomMotion::Paused => (0.58_f32, 0.34_f32, false),
    };

    if glow {
        painter.circle_filled(center, radius + 4.5, color.gamma_multiply(0.14));
        painter.circle_filled(center, radius + 2.0, color.gamma_multiply(0.10));
    }

    let c = color.gamma_multiply(alpha);
    let ring_c = color.gamma_multiply(ring_alpha);

    // Orbital ring
    painter.circle_stroke(center, radius, Stroke::new(1.35_f32, ring_c));

    // Nucleus
    painter.circle_filled(center, (radius * 0.27).max(1.8), c);

    // Orbiting electron
    let angle = match motion {
        AtomMotion::Active => ((time_sec as f32) / 1.45) * TAU + phase_seed,
        AtomMotion::IdleOrbit => ((time_sec as f32) / 7.5) * TAU + phase_seed,
        AtomMotion::Paused => -0.8 + phase_seed,
    };
    let ex = center.x + angle.cos() * radius;
    let ey = center.y + angle.sin() * radius;
    if glow {
        painter.circle_filled(Pos2::new(ex, ey), 3.4, color.gamma_multiply(0.28));
    }
    painter.circle_filled(Pos2::new(ex, ey), 1.9, c);
}

/// Velvet-smooth radial sapphire ambient spotlight behind the centered Hero & Composer.
pub fn paint_hero_ambient_glow(painter: &Painter, center: Pos2, accent: Color32, is_light: bool) {
    if is_light {
        return;
    }
    let steps = 28;
    let max_rx = 460.0_f32;
    let max_ry = 300.0_f32;
    let glow_col = Color32::from_rgb(
        ((accent.r() as f32) * 0.55) as u8,
        ((accent.g() as f32) * 0.62) as u8,
        ((accent.b() as f32) * 0.85) as u8,
    );
    for i in (1..=steps).rev() {
        let t = i as f32 / steps as f32;
        // Soft gaussian-like falloff with ultra-low per-layer alpha so 28 stacked layers blend seamlessly
        let falloff = (1.0 - t).powf(2.0);
        let alpha = (falloff * 0.020).clamp(0.0, 0.05);
        if alpha <= 0.0004 {
            continue;
        }
        let rx = max_rx * t;
        let ry = max_ry * t;
        let mut pts = Vec::with_capacity(48);
        for k in 0..48 {
            let a = (k as f32 / 48.0) * TAU;
            pts.push(Pos2::new(center.x + a.cos() * rx, center.y + a.sin() * ry));
        }
        painter.add(egui::Shape::convex_polygon(
            pts,
            glow_col.gamma_multiply(alpha),
            Stroke::NONE,
        ));
    }
}

/// Paint the signature 3-orbital glowing JAC Hero Atom emblem inside a sleek sapphire-obsidian squircle.
pub fn paint_hero_emblem(
    painter: &Painter,
    center: Pos2,
    size: f32,
    accent: Color32,
    surface: Color32,
    border: Color32,
    time_sec: f64,
) {
    let rect = Rect::from_center_size(center, Vec2::splat(size));
    let cr = CornerRadius::same((size * 0.25) as u8);

    // Smooth radial circular halo behind the squircle (no stepped square rings!)
    for i in (1..=14).rev() {
        let t = i as f32 / 14.0;
        let rad = size * 0.55 + t * 22.0;
        let a = (1.0 - t).powf(2.4) * 0.024;
        painter.circle_filled(center, rad, accent.gamma_multiply(a));
    }

    // Squircle body with subtle luminous sapphire wash
    let fill = accent.gamma_multiply(0.11).lerp_to_gamma(surface, 0.80);
    painter.rect_filled(rect, cr, fill);
    painter.rect_stroke(
        rect,
        cr,
        Stroke::new(
            1.0_f32,
            accent.gamma_multiply(0.28).lerp_to_gamma(border, 0.52),
        ),
        StrokeKind::Inside,
    );

    // 3 symmetrically spaced elliptical orbitals rotating gently together as one cohesive atom
    let rx = size * 0.30;
    let ry = size * 0.13;
    let base_rot = (time_sec as f32) * 0.18;
    for (idx, tilt_deg) in [0.0_f32, 60.0, 120.0].iter().enumerate() {
        let tilt = tilt_deg.to_radians() + base_rot;
        let (st, ct) = tilt.sin_cos();
        let mut pts = Vec::with_capacity(45);
        for i in 0..=44 {
            let a = (i as f32 / 44.0) * TAU;
            let lx = a.cos() * rx;
            let ly = a.sin() * ry;
            pts.push(Pos2::new(
                center.x + lx * ct - ly * st,
                center.y + lx * st + ly * ct,
            ));
        }
        let alpha = if idx == 0 { 0.68_f32 } else { 0.44_f32 };
        painter.add(egui::Shape::line(
            pts,
            Stroke::new(1.15_f32, accent.gamma_multiply(alpha)),
        ));
    }

    // Glowing nucleus
    painter.circle_filled(center, size * 0.10, accent.gamma_multiply(0.24));
    painter.circle_filled(center, size * 0.055, accent);
}
