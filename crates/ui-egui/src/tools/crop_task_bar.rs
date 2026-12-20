//! The Crop tool's contextual task bar (#10890): what the Crop tool puts in the framework's `TaskBar`,
//! under the crop frame, as in the reference application. Left to right:
//!
//! 1. the grip (the bar's);
//! 2. Generative Expand (AdzimKraf, `generative_fill`);
//! 3. the preset list: the options bar's own (`crop_ui::bar::preset_list`), so the two stay in sync;
//! 4. Straighten: the options bar's Straighten button;
//! 5. the ⋯ menu (the bar's);
//! 6. while a crop is pending ([`crop_ui::pending`]): Cancel and Done, which the options bar's
//!    cancel and commit buttons do.
//!
//! Shown while the Crop tool shows a frame on the active document, Window › Contextual Task Bar
//! is ticked and no dialog is open.

use craft::behavior::IconId;
use craft::behavior::geometry::CropBox;
use craft::behavior::kurbo::Point;
use craft::ui::buttons::{Button, ToggleButton};
use craft::ui::canvas_controls::TaskBar;
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::runtime::env::Label;

use crate::PhotocraftApp;
use crate::crop_ui;
use crate::state::{TaskBarContext, Tool};

/// The bar shows: the Crop tool with a frame, the Window toggle on, no dialog over the canvas, and the
/// editor's chrome not hidden by Tab in Standard Screen Mode (#16841).
fn wanted(app: &PhotocraftApp) -> bool {
    app.ui.tool == Tool::Crop && app.ui.panels.context_task_bar && !app.dialog_open() && app.session.active().is_some() && !crate::view_cmds::chrome_hiding(app)
}

/// Whether the bar can show now: [`wanted`] and a crop frame. `ui.inspect` checks it, so a bar
/// hidden by `ui.set` before the next draw no longer reports last frame's rect.
pub fn eligible(app: &PhotocraftApp) -> bool {
    wanted(app) && app.canvas_tools.crop.tool.frame().is_some()
}

/// Shows the bar under the active document's crop frame, inside `area` (the canvas body's rect).
pub fn show(app: &mut PhotocraftApp, ui: &mut egui::Ui, area: egui::Rect) -> bool {
    // The canvas run that shows the bar reports where; a replay of that run shows it there still.
    app.ui.task_bar_shown = None;
    // A crop applied or discarded while the bar is hidden still ends that frame's context.
    track_crop_frame(app);
    paint_handles(app, ui, area);
    if !wanted(app) {
        return false;
    }
    #[cfg(not(target_arch = "wasm32"))]
    crate::tools::generative_fill::make_room(app, area, ui.ctx().pixels_per_point());
    let Some(frame) = app.canvas_tools.crop.tool.frame() else { return false };
    let corners = shown_corners(app, ui, frame);
    enter_context(app);
    // The body borrows `app`, so the place lives in a local while the bar is shown.
    let mut place = app.ui.panels.task_bar;
    let output = TaskBar::new(label(tl!("Contextual Task Bar")), &corners, Bind::bound(&mut place)).show(ui, area, |ui, cx| {
        // AdzimKraf: Generative Expand (ChatGPT); its progress or variations row takes the whole bar
        #[cfg(not(target_arch = "wasm32"))]
        if crate::tools::generative_fill::expand_controls(app, ui) {
            cx.more_menu(ui);
            return;
        }
        crop_ui::bar::preset_list(app, ui);
        let armed = app.canvas_tools.crop.tool.straighten_armed();
        let straighten =
            ToggleButton::new(label(tl!("Straighten")), Bind::given(armed)).enabled(!crop_ui::upright(app)).icon(IconId::new("ruler")).icon_only().show(ui);
        if straighten.events.committed().is_some() {
            crop_ui::toggle_straighten(app);
        }
        cx.more_menu(ui);
        if crop_ui::pending(app) {
            if Button::new(label(tl!("Cancel"))).show(ui).clicked() {
                crop_ui::discard(app);
            }
            if Button::new(label(tl!("Done"))).show(ui).clicked() {
                crop_ui::apply(app);
            }
        }
    });
    app.ui.panels.task_bar = place;
    if output.output.hide {
        app.ui.panels.context_task_bar = false;
        return true;
    }
    let r = output.output.rect;
    app.ui.task_bar_shown = Some([r.min.x, r.min.y, r.max.x, r.max.y]);
    true
}

