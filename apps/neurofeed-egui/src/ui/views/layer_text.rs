//! A layer in words, in the UI language: the card sentence and chip values.
//! Same rules as `nf_core::layers` (`LayerConfig::sentence` / `chips`, English
//! for MCP and CLI); a test keeps the English versions identical.

use crate::i18n::tr;
use nf_core::layers::{ChimeRepeat, ChimeTone, Chips, EngineSettings, LayerConfig, Measure, MusicSettings, Trigger};
use nf_core::nf_audio::{Background, GuardSound, RewardOutput};

pub(super) const REWARDS: [(RewardOutput, &str); 5] = [
    (RewardOutput::Chime, "sound-reward-chime"),
    (RewardOutput::Rain, "sound-reward-rain"),
    (RewardOutput::Binaural, "sound-reward-binaural"),
    (RewardOutput::Music, "sound-reward-music"),
    (RewardOutput::None, "sound-reward-none"),
];
/// No "None": a background layer without a sound is removed instead.
pub(super) const BACKGROUNDS: [(Background, &str); 5] = [
    (Background::Drone, "sound-bg-drone"),
    (Background::DroneLoop, "sound-bg-drone-loop"),
    (Background::Rain, "sound-bg-rain"),
    (Background::Binaural, "sound-bg-binaural"),
    (Background::Music, "sound-bg-music"),
];
pub(super) const GUARDS: [(GuardSound, &str); 5] = [
    (GuardSound::SoftBowl, "sound-guard-soft-bowl"),
    (GuardSound::Chime, "sound-guard-chime"),
    (GuardSound::Cough, "sound-guard-cough"),
    (GuardSound::Alarm, "sound-guard-alarm"),
    (GuardSound::None, "sound-guard-none"),
];

fn name<T: PartialEq>(list: &[(T, &str)], v: &T) -> String {
    list.iter().find(|(x, _)| x == v).map_or_else(|| t!("sound-bg-none"), |(_, key)| tr(key, &[]))
}

/// "Alarm" without the menu's "(ramps up)".
fn guard_name(s: GuardSound) -> String {
    if s == GuardSound::Alarm {
        t!("layer-guard-alarm")
    } else {
        name(&GUARDS, &s)
    }
}

fn slug(m: Measure) -> &'static str {
    match m {
        Measure::Atr => "atr",
        Measure::Tar => "tar",
        Measure::Btr => "btr",
        Measure::Alpha => "alpha",
        Measure::Theta => "theta",
        Measure::Beta => "beta",
        Measure::Delta => "delta",
        Measure::AlphaVariability => "alpha-variability",
        Measure::Drowsiness => "drowsiness",
    }
}

pub(super) fn measure(m: Measure) -> String {
    tr(&format!("layer-measure-{}", slug(m)), &[])
}

fn when(what: String, e: &EngineSettings, level: String) -> String {
    let measure = tr(&format!("layer-say-{}", slug(e.measure)), &[]);
    if e.hold_s > 0.0 {
        t!("layer-say-when-hold", what = what, measure = measure, level = level, s = e.hold_s.to_string())
    } else {
        t!("layer-say-when", what = what, measure = measure, level = level)
    }
}

fn action(o: RewardOutput, invert: bool) -> Option<String> {
    match o {
        RewardOutput::Chime => Some(t!("layer-action-chime")),
        RewardOutput::Rain => Some(t!("layer-action-rain")),
        RewardOutput::Binaural => Some(t!("layer-action-binaural")),
        RewardOutput::Music if invert => Some(t!("layer-action-music-invert")),
        RewardOutput::Music => Some(t!("layer-action-music")),
        RewardOutput::None => None,
    }
}

/// What the layer is set up to do, like "Chime when alpha is high for 8 s".
pub(super) fn sentence(c: &LayerConfig) -> String {
    match c {
        LayerConfig::Background { sound: Background::Music, music, .. } => match music.folder_label() {
            Some(f) => t!("layer-say-music", folder = f.to_owned()),
            None => t!("layer-music-none"),
        },
        LayerConfig::Background { sound, .. } => t!("layer-say-background", sound = name(&BACKGROUNDS, sound)),
        LayerConfig::Feedback { output, music, engine, .. } => match action(*output, music.invert) {
            Some(what) if engine.trigger == Trigger::Above => when(what, engine, t!("layer-level-high")),
            Some(what) => when(what, engine, t!("layer-level-low")),
            None => t!("layer-say-no-feedback"),
        },
        LayerConfig::Guardrail { sound: GuardSound::None, .. } => t!("layer-say-no-warning"),
        LayerConfig::Guardrail { sound, engine, .. } => {
            let level = if engine.trigger == Trigger::Above { t!("layer-level-too-high") } else { t!("layer-level-too-low") };
            when(guard_name(*sound), engine, level)
        }
    }
}

/// The chip values of the layer's card.
pub(super) fn chips(c: &LayerConfig) -> Chips {
    let sound = match (c.music(), c) {
        (Some(m), _) => m.folder_label().map_or_else(|| t!("layer-music-none"), str::to_owned),
        (None, LayerConfig::Background { sound, .. }) => name(&BACKGROUNDS, sound),
        (None, LayerConfig::Feedback { output, .. }) => name(&REWARDS, output),
        (None, LayerConfig::Guardrail { sound, .. }) => guard_name(*sound),
    };
    Chips { sound, sound_settings: sound_settings(c), engine: c.engine().map(engine) }
}

