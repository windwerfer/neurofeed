//! The Engine part of a Feedback / Guardrail layer: measure, channels,
//! trigger, threshold, hold time and, under "Advanced", smoothing and
//! baseline. Stored per layer; sessions do not use it yet, and it says so.

use super::layer_parts::{choice, commit_slider, set};
use super::layer_text::measure;
use nf_core::layers::{Baseline, EngineSettings, Layer, LayerPatch, Measure, Trigger};
use nf_core::{Command, Session};

pub(super) fn show(ui: &mut egui::Ui, session: &Session, l: &Layer, e: &EngineSettings, out: &mut Vec<Command>) {
    ui.weak(t!("layer-engine-stored-only"));
    ui.add_space(4.0);
    measure_row(ui, l, e, out);
    channels_row(ui, session, l.id, e, out);
    ui.label(t!("layer-engine-trigger"));
    let triggers = [(Trigger::Above, "layer-engine-above"), (Trigger::Below, "layer-engine-below")];
    choice(ui, e.trigger, &triggers, |t| set(out, l.id, LayerPatch { engine_trigger: Some(t), ..Default::default() }));
    threshold(ui, l.id, e, out);
    ui.label(t!("layer-engine-hold"));
    if let Some(v) = seconds(ui, ("layer_hold", l.id), e.hold_s, EngineSettings::HOLD_MAX_S) {
        set(out, l.id, LayerPatch { engine_hold_s: Some(v), ..Default::default() });
    }
    egui::CollapsingHeader::new(t!("layer-engine-advanced")).id_salt(("layer_advanced", l.id)).show(ui, |ui| advanced(ui, l.id, e, out));
}

fn seconds(ui: &mut egui::Ui, salt: (&'static str, u32), cur: f64, max: f64) -> Option<f64> {
    commit_slider(ui, salt, cur, |v| egui::Slider::new(v, 0.0..=max).step_by(0.5).suffix(" s"))
}

fn measure_row(ui: &mut egui::Ui, l: &Layer, e: &EngineSettings, out: &mut Vec<Command>) {
    ui.label(t!("layer-engine-measure"));
    egui::ComboBox::from_id_salt(("layer_measure", l.id)).selected_text(measure(e.measure)).show_ui(ui, |ui| {
        for m in Measure::options(l.config.kind()) {
            if ui.selectable_label(e.measure == *m, measure(*m)).clicked() && e.measure != *m {
                set(out, l.id, LayerPatch { engine_measure: Some(*m), ..Default::default() });
            }
        }
    });
}

/// The device's channels, then stored ones it does not have.
fn channel_names(device: &[String], stored: &[String]) -> Vec<String> {
    let mut names = device.to_vec();
    names.extend(stored.iter().filter(|c| !device.contains(c)).cloned());
    names
}

/// `chosen` with `name` switched. Empty means all channels, so the first tap
/// picks just that channel and removing the last one goes back to all.
fn toggled(chosen: &[String], name: &str) -> Vec<String> {
    let mut next: Vec<String> = chosen.iter().filter(|c| *c != name).cloned().collect();
    if next.len() == chosen.len() {
        next.push(name.to_owned());
    }
    next
}

fn channels_row(ui: &mut egui::Ui, session: &Session, id: u32, e: &EngineSettings, out: &mut Vec<Command>) {
    let device = session.state().device.as_ref().map_or(&[][..], |d| d.channels.as_slice());
    let names = channel_names(device, &e.channels);
    let mut pick = |channels| set(out, id, LayerPatch { engine_channels: Some(channels), ..Default::default() });
    ui.label(t!("layer-engine-channels"));
    ui.horizontal_wrapped(|ui| {
        let all = e.channels.is_empty();
        if ui.selectable_label(all, t!("layer-engine-all-channels")).clicked() && !all {
            pick(Vec::new());
        }
        for n in &names {
            if ui.selectable_label(e.channels.contains(n), n).clicked() {
                pick(toggled(&e.channels, n));
            }
        }
    });
    if names.is_empty() {
        ui.weak(t!("layer-engine-no-device"));
    }
}

fn threshold(ui: &mut egui::Ui, id: u32, e: &EngineSettings, out: &mut Vec<Command>) {
    ui.label(t!("layer-engine-threshold"));
    let mut auto = e.threshold_auto;
    if ui.checkbox(&mut auto, t!("layer-engine-auto")).changed() {
        set(out, id, LayerPatch { engine_threshold_auto: Some(auto), ..Default::default() });
    }
    let range = f64::from(EngineSettings::PERCENTILE_MIN)..=f64::from(EngineSettings::PERCENTILE_MAX);
    let cur = f64::from(e.threshold_percentile);
    let picked = ui
        .add_enabled_ui(!e.threshold_auto, |ui| {
            commit_slider(ui, ("layer_threshold", id), cur, |v| egui::Slider::new(v, range).integer().prefix("p"))
        })
        .inner;
    if let Some(v) = picked {
        // In range (slider) and whole; `as` saturates for anything else.
        set(out, id, LayerPatch { engine_threshold_percentile: Some(v.round() as u8), ..Default::default() });
    }
}

fn advanced(ui: &mut egui::Ui, id: u32, e: &EngineSettings, out: &mut Vec<Command>) {
    ui.label(t!("layer-engine-smoothing"));
    if let Some(v) = seconds(ui, ("layer_smoothing", id), e.smoothing_s, EngineSettings::SMOOTHING_MAX_S) {
        set(out, id, LayerPatch { engine_smoothing_s: Some(v), ..Default::default() });
    }
    ui.label(t!("layer-engine-baseline"));
    let options = [(Baseline::Adaptive, "layer-engine-adaptive"), (Baseline::Calibration, "layer-engine-calibration")];
    choice(ui, e.baseline, &options, |b| set(out, id, LayerPatch { engine_baseline: Some(b), ..Default::default() }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn channel_toggles_start_from_all_and_return_to_all() {
        assert_eq!(toggled(&[], "AF7"), v(&["AF7"]));
        assert_eq!(toggled(&v(&["AF7"]), "AF8"), v(&["AF7", "AF8"]));
        assert_eq!(toggled(&v(&["AF7", "AF8"]), "AF7"), v(&["AF8"]));
        assert!(toggled(&v(&["AF8"]), "AF8").is_empty(), "none chosen = all");
    }

    #[test]
    fn stored_channels_of_another_headset_stay_reachable() {
        assert_eq!(channel_names(&v(&["TP9", "AF7"]), &v(&["AF7", "C3"])), v(&["TP9", "AF7", "C3"]));
        assert!(channel_names(&[], &[]).is_empty());
    }
}
