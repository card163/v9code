//! Window chrome: resize edges, caption buttons and the drag handle.

use super::*;

/// The chat / code switch: two icon buttons in a pill. Returns the new mode when one is clicked.
/// Makes the empty parts of the top strip move the window (the macOS title bar is hidden); a
/// double click zooms it. Call before the widgets, so they sit on top.
pub(super) fn window_edges(ctx: &egui::Context) {
    use egui::{CursorIcon as Cursor, viewport::ResizeDirection as Edge};
    let screen = ctx.content_rect();
    let Some((pos, pressed)) = ctx.input(|i| {
        let v = i.viewport();
        if v.maximized == Some(true) || v.fullscreen == Some(true) || (i.pointer.any_down() && !i.pointer.primary_pressed()) {
            return None;
        }
        Some((i.pointer.hover_pos()?, i.pointer.primary_pressed()))
    }) else { return };
    if !screen.contains(pos) {
        return;
    }
    let (edge, cursor) = match (pos.x - screen.left() < 5.0, screen.right() - pos.x < 5.0,
                               pos.y - screen.top() < 5.0, screen.bottom() - pos.y < 5.0) {
        (true, _, true, _) => (Edge::NorthWest, Cursor::ResizeNwSe),
        (true, _, _, true) => (Edge::SouthWest, Cursor::ResizeNeSw),
        (_, true, true, _) => (Edge::NorthEast, Cursor::ResizeNeSw),
        (_, true, _, true) => (Edge::SouthEast, Cursor::ResizeNwSe),
        (true, ..) => (Edge::West, Cursor::ResizeHorizontal),
        (_, true, ..) => (Edge::East, Cursor::ResizeHorizontal),
        (_, _, true, _) => (Edge::North, Cursor::ResizeVertical),
        (_, _, _, true) => (Edge::South, Cursor::ResizeVertical),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if pressed {
        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(edge));
    }
}

/// Use the same 72-point leading inset as the macOS title bar.
pub(super) fn window_caption(ui: &mut egui::Ui, margin: f32) {
    use egui::{Color32, ViewportCommand, vec2};
    let (maximized, fullscreen) = ui.ctx().input(|i| {
        let v = i.viewport();
        (v.maximized.unwrap_or(false), v.fullscreen.unwrap_or(false))
    });
    let (green_tip, green_cmd) = if fullscreen {
        (tr("Exit full screen"), ViewportCommand::Fullscreen(false))
    } else {
        (tr(if maximized { "Restore" } else { "Maximize" }), ViewportCommand::Maximized(!maximized))
    };
    ui.add_space(12.0 - margin);
    let (group, _) = ui.allocate_exact_size(vec2(56.0, 30.0), egui::Sense::hover());
    let hover = ui.rect_contains_pointer(group);
    for (index, (color, tip, command)) in [
        (Color32::from_rgb(255, 95, 87), tr("Close"), ViewportCommand::Close),
        (Color32::from_rgb(255, 189, 46), tr("Minimize"), ViewportCommand::Minimized(true)),
        (Color32::from_rgb(40, 200, 64), green_tip, green_cmd),
    ].into_iter().enumerate() {
        let c = group.left_center() + vec2(6.0 + index as f32 * 22.0, 0.0);
        let hit = egui::Rect::from_center_size(c, vec2(20.0, 24.0));
        let response = ui.interact(hit, ui.make_persistent_id(("caption", index)), egui::Sense::click()).on_hover_text(tip);
        let painter = ui.painter();
        painter.circle_filled(c, 6.5, color);
        if hover || response.hovered() {
            let stroke = egui::Stroke::new(1.2, Color32::from_black_alpha(175));
            let line = |d: egui::Vec2| painter.line_segment([c - d, c + d], stroke);
            if index == 0 {
                line(vec2(2.6, 2.6));
                line(vec2(2.6, -2.6));
            } else {
                line(vec2(3.5, 0.0));
                if index == 2 && !maximized && !fullscreen {
                    line(vec2(0.0, 3.5));
                } else if index == 2 {
                    line(vec2(2.5, -2.5));
                }
            }
        }
        if response.clicked() {
            ui.ctx().send_viewport_cmd(command);
        }
    }
}

pub(super) fn window_grab(ui: &mut egui::Ui) {
    let grab = ui.interact(ui.max_rect(), ui.make_persistent_id("window-grab"), egui::Sense::click_and_drag());
    if grab.drag_started() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if grab.double_clicked() {
        #[cfg(target_os = "macos")]
        {
            crate::mac::ZOOM_REQUEST.store(true, std::sync::atomic::Ordering::Relaxed);
            return;
        }
        #[allow(unreachable_code)]
        let max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
    }
}