fn low_pass(m: &MusicSettings) -> String {
    let mut parts = vec![t!("layer-low-pass", min = format!("{:.0}", m.min_hz), max = format!("{:.0}", m.max_hz))];
    if m.invert {
        parts.push(t!("layer-inverted"));
    }
    if m.shuffle {
        parts.push(t!("layer-shuffled"));
    }
    parts.join(", ")
}

fn sound_settings(c: &LayerConfig) -> String {
    if let Some(m) = c.music() {
        return low_pass(m);
    }
    if let Some(chime) = c.chime() {
        let tone = if chime.tone == ChimeTone::Soft { t!("layer-chime-soft") } else { t!("layer-chime-bright") };
        let repeat = if chime.repeat == ChimeRepeat::Once { t!("layer-chime-once-short") } else { t!("layer-chime-while-short") };
        return format!("{tone}, {repeat}");
    }
    match c {
        LayerConfig::Feedback { output: RewardOutput::Binaural, binaural, .. } => binaural.label().to_owned(),
        _ => t!("layer-standard"),
    }
}

/// The read-only engine line outside Advanced, like "Engine: Alpha up, all good channels".
pub(super) fn engine_line(e: &EngineSettings) -> String {
    let direction = if e.trigger == Trigger::Above { t!("layer-engine-up") } else { t!("layer-engine-down") };
    let channels = if e.channels.is_empty() { t!("layer-engine-all-channels-short") } else { e.channels.join(", ") };
    t!("layer-engine-line", measure = measure(e.measure), direction = direction, channels = channels)
}

fn engine(e: &EngineSettings) -> String {
    if e.hold_s > 0.0 {
        t!("layer-engine-hold-chip", measure = measure(e.measure), s = e.hold_s.to_string())
    } else {
        t!("layer-engine-at-once", measure = measure(e.measure))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use nf_core::layers::{LayerKind, LayerPatch};
    use nf_core::settings::Language;

    /// Every sound and measure, with and without hold, above and below.
    fn configs() -> Vec<LayerConfig> {
        let mut patches = Vec::new();
        for (s, _) in BACKGROUNDS {
            for folder in ["", "/m/calm"] {
                let p = LayerPatch { sound: Some(s), music_folder: Some(folder.into()), music_shuffle: Some(true), ..Default::default() };
                patches.push((LayerKind::Background, p));
            }
        }
        for trigger in [Trigger::Above, Trigger::Below] {
            for hold_s in [0.0, 2.5, 8.0] {
                let base = LayerPatch { engine_trigger: Some(trigger), engine_hold_s: Some(hold_s), ..Default::default() };
                for m in Measure::options(LayerKind::Feedback) {
                    for (o, _) in REWARDS {
                        let invert = Some(hold_s > 0.0);
                        let p = LayerPatch { output: Some(o), engine_measure: Some(*m), music_invert: invert, ..base.clone() };
                        patches.push((LayerKind::Feedback, p));
                    }
                }
                for m in Measure::options(LayerKind::Guardrail) {
                    for (g, _) in GUARDS {
                        let tone = Some(ChimeTone::Bright);
                        let p = LayerPatch { guard_sound: Some(g), engine_measure: Some(*m), chime_tone: tone, ..base.clone() };
                        patches.push((LayerKind::Guardrail, p));
                    }
                }
            }
        }
        patches.iter().map(|(k, p)| p.apply(&LayerConfig::default_of(*k)).unwrap()).collect()
    }

    #[test]
    fn english_texts_match_the_core() {
        let _g = crate::i18n::lang_lock();
        crate::i18n::set(Language::En);
        for c in configs() {
            assert_eq!(sentence(&c), c.sentence());
            assert_eq!(chips(&c), c.chips());
        }
    }

    #[test]
    fn german_texts_have_no_missing_keys() {
        let _g = crate::i18n::lang_lock();
        crate::i18n::set(Language::De);
        let hold = LayerPatch { engine_hold_s: Some(8.0), ..Default::default() };
        let c = hold.apply(&LayerConfig::default_of(LayerKind::Feedback)).unwrap();
        let text = sentence(&c);
        let all: Vec<String> = configs().iter().flat_map(|c| [sentence(c), format!("{:?}", chips(c))]).collect();
        crate::i18n::set(Language::En);
        assert_eq!(text, "Klangschale, wenn Alpha 8 s lang hoch ist");
        assert!(all.iter().all(|t| !t.contains("layer-") && !t.contains("sound-")), "{all:?}");
    }

    #[test]
    fn engine_line_names_measure_direction_and_channels() {
        let _g = crate::i18n::lang_lock();
        crate::i18n::set(Language::En);
        let mut e = EngineSettings::default();
        assert_eq!(engine_line(&e), "Engine: Alpha up, all good channels");
        e.measure = Measure::Theta;
        e.trigger = Trigger::Below;
        e.channels = vec!["AF7".into(), "AF8".into()];
        assert_eq!(engine_line(&e), "Engine: Theta down, AF7, AF8");
        crate::i18n::set(Language::De);
        let de = engine_line(&e);
        crate::i18n::set(Language::En);
        assert_eq!(de, "Auswertung: Theta runter, AF7, AF8");
    }
}
