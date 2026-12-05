//! The dialog behind a layer chip: one part of one layer. Centered on wide
//! screens, a bottom sheet on narrow ones. Which part is open is view chrome.

use super::feedback_setup::NARROW;
use super::layer_parts::Part;
use super::layer_text;
use egui::{Align2, CornerRadius, Id, Vec2};
use nf_core::{Command, Session};

const WIDTH: f32 = 440.0;
const MARGIN: f32 = 14.0;

fn key() -> Id {
    Id::unique("layer_dialog_open")
}

pub(super) fn open(ctx: &egui::Context, layer: u32, part: Part) {
    ctx.data_mut(|d| d.insert_temp(key(), (layer, part)));
}

pub(super) fn close(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<(u32, Part)>(key()));
}

/// Draw the open dialog, if any (call once per frame from the setup screen).
pub(super) fn show(ctx: &egui::Context, session: &Session, out: &mut Vec<Command>) {
    let Some((id, part)) = ctx.data(|d| d.get_temp::<(u32, Part)>(key())) else { return };
    let state = session.state();
    // The layer may be gone, or have no such part (or no chip for it in this
    // mode), after a command from elsewhere.
    let advanced = state.settings.advanced_setup;
    let layer = state.layers.get(id).filter(|l| Part::chips(&l.config, advanced).any(|p| p == part));
    let Some(layer) = layer.filter(|_| !state.settings.all_details_shown()) else {
        close(ctx);
        return;
    };
    let screen = ctx.content_rect();
    let sheet = screen.width() < NARROW;
    let modal = modal(ctx, sheet).show(ctx, |ui| {
        let width = if sheet { screen.width() } else { WIDTH.min(screen.width() - 32.0) };
        ui.set_width(width - 2.0 * MARGIN);
        if sheet {
            crate::ui::layout::touch_style(ui);
        }
        ui.heading(part.title());
        ui.weak(layer_text::sentence(&layer.config));
        ui.separator();
        // Leaves room for the header and Done, so both stay on screen.
        let height = (screen.height() * 0.85 - 140.0).max(80.0);
        egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            part.show(ui, session, layer, out);
        });
        ui.add_space(8.0);
        ui.button(t!("layer-done")).clicked()
    });
    if modal.inner || modal.should_close() {
        close(ctx);
    }
}

fn modal(ctx: &egui::Context, sheet: bool) -> egui::Modal {
    let id = Id::unique(("layer_dialog", sheet));
    let frame = egui::Frame::window(&ctx.global_style()).inner_margin(MARGIN);
    if !sheet {
        return egui::Modal::new(id).frame(frame);
    }
    let top = CornerRadius { nw: 16, ne: 16, sw: 0, se: 0 };
    let area = egui::Modal::default_area(id).anchor(Align2::CENTER_BOTTOM, Vec2::ZERO);
    egui::Modal::new(id).area(area).frame(frame.corner_radius(top))
}
