use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};
use std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Explorer,
    Chat,
    Browser,
    Projects,
    Workflow,
    Models,
    Music,
    Mcp,
    Pcb,
    Schematic,
    Sim,
    Cad,
    Capture,
    Stocks,
    Neuro,
    Zeldovich,
    Vesuvius,
    Setup,
    Settings,
    // Explorer & Chrome icons
    Folder,
    FolderOpen,
    Home,
    Reveal,
    Back,
    NewChat,
    Plus,
    ArrowUp,
    Stop,
    Close,
    Maximize,
    Minimize,
    ChevronDown,
    FileText,
    FileCode,
    FileJson,
    FileImage,
    Mic,
    MicOff,
}

/// Paint a crisp, anti-aliased Lucide-style minimalist line icon centered at `c` with logical size `s` (e.g. 16.0).
pub fn paint_icon(painter: &Painter, icon: Icon, c: Pos2, s: f32, color: Color32) {
    let r = s * 0.5;
    let sw = (s * 0.085).clamp(1.15, 1.65);
    let st = Stroke::new(sw, color);
    let thin = Stroke::new((sw * 0.85).max(1.0), color);
    let p = |dx: f32, dy: f32| Pos2::new(c.x + dx * r, c.y + dy * r);

    match icon {
        Icon::Explorer => {
            let rect = Rect::from_center_size(c, Vec2::new(s * 0.86, s * 0.78));
            painter.rect_stroke(rect, CornerRadius::same(2), st, StrokeKind::Inside);
            let sx = rect.left() + rect.width() * 0.34;
            painter.line_segment([Pos2::new(sx, rect.top() + 1.0), Pos2::new(sx, rect.bottom() - 1.0)], st);
        }
        Icon::Chat => {
            let rect = Rect::from_min_max(p(-0.82, -0.72), p(0.82, 0.48));
            painter.rect_stroke(rect, CornerRadius::same(3), st, StrokeKind::Inside);
            painter.line_segment([p(-0.42, 0.48), p(-0.62, 0.82)], st);
            painter.line_segment([p(-0.62, 0.82), p(-0.08, 0.48)], st);
        }
        Icon::Browser => {
            // Crisp vector globe (outer circle + equator + vertical meridian arcs)
            painter.circle_stroke(c, r * 0.82, st);
            painter.line_segment([p(-0.82, 0.0), p(0.82, 0.0)], thin);
            painter.line_segment([p(0.0, -0.82), p(0.0, 0.82)], thin);
            let left_arc: Vec<Pos2> = (-4..=4)
                .map(|i| {
                    let t = (i as f32) / 4.0 * std::f32::consts::FRAC_PI_2;
                    p(-0.42 * t.cos(), 0.82 * t.sin())
                })
                .collect();
            let right_arc: Vec<Pos2> = (-4..=4)
                .map(|i| {
                    let t = (i as f32) / 4.0 * std::f32::consts::FRAC_PI_2;
                    p(0.42 * t.cos(), 0.82 * t.sin())
                })
                .collect();
            painter.add(Shape::line(left_arc, thin));
            painter.add(Shape::line(right_arc, thin));
        }
        Icon::Projects => {
            let gap = s * 0.09;
            let cell = s * 0.34;
            for (ix, iy) in [(-1.0_f32, -1.0_f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let cc = Pos2::new(c.x + ix * (cell * 0.5 + gap * 0.5), c.y + iy * (cell * 0.5 + gap * 0.5));
                painter.rect_stroke(
                    Rect::from_center_size(cc, Vec2::splat(cell)),
                    CornerRadius::same(2),
                    st,
                    StrokeKind::Inside,
                );
            }
        }
        Icon::Workflow => {
            let a = p(-0.55, -0.55);
            let b = p(0.55, -0.55);
            let d = p(0.0, 0.58);
            painter.line_segment([p(-0.55, -0.25), p(-0.55, 0.1)], st);
            painter.line_segment([p(-0.55, 0.1), p(0.55, 0.1)], st);
            painter.line_segment([p(0.55, -0.25), p(0.55, 0.1)], st);
            painter.line_segment([p(0.0, 0.1), p(0.0, 0.3)], st);
            for pt in [a, b, d] {
                painter.circle_stroke(pt, r * 0.26, st);
            }
        }
        Icon::Models => {
            // Layered isometric diamond stack
            let top = vec![p(0.0, -0.82), p(0.82, -0.35), p(0.0, 0.12), p(-0.82, -0.35)];
            painter.add(Shape::closed_line(top, st));
            painter.add(Shape::line(vec![p(-0.82, 0.08), p(0.0, 0.52), p(0.82, 0.08)], st));
            painter.add(Shape::line(vec![p(-0.82, 0.44), p(0.0, 0.86), p(0.82, 0.44)], thin));
        }
        Icon::Music => {
            // Crisp beamed eighth-notes
            painter.line_segment([p(-0.32, 0.48), p(-0.32, -0.56)], st);
            painter.line_segment([p(0.54, 0.34), p(0.54, -0.72)], st);
            painter.line_segment([p(-0.32, -0.56), p(0.54, -0.72)], Stroke::new(sw * 1.35, color));
            painter.circle_stroke(p(-0.52, 0.52), r * 0.24, st);
            painter.circle_stroke(p(0.34, 0.38), r * 0.24, st);
        }
        Icon::Mcp => {
            // Crisp bolt
            let pts = vec![
                p(0.12, -0.85),
                p(-0.62, 0.08),
                p(-0.02, 0.08),
                p(-0.14, 0.85),
                p(0.62, -0.10),
                p(0.02, -0.10),
            ];
            painter.add(Shape::closed_line(pts, st));
        }
        Icon::Pcb => {
            let body = Rect::from_center_size(c, Vec2::splat(s * 0.54));
            painter.rect_stroke(body, CornerRadius::same(2), st, StrokeKind::Inside);
            for off in [-0.24_f32, 0.24] {
                painter.line_segment([p(off, -0.54), p(off, -0.86)], thin);
                painter.line_segment([p(off, 0.54), p(off, 0.86)], thin);
                painter.line_segment([p(-0.54, off), p(-0.86, off)], thin);
                painter.line_segment([p(0.54, off), p(0.86, off)], thin);
            }
            painter.circle_filled(c, r * 0.16, color);
        }
        Icon::Schematic => {
            // Clean signal/resistor waveform
            let pts = vec![
                p(-0.88, 0.0),
                p(-0.52, 0.0),
                p(-0.34, -0.52),
                p(-0.08, 0.52),
                p(0.18, -0.52),
                p(0.42, 0.52),
                p(0.58, 0.0),
                p(0.88, 0.0),
            ];
            painter.add(Shape::line(pts, st));
        }
        Icon::Sim => {
            // Oscilloscope / digital logic pulse wave inside a crisp bezel
            let bezel = Rect::from_min_max(p(-0.84, -0.72), p(0.84, 0.72));
            painter.rect_stroke(bezel, CornerRadius::same(2), thin, StrokeKind::Inside);
            let wave = vec![
                p(-0.68, 0.28),
                p(-0.34, 0.28),
                p(-0.34, -0.34),
                p(0.06, -0.34),
                p(0.06, 0.28),
                p(0.38, 0.28),
                p(0.38, -0.34),
                p(0.68, -0.34),
            ];
            painter.add(Shape::line(wave, st));
        }
        Icon::Cad => {
            // Isometric 3D wireframe cube
            let hex = vec![
                p(0.0, -0.86),
                p(0.76, -0.43),
                p(0.76, 0.43),
                p(0.0, 0.86),
                p(-0.76, 0.43),
                p(-0.76, -0.43),
            ];
            painter.add(Shape::closed_line(hex, st));
            painter.line_segment([p(-0.76, -0.43), c], thin);
            painter.line_segment([p(0.76, -0.43), c], thin);
            painter.line_segment([c, p(0.0, 0.86)], thin);
        }
        Icon::Capture => {
            // Microphone capsule + U-cradle + stand
            let cap = Rect::from_min_max(p(-0.30, -0.84), p(0.30, 0.14));
            painter.rect_stroke(cap, CornerRadius::same((r * 0.30) as u8), st, StrokeKind::Inside);
            let mut arc = Vec::with_capacity(11);
            for i in 0..=10 {
                let a = std::f32::consts::PI * (i as f32 / 10.0);
                arc.push(Pos2::new(c.x - a.cos() * r * 0.58, c.y + r * 0.04 + a.sin() * r * 0.44));
            }
            painter.add(Shape::line(arc, st));
            painter.line_segment([p(0.0, 0.48), p(0.0, 0.84)], st);
            painter.line_segment([p(-0.34, 0.84), p(0.34, 0.84)], st);
        }
        Icon::Stocks => {
            // Crisp rising chart bars
            painter.line_segment([p(-0.55, 0.72), p(-0.55, 0.12)], Stroke::new(sw * 1.4, color));
            painter.line_segment([p(0.0, 0.72), p(0.0, -0.24)], Stroke::new(sw * 1.4, color));
            painter.line_segment([p(0.55, 0.72), p(0.55, -0.68)], Stroke::new(sw * 1.4, color));
            painter.line_segment([p(-0.82, 0.76), p(0.82, 0.76)], thin);
        }
        Icon::Neuro => {
            // Neural steering sliders / concentric target
            painter.line_segment([p(-0.78, -0.42), p(0.78, -0.42)], thin);
            painter.line_segment([p(-0.78, 0.0), p(0.78, 0.0)], thin);
            painter.line_segment([p(-0.78, 0.42), p(0.78, 0.42)], thin);
            painter.circle_filled(p(-0.26, -0.42), r * 0.22, color);
            painter.circle_filled(p(0.32, 0.0), r * 0.22, color);
            painter.circle_filled(p(-0.10, 0.42), r * 0.22, color);
        }
        Icon::Zeldovich => {
            // Plasma / atom wave ring + scatter dot
            painter.circle_stroke(c, r * 0.74, st);
            painter.circle_filled(c, r * 0.22, color);
            painter.circle_filled(p(0.52, -0.52), r * 0.16, color);
        }
        Icon::Vesuvius => {
            // Ancient scroll outline
            let body = Rect::from_min_max(p(-0.56, -0.78), p(0.56, 0.78));
            painter.rect_stroke(body, CornerRadius::same(2), st, StrokeKind::Inside);
            painter.line_segment([p(-0.28, -0.32), p(0.28, -0.32)], thin);
            painter.line_segment([p(-0.28, 0.0), p(0.28, 0.0)], thin);
            painter.line_segment([p(-0.28, 0.32), p(0.12, 0.32)], thin);
        }
        Icon::Setup => {
            // Download/setup arrow into tray
            painter.line_segment([p(0.0, -0.74), p(0.0, 0.28)], st);
            painter.line_segment([p(-0.36, -0.06), p(0.0, 0.30)], st);
            painter.line_segment([p(0.36, -0.06), p(0.0, 0.30)], st);
            painter.add(Shape::line(
                vec![p(-0.72, 0.36), p(-0.72, 0.74), p(0.72, 0.74), p(0.72, 0.36)],
                st,
            ));
        }
        Icon::Settings => {
            painter.circle_stroke(c, r * 0.34, st);
            painter.circle_stroke(c, r * 0.68, thin);
            for i in 0..6 {
                let a = (i as f32 / 6.0) * TAU;
                let a1 = Pos2::new(c.x + a.cos() * r * 0.66, c.y + a.sin() * r * 0.66);
                let a2 = Pos2::new(c.x + a.cos() * r * 0.92, c.y + a.sin() * r * 0.92);
                painter.line_segment([a1, a2], st);
            }
        }
        Icon::Folder => {
            let pts = vec![
                p(-0.84, -0.58),
                p(-0.22, -0.58),
                p(-0.04, -0.36),
                p(0.84, -0.36),
                p(0.84, 0.62),
                p(-0.84, 0.62),
            ];
            painter.add(Shape::closed_line(pts, st));
        }
        Icon::FolderOpen => {
            let pts = vec![
                p(-0.84, -0.56),
                p(-0.20, -0.56),
                p(-0.04, -0.34),
                p(0.74, -0.34),
                p(0.74, -0.04),
                p(0.90, -0.04),
                p(0.68, 0.62),
                p(-0.84, 0.62),
            ];
            painter.add(Shape::closed_line(pts, st));
        }
        Icon::Home => {
            painter.add(Shape::line(vec![p(-0.82, -0.06), p(0.0, -0.78), p(0.82, -0.06)], st));
            painter.add(Shape::line(
                vec![p(-0.56, -0.18), p(-0.56, 0.72), p(0.56, 0.72), p(0.56, -0.18)],
                st,
            ));
        }
        Icon::Reveal => {
            let b = Rect::from_min_max(p(-0.74, -0.36), p(0.36, 0.74));
            painter.rect_stroke(b, CornerRadius::same(2), thin, StrokeKind::Inside);
            painter.line_segment([p(-0.05, 0.05), p(0.76, -0.76)], st);
            painter.line_segment([p(0.24, -0.76), p(0.76, -0.76)], st);
            painter.line_segment([p(0.76, -0.76), p(0.76, -0.24)], st);
        }
        Icon::Back => {
            painter.add(Shape::line(vec![p(0.24, -0.56), p(-0.32, 0.0), p(0.24, 0.56)], st));
        }
        Icon::NewChat => {
            // Minimalist pencil / edit icon
            painter.line_segment([p(-0.58, 0.58), p(0.46, -0.46)], st);
            painter.line_segment([p(0.22, -0.70), p(0.70, -0.22)], st);
            painter.line_segment([p(-0.58, 0.58), p(-0.74, 0.74)], st);
            painter.line_segment([p(-0.74, 0.74), p(-0.34, 0.64)], thin);
            painter.line_segment([p(-0.62, 0.78), p(0.72, 0.78)], thin);
        }
        Icon::Plus => {
            painter.line_segment([p(-0.62, 0.0), p(0.62, 0.0)], st);
            painter.line_segment([p(0.0, -0.62), p(0.0, 0.62)], st);
        }
        Icon::ArrowUp => {
            painter.line_segment([p(0.0, 0.60), p(0.0, -0.58)], Stroke::new(sw * 1.25, color));
            painter.add(Shape::line(
                vec![p(-0.46, -0.12), p(0.0, -0.58), p(0.46, -0.12)],
                Stroke::new(sw * 1.25, color),
            ));
        }
        Icon::Stop => {
            painter.rect_filled(
                Rect::from_center_size(c, Vec2::splat(s * 0.52)),
                CornerRadius::same(2),
                color,
            );
        }
        Icon::Close => {
            painter.line_segment([p(-0.52, -0.52), p(0.52, 0.52)], st);
            painter.line_segment([p(0.52, -0.52), p(-0.52, 0.52)], st);
        }
        Icon::Maximize => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(s * 0.64)),
                CornerRadius::same(1),
                st,
                StrokeKind::Inside,
            );
        }
        Icon::Minimize => {
            painter.line_segment([p(-0.56, 0.05), p(0.56, 0.05)], st);
        }
        Icon::ChevronDown => {
            painter.add(Shape::line(vec![p(-0.46, -0.20), p(0.0, 0.28), p(0.46, -0.20)], st));
        }
        Icon::FileText => {
            let b = Rect::from_min_max(p(-0.58, -0.76), p(0.58, 0.76));
            painter.rect_stroke(b, CornerRadius::same(1), thin, StrokeKind::Inside);
            painter.line_segment([p(-0.28, -0.24), p(0.28, -0.24)], thin);
            painter.line_segment([p(-0.28, 0.14), p(0.28, 0.14)], thin);
        }
        Icon::FileCode => {
            // Crisp diamond / code glyph
            let pts = vec![p(0.0, -0.68), p(0.68, 0.0), p(0.0, 0.68), p(-0.68, 0.0)];
            painter.add(Shape::closed_line(pts, st));
            painter.circle_filled(c, r * 0.22, color);
        }
        Icon::FileJson => {
            painter.add(Shape::line(vec![p(-0.18, -0.64), p(-0.52, -0.32), p(-0.52, 0.32), p(-0.18, 0.64)], st));
            painter.add(Shape::line(vec![p(0.18, -0.64), p(0.52, -0.32), p(0.52, 0.32), p(0.18, 0.64)], st));
        }
        Icon::FileImage => {
            let b = Rect::from_min_max(p(-0.74, -0.62), p(0.74, 0.62));
            painter.rect_stroke(b, CornerRadius::same(2), thin, StrokeKind::Inside);
            painter.circle_filled(p(-0.32, -0.20), r * 0.16, color);
            painter.add(Shape::line(vec![p(-0.62, 0.48), p(-0.10, -0.02), p(0.26, 0.30), p(0.62, 0.08)], thin));
        }
        Icon::Mic | Icon::MicOff => {
            // Crisp Lucide-style capsule microphone + U-cradle + stem + base
            let cap = Rect::from_min_max(p(-0.28, -0.82), p(0.28, 0.10));
            painter.rect_stroke(cap, CornerRadius::same((s * 0.16) as u8), st, StrokeKind::Inside);
            let cradle: Vec<Pos2> = (0..=8)
                .map(|i| {
                    let a = (i as f32 / 8.0) * std::f32::consts::PI; // 0..PI (right -> bottom -> left)
                    p(0.56 * a.cos(), -0.06 + 0.56 * a.sin())
                })
                .collect();
            painter.add(Shape::line(cradle, st));
            painter.line_segment([p(0.0, 0.50), p(0.0, 0.82)], st);
            painter.line_segment([p(-0.34, 0.82), p(0.34, 0.82)], st);
            if matches!(icon, Icon::MicOff) {
                painter.line_segment([p(-0.76, -0.76), p(0.76, 0.76)], Stroke::new(sw * 1.15, color));
            }
        }
    }
}
