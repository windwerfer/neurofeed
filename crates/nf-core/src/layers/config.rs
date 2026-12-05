//! Settings of one layer: the sound of each kind, the music block, the chime
//! block and (feedback, guardrail) the engine settings.

use super::{EngineSettings, LayerKind};
use nf_audio::{AudioSettings, Background, BinauralPreset, GuardSound, RewardOutput};
use nf_feedback::Protocol;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Music source and filter of one layer (used when its sound is Music).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MusicSettings {
    /// Folder with .ogg/.mp3/.flac/.wav; `None` = not chosen.
    pub folder: Option<String>,
    /// Low-pass range, Hz, mapped from score 0..100.
    pub min_hz: f64,
    pub max_hz: f64,
    /// High scores close the filter instead of opening it.
    pub invert: bool,
    /// Play the tracks in random order.
    pub shuffle: bool,
}

impl MusicSettings {
    /// Cutoff slider bounds, Hz.
    pub const CUTOFF_MIN_HZ: f64 = 200.0;
    pub const CUTOFF_MAX_HZ: f64 = 8000.0;
    /// Longest folder path accepted.
    pub const MAX_FOLDER_LEN: usize = 1024;

    /// Collapsed sub-line: "<folder> • low-pass 200–8000 Hz".
    pub fn summary(&self) -> String {
        let name = self.folder.as_deref().map(folder_name).filter(|n| !n.is_empty()).unwrap_or("no folder");
        let inv = if self.invert { " (inverted)" } else { "" };
        format!("{name} • low-pass {:.0}–{:.0} Hz{inv}", self.min_hz, self.max_hz)
    }
}

impl Default for MusicSettings {
    fn default() -> Self {
        let d = AudioSettings::default();
        Self { folder: None, min_hz: d.music_min_hz, max_hz: d.music_max_hz, invert: d.music_invert, shuffle: false }
    }
}

/// Last path component (either separator), for display.
pub(super) fn folder_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Character of a chime or bowl.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChimeTone {
    #[default]
    Soft,
    Bright,
}

/// How often a chime or bowl sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChimeRepeat {
    /// Once on entering the zone.
    #[default]
    Once,
    /// Again and again while in the zone.
    WhileInZone,
}

/// Chime / bowl settings of one layer (stored only; the mixer ignores them).
/// The defaults are what the mixer plays today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ChimeSettings {
    pub tone: ChimeTone,
    pub repeat: ChimeRepeat,
}

impl ChimeSettings {
    /// Guard one-shots repeat (rate-limited) while the warning lasts.
    pub fn guardrail() -> Self {
        Self { tone: ChimeTone::Soft, repeat: ChimeRepeat::WhileInZone }
    }
}

/// Per-kind settings of one layer. `volume` is 0..=1, relative inside the group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LayerConfig {
    Background {
        sound: Background,
        volume: f64,
        music: MusicSettings,
    },
    Feedback {
        output: RewardOutput,
        binaural: BinauralPreset,
        volume: f64,
        music: MusicSettings,
        #[serde(default)]
        chime: ChimeSettings,
        #[serde(default)]
        engine: EngineSettings,
    },
    Guardrail {
        sound: GuardSound,
        volume: f64,
        #[serde(default = "ChimeSettings::guardrail")]
        chime: ChimeSettings,
        #[serde(default = "EngineSettings::guardrail")]
        engine: EngineSettings,
    },
}

impl LayerConfig {
    pub fn kind(&self) -> LayerKind {
        match self {
            Self::Background { .. } => LayerKind::Background,
            Self::Feedback { .. } => LayerKind::Feedback,
            Self::Guardrail { .. } => LayerKind::Guardrail,
        }
    }

    /// A new layer of `kind` under `p`: its engine settings match the protocol.
    pub fn default_for(kind: LayerKind, p: &Protocol) -> Self {
        let mut cfg = Self::default_of(kind);
        if let Self::Feedback { engine, .. } | Self::Guardrail { engine, .. } = &mut cfg {
            *engine = EngineSettings::for_layer(kind, p);
        }
        cfg
    }

    /// A new layer of `kind` with the default sounds, whatever the protocol.
    pub fn default_of(kind: LayerKind) -> Self {
        let d = AudioSettings::default();
        match kind {
            LayerKind::Background => Self::Background { sound: d.background, volume: 1.0, music: MusicSettings::default() },
            LayerKind::Feedback => Self::Feedback {
                output: d.reward,
                binaural: d.binaural,
                volume: 1.0,
                music: MusicSettings::default(),
                chime: ChimeSettings::default(),
                engine: EngineSettings::default(),
            },
            LayerKind::Guardrail => {
                Self::Guardrail { sound: d.guard, volume: 1.0, chime: ChimeSettings::guardrail(), engine: EngineSettings::guardrail() }
            }
        }
    }

    /// The music settings, when the layer's sound is Music.
    pub fn music(&self) -> Option<&MusicSettings> {
        match self {
            Self::Background { sound: Background::Music, music, .. } | Self::Feedback { output: RewardOutput::Music, music, .. } => {
                Some(music)
            }
            _ => None,
        }
    }

    /// The chime settings, when the layer's sound is a chime or bowl.
    pub fn chime(&self) -> Option<&ChimeSettings> {
        match self {
            Self::Feedback { output: RewardOutput::Chime, chime, .. }
            | Self::Guardrail { sound: GuardSound::Chime | GuardSound::SoftBowl, chime, .. } => Some(chime),
            _ => None,
        }
    }

    /// The engine settings; a background layer has none.
    pub fn engine(&self) -> Option<&EngineSettings> {
        match self {
            Self::Background { .. } => None,
            Self::Feedback { engine, .. } | Self::Guardrail { engine, .. } => Some(engine),
        }
    }

    pub fn volume(&self) -> f64 {
        match self {
            Self::Background { volume, .. } | Self::Feedback { volume, .. } | Self::Guardrail { volume, .. } => *volume,
        }
    }

    /// One-line summary for the tile subtitle.
    pub fn summary(&self) -> String {
        match self {
            Self::Background { sound: Background::Music, music, .. } | Self::Feedback { output: RewardOutput::Music, music, .. } => {
                music.summary()
            }
            Self::Background { sound, .. } => format!("{sound:?}"),
            Self::Feedback { output: RewardOutput::Binaural, binaural, .. } => format!("Binaural · {}", binaural.label()),
            Self::Feedback { output, .. } => format!("{output:?}"),
            Self::Guardrail { sound, .. } => format!("{sound:?}"),
        }
    }
}
