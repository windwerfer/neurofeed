//! `layers.add` / `layers.set` settings: validate first, then apply.

use super::engine::{Baseline, EngineSettings, Measure, Trigger};
use super::{ChimeRepeat, ChimeSettings, ChimeTone, LayerConfig, LayerKind, MusicSettings};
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
    /// Feedback / guardrail with a chime or bowl: soft | bright (stored only).
    #[serde(default)]
    pub chime_tone: Option<ChimeTone>,
    /// Feedback / guardrail with a chime or bowl: once | while_in_zone (stored only).
    #[serde(default)]
    pub chime_repeat: Option<ChimeRepeat>,
    /// Feedback / guardrail: what is measured. Feedback: alpha, theta, beta,
    /// atr, tar, btr, alpha_variability; guardrail: delta, beta, drowsiness.
    /// All `engine_*` fields are stored only: the session still uses the
    /// protocol's scoring.
    #[serde(default)]
    pub engine_measure: Option<Measure>,
    /// Feedback / guardrail: channel names to use; [] = all good channels.
    #[serde(default)]
    pub engine_channels: Option<Vec<String>>,
    /// Feedback / guardrail: sound above or below the threshold.
    #[serde(default)]
    pub engine_trigger: Option<Trigger>,
    /// Feedback / guardrail: let the session pick the threshold.
    #[serde(default)]
    pub engine_threshold_auto: Option<bool>,
    /// Feedback / guardrail, 1..=99: manual threshold, percentile of the
    /// baseline. Turns auto off unless `engine_threshold_auto` is also given.
    #[serde(default)]
    pub engine_threshold_percentile: Option<u8>,
    /// Feedback / guardrail, 0..=60: seconds past the threshold before the sound.
    #[serde(default)]
    pub engine_hold_s: Option<f64>,
    /// Feedback / guardrail, 0..=30: averaging of the measure, s (0 = off).
    #[serde(default)]
    pub engine_smoothing_s: Option<f64>,
    /// Feedback / guardrail: adaptive | calibration.
    #[serde(default)]
    pub engine_baseline: Option<Baseline>,
}

fn wrong(field: &str, kind: LayerKind) -> String {
    format!("`{field}` does not apply to a {} layer", kind.label().to_lowercase())
}

impl LayerPatch {
    /// First set field that does not belong to a layer of `kind`.
    fn foreign_field(&self, kind: LayerKind) -> Option<&'static str> {
        use LayerKind::{Background as B, Feedback as F, Guardrail as G};
        let set: [(&'static str, bool, &[LayerKind]); 19] = [
            ("sound", self.sound.is_some(), &[B]),
            ("output", self.output.is_some(), &[F]),
            ("binaural", self.binaural.is_some(), &[F]),
            ("guard_sound", self.guard_sound.is_some(), &[G]),
            ("music_folder", self.music_folder.is_some(), &[B, F]),
            ("music_min_hz", self.music_min_hz.is_some(), &[B, F]),
            ("music_max_hz", self.music_max_hz.is_some(), &[B, F]),
            ("music_invert", self.music_invert.is_some(), &[B, F]),
            ("music_shuffle", self.music_shuffle.is_some(), &[B, F]),
            ("chime_tone", self.chime_tone.is_some(), &[F, G]),
            ("chime_repeat", self.chime_repeat.is_some(), &[F, G]),
            ("engine_measure", self.engine_measure.is_some(), &[F, G]),
            ("engine_channels", self.engine_channels.is_some(), &[F, G]),
            ("engine_trigger", self.engine_trigger.is_some(), &[F, G]),
            ("engine_threshold_auto", self.engine_threshold_auto.is_some(), &[F, G]),
            ("engine_threshold_percentile", self.engine_threshold_percentile.is_some(), &[F, G]),
            ("engine_hold_s", self.engine_hold_s.is_some(), &[F, G]),
            ("engine_smoothing_s", self.engine_smoothing_s.is_some(), &[F, G]),
            ("engine_baseline", self.engine_baseline.is_some(), &[F, G]),
        ];
        set.iter().find(|(_, on, kinds)| *on && !kinds.contains(&kind)).map(|(f, ..)| *f)
    }

    fn apply_chime(&self, c: ChimeSettings) -> ChimeSettings {
        ChimeSettings { tone: self.chime_tone.unwrap_or(c.tone), repeat: self.chime_repeat.unwrap_or(c.repeat) }
    }

    /// `e` with the engine fields applied. A percentile given without
    /// `engine_threshold_auto` switches auto off, so it never does nothing.
    fn apply_engine(&self, e: &EngineSettings, kind: LayerKind) -> Result<EngineSettings, String> {
        let manual = self.engine_threshold_percentile.map(|_| false);
        let channels = self.engine_channels.as_ref().map(|c| c.iter().map(|n| n.trim().to_owned()).collect());
        let e = EngineSettings {
            measure: self.engine_measure.unwrap_or(e.measure),
            channels: channels.unwrap_or_else(|| e.channels.clone()),
            trigger: self.engine_trigger.unwrap_or(e.trigger),
            threshold_auto: self.engine_threshold_auto.or(manual).unwrap_or(e.threshold_auto),
            threshold_percentile: self.engine_threshold_percentile.unwrap_or(e.threshold_percentile),
            hold_s: self.engine_hold_s.unwrap_or(e.hold_s),
            smoothing_s: self.engine_smoothing_s.unwrap_or(e.smoothing_s),
            baseline: self.engine_baseline.unwrap_or(e.baseline),
        };
        e.validate(kind).map(|()| e)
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
        // `audio.set` allows a wider range; only an edit of the range is checked,
        // so such a value never blocks the layer's other settings.
        let edited = self.music_min_hz.is_some() || self.music_max_hz.is_some();
        if edited && !(m.min_hz.is_finite() && m.max_hz.is_finite() && m.min_hz >= lo && m.max_hz <= hi && m.min_hz + 50.0 <= m.max_hz) {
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
            LayerConfig::Feedback { output, binaural, volume, music, chime, engine } => LayerConfig::Feedback {
                output: self.output.unwrap_or(output),
                binaural: self.binaural.unwrap_or(binaural),
                volume: vol.unwrap_or(volume),
                music: self.apply_music(&music)?,
                chime: self.apply_chime(chime),
                engine: self.apply_engine(&engine, kind)?,
            },
            LayerConfig::Guardrail { sound, volume, chime, engine } => LayerConfig::Guardrail {
                sound: self.guard_sound.unwrap_or(sound),
                volume: vol.unwrap_or(volume),
                chime: self.apply_chime(chime),
                engine: self.apply_engine(&engine, kind)?,
            },
        })
    }
}
