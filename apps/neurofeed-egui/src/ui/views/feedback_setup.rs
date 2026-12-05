//! Feedback start screen (protocol tiles + Recent row) and the generic
//! session-setup screen: the layer stack Background → Feedback → Guardrail.
//! Views only read `&Session` and emit commands (`feedback.setup`,
//! `protocol.set`, `layers.*`, `settings.set`). The cards are in
//! `layer_card.rs`. "Advanced" (`settings.advanced_setup`, off by default)
//! adds the Engine chip and dialog and "Show all details".

use egui::RichText;
use nf_core::layers::{LayerKind, LayerPatch};
use nf_core::nf_feedback::Protocol;
use nf_core::settings::SettingsPatch;
use nf_core::{Command, Session};

/// Below this width: one column, and layer dialogs are bottom sheets.
pub(super) const NARROW: f32 = 560.0;

/// Columns for the tile grid from the width available: 1 on phones, more
/// on wide screens so the space is used.
pub(super) fn columns(width: f32) -> usize {
    if width < NARROW {
        1
    } else if width < 940.0 {
        2
    } else {
        3
    }
}

/// Tile width for `cols` columns inside `width` (card frame margins and the grid gap included).
fn tile_width(width: f32, cols: usize) -> f32 {
    let gap = 12.0;
    let chrome = 2.0 * 14.0;
    ((width - gap * (cols.saturating_sub(1)) as f32) / cols.max(1) as f32 - chrome).max(120.0)
}

fn open_setup(id: &str, out: &mut Vec<Command>) {
    out.push(Command::ProtocolSet { id: id.to_owned(), minutes: None });
    out.push(Command::FeedbackSetup { open: true });
}

fn tile_grid(ui: &mut egui::Ui, salt: &str, list: &[Protocol], selected: &str, out: &mut Vec<Command>) {
    let width = ui.available_width();
    let cols = columns(width);
    let w = tile_width(width, cols);
    egui::Grid::new(("protocol_tiles", salt)).spacing([12.0, 12.0]).show(ui, |ui| {
        for (i, p) in list.iter().enumerate() {
            let rect = super::feedback::card(ui, p, p.id == selected, w).rect;
            if ui.interact(rect, ui.scope_id().with((salt, &p.id)), egui::Sense::click()).clicked() {
                open_setup(&p.id, out);
            }
            if i % cols == cols - 1 {
                ui.end_row();
            }
        }
    });
}

/// The start screen body: Recent row, then every protocol.
pub(super) fn tiles(ui: &mut egui::Ui, session: &Session, selected: &str, out: &mut Vec<Command>) {
    super::layer_dialog::close(ui.ctx());
    let s = session.state();
    let recent: Vec<Protocol> = s
        .recent_protocols
        .iter()
        .filter_map(|id| nf_core::protocols::find(&s.custom_protocols, id))
        .take(nf_core::layers::RECENT_SHOWN)
        .collect();
    if !recent.is_empty() {
        ui.label(RichText::new(t!("feedback-recent")).strong());
        tile_grid(ui, "recent", &recent, selected, out);
        ui.add_space(10.0);
        ui.label(RichText::new(t!("feedback-all-protocols")).strong());
    }
    tile_grid(ui, "all", &nf_core::protocols::all(&s.custom_protocols), selected, out);
}

fn kind_title(kind: LayerKind) -> String {
    match kind {
        LayerKind::Background => t!("feedback-layer-background"),
        LayerKind::Feedback => t!("feedback-layer-feedback"),
        LayerKind::Guardrail => t!("feedback-layer-guardrail"),
    }
}

/// The setup screen body: back, the stack by section, "+", reset.
pub(super) fn setup(ui: &mut egui::Ui, session: &Session, out: &mut Vec<Command>) {
    ui.horizontal(|ui| {
        if ui.button(format!("← {}", t!("feedback-setup-back"))).clicked() {
            out.push(Command::FeedbackSetup { open: false });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            advanced_checkbox(ui, session, out);
            super::volume_dialog::button(ui);
        });
    });
    super::volume_dialog::window(ui.ctx(), session, out);
    let p = &session.trainer().protocol;
    ui.add_space(4.0);
    ui.heading(RichText::new(crate::i18n::protocol_title(p)).size(24.0));
    ui.weak(t!("feedback-setup-hint"));
    if session.state().settings.advanced_setup {
        show_all_checkbox(ui, session, out);
    }
    ui.add_space(8.0);
    let layers = &session.state().layers;
    for kind in LayerKind::ALL {
        if layers.count(kind) == 0 {
            continue; // only layers present in the session are shown
        }
        ui.label(RichText::new(kind_title(kind)).strong());
        for l in layers.of_kind(kind) {
            super::layer_card::show(ui, session, l, out);
        }
        ui.add_space(8.0);
    }
    if LayerKind::ALL.iter().any(|k| layers.count(*k) > 1) {
        ui.weak(t!("feedback-layer-extra-note"));
    }
    add_menu(ui, session, out);
    super::layer_dialog::show(ui.ctx(), session, out);
}

/// "Advanced" (also in Settings > Training): the Engine chip and dialog and
/// "Show all details". Off, the protocol decides the engine (read-only line).
pub(super) fn advanced_checkbox(ui: &mut egui::Ui, session: &Session, out: &mut Vec<Command>) {
    let mut on = session.state().settings.advanced_setup;
    if ui.checkbox(&mut on, t!("layer-advanced")).on_hover_text(t!("layer-advanced-about")).changed() {
        out.push(Command::SettingsSet(SettingsPatch { advanced_setup: Some(on), ..Default::default() }));
    }
}

/// "Show all details" (also in Settings > Training); only shown in Advanced.
pub(super) fn show_all_checkbox(ui: &mut egui::Ui, session: &Session, out: &mut Vec<Command>) {
    let mut on = session.state().settings.show_all_details;
    if ui.checkbox(&mut on, t!("layer-show-all")).on_hover_text(t!("layer-show-all-about")).changed() {
        out.push(Command::SettingsSet(SettingsPatch { show_all_details: Some(on), ..Default::default() }));
    }
}

fn add_menu(ui: &mut egui::Ui, session: &Session, out: &mut Vec<Command>) {
    let can = session.enabled("layers.add");
    ui.horizontal(|ui| {
        ui.add_enabled_ui(can.is_ok(), |ui| {
            ui.menu_button(t!("feedback-layer-add"), |ui| {
                let items = [
                    (LayerKind::Background, t!("feedback-layer-add-background")),
                    (LayerKind::Feedback, t!("feedback-layer-add-feedback")),
                    (LayerKind::Guardrail, t!("feedback-layer-add-guardrail")),
                ];
                for (kind, label) in items {
                    let full = session.state().layers.count(kind) >= nf_core::layers::MAX_PER_KIND;
                    if ui.add_enabled(!full, egui::Button::new(label)).clicked() {
                        out.push(Command::LayersAdd { kind, settings: LayerPatch::default() });
                        ui.close();
                    }
                }
            });
        });
        if ui.add_enabled(session.enabled("layers.reset").is_ok(), egui::Button::new(t!("feedback-layer-reset"))).clicked() {
            out.push(Command::LayersReset);
        }
    });
}

#[cfg(test)]
#[path = "feedback_setup_tests.rs"]
mod tests;
