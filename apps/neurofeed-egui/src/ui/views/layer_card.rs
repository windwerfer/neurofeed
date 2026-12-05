//! One layer card of the session setup: the sentence, then either chips that
//! open one part each (default) or every part in place ("Show all details",
//! Advanced only). Outside Advanced the engine is a read-only line.

use super::layer_parts::{self, Part};
use super::{layer_dialog, layer_text};
use egui::{Label, RichText, Vec2};
use nf_core::layers::{Chips, Layer};
use nf_core::{Command, Session};

/// Longest chip value; the full text is in the tooltip.
const CHIP_CHARS: usize = 24;

pub(super) fn show(ui: &mut egui::Ui, session: &Session, l: &Layer, out: &mut Vec<Command>) {
    let state = session.state();
    egui::Frame::group(ui.style()).corner_radius(10.0).inner_margin(10.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        header(ui, session, l, out);
        if state.settings.all_details_shown() {
            for part in Part::of(&l.config) {
                ui.separator();
                ui.label(RichText::new(part.title()).strong());
                ui.push_id((l.id, part.title()), |ui| part.show(ui, session, l, out));
            }
        } else {
            chips(ui, l, state.settings.advanced_setup);
        }
        if state.layers.shows_volume(l.config.kind()) {
            layer_parts::volume(ui, l, out);
        }
    });
}

fn header(ui: &mut egui::Ui, session: &Session, l: &Layer, out: &mut Vec<Command>) {
    ui.horizontal_top(|ui| {
        let text_width = (ui.available_width() - 48.0).max(80.0);
        ui.vertical(|ui| {
            ui.set_width(text_width);
            ui.add(Label::new(RichText::new(layer_text::sentence(&l.config)).strong()).wrap());
        });
        let can = session.enabled("layers.remove").is_ok();
        if ui.add_enabled(can, egui::Button::new("✕")).on_hover_text(t!("feedback-layer-remove")).clicked() {
            out.push(Command::LayersRemove { id: l.id });
        }
    });
}

fn chips(ui: &mut egui::Ui, l: &Layer, advanced: bool) {
    let values = layer_text::chips(&l.config);
    let height = if crate::ui::layout::current(ui.ctx()).is_compact() { 40.0 } else { 28.0 };
    ui.horizontal_wrapped(|ui| {
        for part in Part::chips(&l.config, advanced) {
            let value = value(&values, part);
            let text = t!("layer-chip", name = part.title(), value = shorten(value));
            let chip = egui::Button::new(text).corner_radius(height / 2.0).min_size(Vec2::new(0.0, height));
            if ui.add(chip).on_hover_text(value).clicked() {
                layer_dialog::open(ui.ctx(), l.id, part);
            }
        }
    });
    if let Some(e) = l.config.engine().filter(|_| !advanced) {
        ui.add(Label::new(RichText::new(layer_text::engine_line(e)).weak()).wrap());
    }
}

fn value(c: &Chips, part: Part) -> &str {
    match part {
        Part::Sound => &c.sound,
        Part::Settings => &c.sound_settings,
        Part::Engine => c.engine.as_deref().unwrap_or_default(),
    }
}

/// At most [`CHIP_CHARS`] characters, so a chip always fits a phone.
fn shorten(s: &str) -> String {
    if s.chars().count() <= CHIP_CHARS {
        return s.to_owned();
    }
    let head: String = s.chars().take(CHIP_CHARS - 1).collect();
    format!("{}…", head.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_chip_values_are_cut_on_characters() {
        assert_eq!(shorten("Soft, 1x"), "Soft, 1x");
        let cut = shorten(&"ü".repeat(40));
        assert_eq!((cut.chars().count(), cut.ends_with('…')), (CHIP_CHARS, true));
    }
}
