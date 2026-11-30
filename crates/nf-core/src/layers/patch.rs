//! `layers.add` / `layers.set` settings: validate first, then apply.

use super::{LayerConfig, LayerKind, MusicSettings};
use nf_audio::{Background, BinauralPreset, GuardSound, RewardOutput};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `layers.set` / `layers.add` settings; omitted fields keep their value. A
/// field that does not belong to the layer's kind is an error.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayerPatch {
    /// Background: drone | drone_loop | rain | binaural | music (remove the layer for none).
    #[serde(default)]
    pub sound: Option<Background>,
    /// Feedback: chime | rain | binaural | music | none.
    #[serde(default)]
    pub output: Option<RewardOutput>,
    /// Feedback with output `binaural`.
    #[serde(default)]
    pub binaural: Option<BinauralPreset>,
    /// Guardrail: soft_bowl | chime | cough | alarm | none.
    #[serde(default)]
    pub guard_sound: Option<GuardSound>,
    /// All kinds, 0..=1: relative to the group volume (`volume.set`).
    #[serde(default)]
    pub volume: Option<f64>,
    /// Background / feedback: music folder; "" clears it.
    #[serde(default)]
    pub music_folder: Option<String>,
    /// Background / feedback: low-pass range, Hz (200..=8000, max at least 50 above min).
    #[serde(default)]
    pub music_min_hz: Option<f64>,
    #[serde(default)]
    pub music_max_hz: Option<f64>,
    /// Background / feedback: high scores close the filter.
    #[serde(default)]
    pub music_invert: Option<bool>,
    /// Background / feedback: shuffle the track order.
    #[serde(default)]
    pub music_shuffle: Option<bool>,
}

fn wrong(field: &str, kind: LayerKind) -> String {
    format!("`{field}` does not apply to a {} layer", kind.label().to_lowercase())
}

impl LayerPatch {
    /// First set field that belongs to another kind.
    fn foreign_field(&self, kind: LayerKind) -> Option<&'static str> {
        let set = [
            ("sound", self.sound.is_some(), LayerKind::Background),
            ("output", self.output.is_some(), LayerKind::Feedback),
            ("binaural", self.binaural.is_some(), LayerKind::Feedback),
            ("guard_sound", self.guard_sound.is_some(), LayerKind::Guardrail),
        ];
        set.iter().find(|(_, on, k)| *on && *k != kind).map(|(f, ..)| *f).or_else(|| self.foreign_music_field(kind))
    }

    fn foreign_music_field(&self, kind: LayerKind) -> Option<&'static str> {
        let set = [
            ("music_folder", self.music_folder.is_some()),
            ("music_min_hz", self.music_min_hz.is_some()),
            ("music_max_hz", self.music_max_hz.is_some()),
            ("music_invert", self.music_invert.is_some()),
            ("music_shuffle", self.music_shuffle.is_some()),
        ];
        set.iter().find(|(_, on)| *on && kind == LayerKind::Guardrail).map(|(f, _)| *f)
    }

    /// `music` with the music fields applied; errors leave nothing changed.
    fn apply_music(&self, m: &MusicSettings) -> Result<MusicSettings, String> {
        let mut m = m.clone();
        if let Some(f) = &self.music_folder {
            let f = f.trim();
            if f.len() > MusicSettings::MAX_FOLDER_LEN {
                return Err(format!("music_folder is longer than {} bytes", MusicSettings::MAX_FOLDER_LEN));
            }
            m.folder = Some(f.to_owned()).filter(|f| !f.is_empty());
        }
        m.min_hz = self.music_min_hz.unwrap_or(m.min_hz);
        m.max_hz = self.music_max_hz.unwrap_or(m.max_hz);
        let (lo, hi) = (MusicSettings::CUTOFF_MIN_HZ, MusicSettings::CUTOFF_MAX_HZ);
        if !(m.min_hz.is_finite() && m.max_hz.is_finite() && m.min_hz >= lo && m.max_hz <= hi && m.min_hz + 50.0 <= m.max_hz) {
            return Err(format!("cutoff range must be within {lo}..={hi} Hz with max at least 50 Hz above min"));
        }
        m.invert = self.music_invert.unwrap_or(m.invert);
        m.shuffle = self.music_shuffle.unwrap_or(m.shuffle);
        Ok(m)
    }

    /// `cfg` with the patch applied; nothing changes on error.
    pub fn apply(&self, cfg: &LayerConfig) -> Result<LayerConfig, String> {
        let kind = cfg.kind();
        let cfg = cfg.clone();
        if let Some(v) = self.volume.filter(|v| !(0.0..=1.0).contains(v)) {
            return Err(format!("volume must be in [0, 1], got {v}"));
        }
        if let Some(f) = self.foreign_field(kind) {
            return Err(wrong(f, kind));
        }
        let vol = self.volume;
        Ok(match cfg {
            LayerConfig::Background { sound, volume, music } => {
                let sound = self.sound.unwrap_or(sound);
                if sound == Background::None {
                    return Err("a background layer needs a sound; remove the layer for none".into());
                }
                LayerConfig::Background { sound, volume: vol.unwrap_or(volume), music: self.apply_music(&music)? }
            }
            LayerConfig::Feedback { output, binaural, volume, music } => LayerConfig::Feedback {
                output: self.output.unwrap_or(output),
                binaural: self.binaural.unwrap_or(binaural),
                volume: vol.unwrap_or(volume),
                music: self.apply_music(&music)?,
            },
            LayerConfig::Guardrail { sound, volume } => {
                LayerConfig::Guardrail { sound: self.guard_sound.unwrap_or(sound), volume: vol.unwrap_or(volume) }
            }
        })
    }
}
