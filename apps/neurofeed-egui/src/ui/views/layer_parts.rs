//! The three parts of a layer (sound, sound settings, engine). Each part is
//! drawn by one function, used by its dialog and by the full card, so the
//! two modes cannot drift apart.

use super::layer_text::{BACKGROUNDS, GUARDS, REWARDS};
use nf_core::layers::{ChimeRepeat, ChimeSettings, ChimeTone, Layer, LayerConfig, LayerPatch};
use nf_core::nf_audio::{BinauralPreset, RewardOutput};
use nf_core::{Command, Session};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Sound,
    Settings,
    Engine,
}

impl Part {
    /// The parts a layer has, in display order (background: no engine).
    pub(super) fn of(c: &LayerConfig) -> &'static [Part] {
        if c.engine().is_some() {
            &[Part::Sound, Part::Settings, Part::Engine]
        } else {
            &[Part::Sound, Part::Settings]
        }
    }

    /// The parts with a chip: Engine only in Advanced mode.
    pub(super) fn chips(c: &LayerConfig, advanced: bool) -> impl Iterator<Item = Part> {
        Self::of(c).iter().copied().filter(move |p| advanced || *p != Part::Engine)
    }

    pub(super) fn title(self) -> String {
        match self {
            Part::Sound => t!("layer-part-sound"),
            Part::Settings => t!("layer-part-settings"),
            Part::Engine => t!("layer-part-engine"),
        }
    }

    pub(super) fn show(self, ui: &mut egui::Ui, session: &Session, l: &Layer, out: &mut Vec<Command>) {
        match self {
            Part::Sound => sound(ui, l, out),
            Part::Settings => settings(ui, l, out),
            Part::Engine => {
                if let Some(e) = l.config.engine() {
                    super::layer_engine::show(ui, session, l, e, out);
                }
            }
        }
    }
}

pub(super) fn set(out: &mut Vec<Command>, id: u32, settings: LayerPatch) {
    out.push(Command::LayersSet { id, settings });
}

/// One wrapped row of options; `pick` gets a newly chosen value.
pub(super) fn choice<T: PartialEq + Copy>(ui: &mut egui::Ui, cur: T, options: &[(T, &str)], mut pick: impl FnMut(T)) {
    ui.horizontal_wrapped(|ui| {
        for (v, key) in options {
            if ui.selectable_label(cur == *v, crate::i18n::tr(key, &[])).clicked() && cur != *v {
                pick(*v);
            }
        }
    });
}

/// A slider that previews while dragging and returns the value once, on release.
pub(super) fn commit_slider(
    ui: &mut egui::Ui,
    salt: (&'static str, u32),
    cur: f64,
    make: impl for<'a> FnOnce(&'a mut f64) -> egui::Slider<'a>,
) -> Option<f64> {
    let key = ui.scope_id().with(salt);
    let mut v = ui.data(|d| d.get_temp::<f64>(key)).unwrap_or(cur);
    let r = ui.add(make(&mut v));
    if r.dragged() || r.has_focus() {
        ui.data_mut(|d| d.insert_temp(key, v));
    } else {
        ui.data_mut(|d| d.remove::<f64>(key));
    }
    (r.drag_stopped() || (r.changed() && !r.dragged())).then_some(v)
}

/// Sound type, and the folder when it is music.
fn sound(ui: &mut egui::Ui, l: &Layer, out: &mut Vec<Command>) {
    match &l.config {
        LayerConfig::Background { sound, .. } => {
            choice(ui, *sound, &BACKGROUNDS, |s| set(out, l.id, LayerPatch { sound: Some(s), ..Default::default() }));
        }
        LayerConfig::Feedback { output, .. } => {
            choice(ui, *output, &REWARDS, |o| set(out, l.id, LayerPatch { output: Some(o), ..Default::default() }));
        }
        LayerConfig::Guardrail { sound, .. } => {
            choice(ui, *sound, &GUARDS, |g| set(out, l.id, LayerPatch { guard_sound: Some(g), ..Default::default() }));
        }
    }
    if let Some(m) = l.config.music() {
        super::layer_music::folder_row(ui, l.id, m, out);
    }
}

/// Only what the chosen sound uses.
fn settings(ui: &mut egui::Ui, l: &Layer, out: &mut Vec<Command>) {
    if let Some(m) = l.config.music() {
        super::layer_music::filter(ui, l, m, out);
    } else if let Some(c) = l.config.chime() {
        chime(ui, l.id, *c, out);
    } else if let LayerConfig::Feedback { output: RewardOutput::Binaural, binaural, .. } = &l.config {
        preset_combo(ui, l.id, *binaural, out);
    } else {
        ui.weak(t!("layer-no-settings"));
    }
}

fn chime(ui: &mut egui::Ui, id: u32, c: ChimeSettings, out: &mut Vec<Command>) {
    let tones = [(ChimeTone::Soft, "layer-chime-soft"), (ChimeTone::Bright, "layer-chime-bright")];
    let repeats = [(ChimeRepeat::Once, "layer-chime-once"), (ChimeRepeat::WhileInZone, "layer-chime-while")];
    ui.label(t!("layer-chime-tone"));
    choice(ui, c.tone, &tones, |v| set(out, id, LayerPatch { chime_tone: Some(v), ..Default::default() }));
    ui.label(t!("layer-chime-repeat"));
    choice(ui, c.repeat, &repeats, |v| set(out, id, LayerPatch { chime_repeat: Some(v), ..Default::default() }));
    ui.weak(t!("layer-stored-only"));
}

fn preset_combo(ui: &mut egui::Ui, id: u32, cur: BinauralPreset, out: &mut Vec<Command>) {
    egui::ComboBox::from_id_salt(("layer_preset", id)).selected_text(cur.label()).show_ui(ui, |ui| {
        for p in BinauralPreset::ALL {
            let (label, about, ..) = p.spec();
            if ui.selectable_label(cur == p, label).on_hover_text(about).clicked() && cur != p {
                set(out, id, LayerPatch { binaural: Some(p), ..Default::default() });
            }
        }
    });
}

/// The layer's own volume (the card shows it only when its group has several layers).
pub(super) fn volume(ui: &mut egui::Ui, l: &Layer, out: &mut Vec<Command>) {
    let label = t!("feedback-layer-volume");
    let changed =
        commit_slider(ui, ("layer_vol", l.id), l.config.volume(), |v| egui::Slider::new(v, 0.0..=1.0).fixed_decimals(2).text(label));
    if let Some(v) = changed {
        set(out, l.id, LayerPatch { volume: Some(v), ..Default::default() });
    }
}
