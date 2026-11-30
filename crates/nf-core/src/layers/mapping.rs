//! First layer of a kind ↔ the engine's single slot per kind.

use super::{LayerConfig, LayerKind, LayerStack, MusicSettings};
use nf_audio::{AudioSettings, Background, RewardOutput};
use nf_feedback::Protocol;

/// What the current protocol allows the engine to do (stage 1 mapping).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// The protocol has a guard lane (`guard.set` works).
    pub guard: bool,
    /// No reward lane (Sleep Guard).
    pub guard_only: bool,
}

impl Caps {
    pub fn of(p: &Protocol) -> Self {
        Self { guard: p.guard.is_some(), guard_only: p.guard_only }
    }
}

/// Music settings the engine slot carries (the shuffle flag is layer-only).
pub(super) fn music_of(audio: &AudioSettings, dir: Option<&str>) -> MusicSettings {
    MusicSettings {
        folder: dir.map(str::to_owned),
        min_hz: audio.music_min_hz,
        max_hz: audio.music_max_hz,
        invert: audio.music_invert,
        shuffle: false,
    }
}

/// Stack → engine slots (after a layer command): the first layer of a kind
/// drives its slot; no layer of a kind silences / disables it. Group volumes
/// are not touched (they belong to `AudioSettings`).
pub fn push(stack: &LayerStack, audio: &mut AudioSettings, guard: &mut bool, music_dir: &mut Option<String>, caps: Caps) {
    match stack.primary(LayerKind::Background).map(|l| &l.config) {
        Some(LayerConfig::Background { sound, .. }) => audio.background = *sound,
        _ => audio.background = Background::None,
    }
    match stack.primary(LayerKind::Feedback).map(|l| &l.config) {
        Some(LayerConfig::Feedback { output, binaural, music, .. }) => {
            (audio.reward, audio.binaural) = (*output, *binaural);
            (audio.music_min_hz, audio.music_max_hz, audio.music_invert) = (music.min_hz, music.max_hz, music.invert);
            music_dir.clone_from(&music.folder);
        }
        _ => audio.reward = RewardOutput::None,
    }
    match stack.primary(LayerKind::Guardrail).map(|l| &l.config) {
        Some(LayerConfig::Guardrail { sound, .. }) => {
            audio.guard = *sound;
            *guard = *guard || caps.guard;
        }
        _ if caps.guard => *guard = false,
        _ => {}
    }
    *audio = audio.sanitized();
}

/// Engine slots → stack (after `audio.set` / `guard.set`), so the old path and
/// the layers never disagree. Idempotent: `push` after `pull` changes nothing.
/// The first layer keeps its own volume and shuffle flag.
pub fn pull(stack: &mut LayerStack, audio: &AudioSettings, guard: bool, music_dir: Option<&str>, caps: Caps) {
    if audio.background == Background::None {
        stack.remove_kind(LayerKind::Background);
    } else {
        let mut cfg =
            stack.primary(LayerKind::Background).map_or_else(|| LayerConfig::default_of(LayerKind::Background), |l| l.config.clone());
        if let LayerConfig::Background { sound, .. } = &mut cfg {
            *sound = audio.background;
        }
        stack.set_primary(cfg);
    }
    if !caps.guard_only && (audio.reward != RewardOutput::None || stack.primary(LayerKind::Feedback).is_some()) {
        let mut cfg = stack.primary(LayerKind::Feedback).map_or_else(|| LayerConfig::default_of(LayerKind::Feedback), |l| l.config.clone());
        if let LayerConfig::Feedback { output, binaural, music, .. } = &mut cfg {
            (*output, *binaural) = (audio.reward, audio.binaural);
            let shuffle = music.shuffle;
            *music = MusicSettings { shuffle, ..music_of(audio, music_dir) };
        }
        stack.set_primary(cfg);
    }
    if caps.guard && !guard {
        stack.remove_kind(LayerKind::Guardrail);
    } else if caps.guard {
        let mut cfg =
            stack.primary(LayerKind::Guardrail).map_or_else(|| LayerConfig::default_of(LayerKind::Guardrail), |l| l.config.clone());
        if let LayerConfig::Guardrail { sound, .. } = &mut cfg {
            *sound = audio.guard;
        }
        stack.set_primary(cfg);
    }
}
