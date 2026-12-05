//! The session's layer stack: what sounds and guards during a session.
//!
//! A protocol is only the *template* that seeds the stack ([`LayerStack::seed`]);
//! an edited stack is remembered per protocol ([`SavedStacks`]) until
//! `layers.reset`. The stack is always sorted
//! Background → Feedback → Guardrail (new layers slot into their section, in
//! insertion order), each kind may appear several times, and a kind with no
//! layer is simply absent.
//!
//! Stage 1: the audio / feedback engine still has one slot per kind
//! (`AudioSettings`, `Trainer::guard`). The *first* layer of a kind is mapped
//! onto that slot ([`push`] after layer commands, [`pull`] after `audio.set` /
//! `guard.set`), so the existing path behaves as before. Further layers are
//! stored and shown but not rendered yet.
//!
//! Volumes: the **group** volume (master, background, feedback, guardrail,
//! intro, end bell) lives in `AudioSettings` and is the main control. A
//! layer's own `volume` (0..=1, default 1) is relative inside its group and is
//! only shown when the group has several layers ([`LayerStack::shows_volume`]).
//! The engine does not apply the per-layer volume yet.
//!
//! Chime settings and [`EngineSettings`] are stored per layer only; the mixer
//! and the feedback engine do not read them yet.

mod config;
mod engine;
mod mapping;
mod patch;
mod saved;
#[cfg(test)]
mod tests;
mod text;

pub use config::{ChimeRepeat, ChimeSettings, ChimeTone, LayerConfig, MusicSettings};
pub use engine::{Baseline, EngineSettings, Measure, Trigger};
pub use mapping::{pull, push, Caps};
pub use patch::LayerPatch;
pub use saved::{forget, lenient, remember, SavedStacks, MAX_SAVED};
pub use text::Chips;

use mapping::music_of;
use nf_audio::{AudioSettings, Background};
use nf_feedback::Protocol;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Most layers of one kind, and in total.
pub const MAX_PER_KIND: usize = 4;
pub const MAX_LAYERS: usize = 8;

/// Section of the stack, in display order (the derived `Ord` is the sort key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    /// Static sound, no feedback.
    Background,
    /// Sound that follows the reward (classic feedback, binaural, music).
    Feedback,
    /// Drowsiness / quality guard warning.
    Guardrail,
}

impl LayerKind {
    pub const ALL: [LayerKind; 3] = [Self::Background, Self::Feedback, Self::Guardrail];

    pub fn label(self) -> &'static str {
        match self {
            Self::Background => "Background sounds",
            Self::Feedback => "Feedback",
            Self::Guardrail => "Guardrail",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Layer {
    /// Stable within the session; never reused.
    pub id: u32,
    #[serde(flatten)]
    pub config: LayerConfig,
}

/// The stack, always sorted by [`LayerKind`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LayerStack {
    layers: Vec<Layer>,
    next_id: u32,
    /// Protocol that seeded the stack (the template; edits do not follow it).
    pub seeded_from: String,
}

impl LayerStack {
    /// The template: the protocol's lanes, with the sounds the user has chosen
    /// (`audio`) and the guard switch (`guard`).
    pub fn seed(p: &Protocol, audio: &AudioSettings, guard: bool, music_dir: Option<&str>) -> Self {
        let mut s = Self { seeded_from: p.id.clone(), ..Self::default() };
        if audio.background != Background::None {
            s.insert(LayerConfig::Background { sound: audio.background, volume: 1.0, music: MusicSettings::default() });
        }
        if !p.guard_only {
            s.insert(LayerConfig::Feedback {
                output: audio.reward,
                binaural: audio.binaural,
                volume: 1.0,
                music: music_of(audio, music_dir),
                chime: ChimeSettings::default(),
                engine: EngineSettings::for_layer(LayerKind::Feedback, p),
            });
        }
        if p.guard.is_some() && guard {
            s.insert(LayerConfig::Guardrail {
                sound: audio.guard,
                volume: 1.0,
                chime: ChimeSettings::guardrail(),
                engine: EngineSettings::for_layer(LayerKind::Guardrail, p),
            });
        }
        s
    }

    /// Sorted: Background, Feedback, Guardrail; insertion order inside a kind.
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    pub fn of_kind(&self, kind: LayerKind) -> impl Iterator<Item = &Layer> {
        self.layers.iter().filter(move |l| l.config.kind() == kind)
    }

    pub fn count(&self, kind: LayerKind) -> usize {
        self.of_kind(kind).count()
    }

    /// A layer's own volume slider is shown only when its group has several
    /// layers; with one layer the group slider is the control.
    pub fn shows_volume(&self, kind: LayerKind) -> bool {
        self.count(kind) > 1
    }

    pub fn get(&self, id: u32) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    /// The layer the engine renders for `kind`.
    pub fn primary(&self, kind: LayerKind) -> Option<&Layer> {
        self.of_kind(kind).next()
    }

    fn insert(&mut self, config: LayerConfig) -> u32 {
        self.next_id = self.next_id.saturating_add(1);
        let (id, kind) = (self.next_id, config.kind());
        let at = self.layers.partition_point(|l| l.config.kind() <= kind);
        self.layers.insert(at, Layer { id, config });
        id
    }

    /// Add a layer into its section; returns its id.
    pub fn add(&mut self, config: LayerConfig) -> Result<u32, String> {
        let kind = config.kind();
        if self.count(kind) >= MAX_PER_KIND {
            return Err(format!("at most {MAX_PER_KIND} {} layers", kind.label().to_lowercase()));
        }
        if self.layers.len() >= MAX_LAYERS {
            return Err(format!("at most {MAX_LAYERS} layers"));
        }
        Ok(self.insert(config))
    }

    pub fn remove(&mut self, id: u32) -> Result<Layer, String> {
        let at = self.layers.iter().position(|l| l.id == id).ok_or_else(|| format!("no layer {id}"))?;
        Ok(self.layers.remove(at))
    }

    pub fn configure(&mut self, id: u32, patch: &LayerPatch) -> Result<Layer, String> {
        let layer = self.layers.iter_mut().find(|l| l.id == id).ok_or_else(|| format!("no layer {id}"))?;
        layer.config = patch.apply(&layer.config)?;
        Ok(layer.clone())
    }

    fn remove_kind(&mut self, kind: LayerKind) {
        self.layers.retain(|l| l.config.kind() != kind);
    }

    /// Make `config` the first layer of its kind (insert when none), but keep
    /// that layer's own volume and the settings the engine slot does not carry.
    fn set_primary(&mut self, config: LayerConfig) {
        let kind = config.kind();
        match self.layers.iter_mut().find(|l| l.config.kind() == kind) {
            Some(l) => l.config = config,
            None => {
                self.insert(config);
            }
        }
    }
}

/// Most recently used protocols kept (the start screen shows [`RECENT_SHOWN`]).
pub const RECENT_KEPT: usize = 6;
pub const RECENT_SHOWN: usize = 3;

/// Move `id` to the front of `recent` (no duplicates, bounded).
pub fn touch_recent(recent: &mut Vec<String>, id: &str) {
    recent.retain(|r| r != id);
    recent.insert(0, id.to_owned());
    recent.truncate(RECENT_KEPT);
}
