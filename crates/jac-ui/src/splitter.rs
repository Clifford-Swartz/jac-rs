//! VS Code-style resizable pane splitters (`v_splitter` & `h_splitter`).
//!
//! Features an 8px invisible hit zone centered on every 1px seam, `ResizeHorizontal` /
//! `ResizeVertical` hover cursors, a crisp 2.5px accent glow bar while hovered or dragged,
//! safe min/max clamping, and double-click to snap back to the default size.

use crate::theme::JacPalette;
use egui::{CornerRadius, CursorIcon, Pos2, Rangef, Rect, Sense, Stroke, Ui, Vec2};
use std::hash::Hash;

/// Pure math helper for applying a splitter drag delta with clamping.
pub fn apply_split_drag(current: f32, delta: f32, invert: bool, min: f32, max: f32) -> f32 {
    let hi = max.max(min);
    let signed = if invert { -delta } else { delta };
    (current + signed).clamp(min, hi)
}

/// Load a resizable pane size from egui memory (clamped to `min..=max`).
pub fn load_split(ui: &Ui, id_salt: impl Hash, default: f32, min: f32, max: f32) -> f32 {
    let id = ui.make_persistent_id(id_salt);
    let raw = ui.ctx().data(|d| d.get_temp::<f32>(id)).unwrap_or(default);
    raw.clamp(min, max.max(min))
}

/// Store a resizable pane size back into egui memory.
pub fn store_split(ui: &Ui, id_salt: impl Hash, value: f32) {
    let id = ui.make_persistent_id(id_salt);
    ui.ctx().data_mut(|d| d.insert_temp(id, value));
}

/// Draw and interact with a vertical seam splitter at `x` spanning `y_range`.
///
/// - `invert_delta = false`: dragging right increases `*value` (left pane width).
/// - `invert_delta = true`: dragging left increases `*value` (right drawer width).
/// - Double-clicking the seam resets `*value` to `default`.
///
/// Returns `true` if `*value` changed on this frame.
#[allow(clippy::too_many_arguments)]
pub fn v_splitter(
    ui: &mut Ui,
    id_salt: impl Hash,
    x: f32,
    y_range: Rangef,
    value: &mut f32,
    default: f32,
    min: f32,
    max: f32,
    invert_delta: bool,
    pal: &JacPalette,
) -> bool {
    let y0 = y_range.min;
    let y1 = y_range.max;
    if y1 <= y0 + 2.0 {
        return false;
    }

    let hit_rect = Rect::from_min_max(Pos2::new(x - 4.0, y0), Pos2::new(x + 4.0, y1));
    let id = ui.make_persistent_id(id_salt);
    let resp = ui
        .interact(hit_rect, id, Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::ResizeHorizontal);

    let mut changed = false;
    let hi = max.max(min);
    if resp.double_clicked() {
        *value = default.clamp(min, hi);
        changed = true;
    } else if resp.dragged() {
        let dx = resp.drag_delta().x;
        if dx.abs() > 0.01 {
            *value = apply_split_drag(*value, dx, invert_delta, min, hi);
            changed = true;
        }
    }

    let active = resp.hovered() || resp.dragged();
    let painter = ui.painter();
    if active {
        let col = if resp.dragged() {
            pal.accent
        } else {
            pal.accent.gamma_multiply(0.85)
        };
        painter.vline(x, y0..=y1, Stroke::new(2.5_f32, col));
        // Subtle centered VS Code grab pill
        let cy = (y0 + y1) * 0.5;
        let pill = Rect::from_center_size(Pos2::new(x, cy), Vec2::new(4.0, 28.0));
        painter.rect_filled(pill, CornerRadius::same(2), col);
    } else {
        painter.vline(x, y0..=y1, Stroke::new(1.0_f32, pal.border));
    }

    changed
}

/// Draw and interact with a horizontal seam splitter at `y` spanning `x_range`.
///
/// - `invert_delta = false`: dragging down increases `*value` (top pane height).
/// - `invert_delta = true`: dragging up increases `*value` (bottom pane height).
/// - Double-clicking the seam resets `*value` to `default`.
///
/// Returns `true` if `*value` changed on this frame.
#[allow(clippy::too_many_arguments)]
pub fn h_splitter(
    ui: &mut Ui,
    id_salt: impl Hash,
    y: f32,
    x_range: Rangef,
    value: &mut f32,
    default: f32,
    min: f32,
    max: f32,
    invert_delta: bool,
    pal: &JacPalette,
) -> bool {
    let x0 = x_range.min;
    let x1 = x_range.max;
    if x1 <= x0 + 2.0 {
        return false;
    }

    let hit_rect = Rect::from_min_max(Pos2::new(x0, y - 4.0), Pos2::new(x1, y + 4.0));
    let id = ui.make_persistent_id(id_salt);
    let resp = ui
        .interact(hit_rect, id, Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::ResizeVertical);

    let mut changed = false;
    let hi = max.max(min);
    if resp.double_clicked() {
        *value = default.clamp(min, hi);
        changed = true;
    } else if resp.dragged() {
        let dy = resp.drag_delta().y;
        if dy.abs() > 0.01 {
            *value = apply_split_drag(*value, dy, invert_delta, min, hi);
            changed = true;
        }
    }

    let active = resp.hovered() || resp.dragged();
    let painter = ui.painter();
    if active {
        let col = if resp.dragged() {
            pal.accent
        } else {
            pal.accent.gamma_multiply(0.85)
        };
        painter.hline(x0..=x1, y, Stroke::new(2.5_f32, col));
        let cx = (x0 + x1) * 0.5;
        let pill = Rect::from_center_size(Pos2::new(cx, y), Vec2::new(28.0, 4.0));
        painter.rect_filled(pill, CornerRadius::same(2), col);
    } else {
        painter.hline(x0..=x1, y, Stroke::new(1.0_f32, pal.border));
    }

    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_drag_clamps_and_inverts_for_right_or_bottom_panes() {
        // Left pane grows when dragging right (+dx)
        assert_eq!(apply_split_drag(400.0, 60.0, false, 200.0, 700.0), 460.0);
        assert_eq!(apply_split_drag(400.0, 500.0, false, 200.0, 700.0), 700.0);
        assert_eq!(apply_split_drag(400.0, -500.0, false, 200.0, 700.0), 200.0);
        // Right drawer grows when dragging left (-dx)
        assert_eq!(apply_split_drag(276.0, -40.0, true, 180.0, 520.0), 316.0);
        assert_eq!(apply_split_drag(276.0, 120.0, true, 180.0, 520.0), 180.0);
    }
}