/// AdzimKraf: blue handles, edged in white, over the framework's thin white ones, which are hard to see.
fn paint_handles(app: &PhotocraftApp, ui: &egui::Ui, area: egui::Rect) {
    const BLUE: egui::Color32 = egui::Color32::from_rgb(0x1f, 0x7a, 0xff);
    const ARM: f32 = 26.0;
    let tool = &app.canvas_tools.crop.tool;
    let Some(frame) = tool.frame().filter(|f| app.ui.tool == Tool::Crop && f.is_finite() && !tool.session().dismissed()) else { return };
    let Some(space) = craft::ui::canvas::canvas_space(&craft::ui::runtime::env::Env::of(ui).view()) else { return };
    let q = shown_corners(app, ui, frame).map(|corner| space.view.to_screen(corner));
    let (u, v) = (q[1] - q[0], q[3] - q[0]);
    if u.length() < 1.0 || v.length() < 1.0 {
        return;
    }
    // a small frame keeps gaps between its handles
    let (du, dv) = (u.normalized() * ARM.min(u.length() / 4.0), v.normalized() * ARM.min(v.length() / 4.0));
    let corners = [[q[0] + dv, q[0], q[0] + du], [q[1] - du, q[1], q[1] + dv], [q[2] - dv, q[2], q[2] - du], [q[3] + du, q[3], q[3] - dv]];
    let edges = [(q[0] + u / 2.0, du), (q[3] + u / 2.0, du), (q[0] + v / 2.0, dv), (q[1] + v / 2.0, dv)];
    let mut lines: Vec<Vec<egui::Pos2>> = corners.iter().map(|c| c.to_vec()).collect();
    lines.extend(edges.map(|(middle, along)| vec![middle - along * 0.6, middle + along * 0.6]));
    let painter = ui.painter_at(area);
    for (width, color) in [(8.0, egui::Color32::WHITE), (5.0, BLUE)] {
        for line in &lines {
            painter.add(egui::Shape::line(line.clone(), egui::Stroke::new(width, color)));
        }
    }
}

/// The frame's corners where this pass shows them (#20809). A default-mode drag moves the view with the frame, and the
/// canvas takes that view only in the next pass; the frame already shows through it. The bar maps its anchor through
/// this pass's view, so the corners go through the moved view and back, and the bar stays with the frame instead of
/// jumping by the drag step for a pass.
fn shown_corners(app: &PhotocraftApp, ui: &egui::Ui, frame: CropBox) -> [Point; 4] {
    let corners = frame.corners();
    let Some(mut moved) = app.canvas_tools.crop.tool.pending_view() else { return corners };
    let Some(space) = craft::ui::canvas::canvas_space(&craft::ui::runtime::env::Env::of(ui).view()) else { return corners };
    // The drag's view comes from the press: it shows in this pass's canvas rect, as the canvas settles it.
    moved.rect = space.view.rect;
    corners.map(|corner| space.view.to_doc(moved.to_screen(corner)))
}

fn label(text: &str) -> Label {
    Label::from(text.to_string())
}

/// Counts the crop frames that end (applied or discarded) on every pass, whether the bar shows or not.
fn track_crop_frame(app: &mut PhotocraftApp) {
    let pending = app.canvas_tools.crop.tool.session().pending();
    let track = &mut app.ui.task_bar_track;
    if track.crop_pending && !pending {
        track.crop_frame = track.crop_frame.wrapping_add(1);
    }
    track.crop_pending = pending;
}

/// A new crop frame (the last one applied or discarded) or another document is a new context for the bar (#16758).
fn enter_context(app: &mut PhotocraftApp) {
    let Some(doc) = app.session.active().map(|d| d.doc.id.0) else { return };
    let frame = app.ui.task_bar_track.crop_frame;
    app.ui.enter_task_bar_context(TaskBarContext::Crop { doc, frame });
}

#[cfg(test)]
#[path = "../task_bar_drag_context_tests.rs"]
mod task_bar_drag_context_tests;

#[cfg(test)]
#[path = "crop_task_bar_drag_tests.rs"]
mod crop_task_bar_drag_tests;
