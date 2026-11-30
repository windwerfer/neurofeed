//! Plain-English description of a layer for `layers.list` (MCP, CLI). The UI
//! builds the same texts in the user's language (`views/layer_text.rs`); a
//! test there keeps the English versions identical.

use super::config::folder_name;
use super::{ChimeRepeat, ChimeTone, EngineSettings, LayerConfig, MusicSettings, Trigger};
use nf_audio::{Background, GuardSound, RewardOutput};
use serde::Serialize;

/// The value shown on each chip of a layer card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Chips {
    pub sound: String,
    pub sound_settings: String,
    /// `None`: a background layer has no engine.
    pub engine: Option<String>,
}

impl MusicSettings {
    /// Last part of the folder path, when one is chosen.
    pub fn folder_label(&self) -> Option<&str> {
        self.folder.as_deref().map(folder_name).filter(|n| !n.is_empty())
    }
}

fn background(s: Background) -> &'static str {
    match s {
        Background::Drone => "Drone",
        Background::DroneLoop => "Drone loop",
        Background::Rain => "Rain",
        Background::Binaural => "Binaural",
        Background::Music => "Music",
        Background::None => "None",
    }
}

fn reward(o: RewardOutput) -> &'static str {
    match o {
        RewardOutput::Chime => "Chime",
        RewardOutput::Rain => "Rain",
        RewardOutput::Binaural => "Binaural swell",
        RewardOutput::Music => "Music",
        RewardOutput::None => "None",
    }
}

fn guard(s: GuardSound) -> &'static str {
    match s {
        GuardSound::SoftBowl => "Soft bowl",
        GuardSound::Chime => "Chime",
        GuardSound::Cough => "Cough",
        GuardSound::Alarm => "Alarm (ramps up)",
        GuardSound::None => "None",
    }
}

/// What a feedback sound does when the measure gets there.
fn action(o: RewardOutput, invert: bool) -> Option<&'static str> {
    match o {
        RewardOutput::Chime => Some("Chime"),
        RewardOutput::Rain => Some("Rain gets quieter"),
        RewardOutput::Binaural => Some("Binaural beat gets louder"),
        RewardOutput::Music if invert => Some("Music gets muffled"),
        RewardOutput::Music => Some("Music opens up"),
        RewardOutput::None => None,
    }
}

fn hold(e: &EngineSettings) -> String {
    if e.hold_s > 0.0 {
        format!(" for {} s", e.hold_s)
    } else {
        String::new()
    }
}

fn low_pass(m: &MusicSettings) -> String {
    let invert = if m.invert { ", inverted" } else { "" };
    let shuffle = if m.shuffle { ", shuffled" } else { "" };
    format!("low-pass {:.0}–{:.0} Hz{invert}{shuffle}", m.min_hz, m.max_hz)
}

impl LayerConfig {
    /// One line that says what the layer is set up to do, like
    /// "Chime when alpha is high for 8 s".
    pub fn sentence(&self) -> String {
        match self {
            Self::Background { sound: Background::Music, music, .. } => {
                music.folder_label().map_or_else(|| "Music (no folder)".into(), |f| format!("Music from {f}"))
            }
            Self::Background { sound, .. } => format!("{} sounds", background(*sound)),
            Self::Feedback { output, music, engine, .. } => {
                let Some(what) = action(*output, music.invert) else { return "No feedback sound".into() };
                let level = if engine.trigger == Trigger::Above { "high" } else { "low" };
                format!("{what} when {} is {level}{}", engine.measure.label().to_lowercase(), hold(engine))
            }
            Self::Guardrail { sound: GuardSound::None, .. } => "No warning sound".into(),
            Self::Guardrail { sound, engine, .. } => {
                let level = if engine.trigger == Trigger::Above { "too high" } else { "too low" };
                format!("{} when {} is {level}{}", guard(*sound), engine.measure.label().to_lowercase(), hold(engine))
            }
        }
    }

    /// The chip values of the layer's card.
    pub fn chips(&self) -> Chips {
        let sound = match (self.music(), self) {
            (Some(m), _) => m.folder_label().unwrap_or("Music (no folder)").to_owned(),
            (None, Self::Background { sound, .. }) => background(*sound).into(),
            (None, Self::Feedback { output, .. }) => reward(*output).into(),
            (None, Self::Guardrail { sound, .. }) => guard(*sound).into(),
        };
        Chips { sound, sound_settings: self.sound_settings_text(), engine: self.engine().map(EngineSettings::text) }
    }

    fn sound_settings_text(&self) -> String {
        if let Some(m) = self.music() {
            return low_pass(m);
        }
        if let Some(c) = self.chime() {
            let tone = if c.tone == ChimeTone::Soft { "Soft" } else { "Bright" };
            let repeat = if c.repeat == ChimeRepeat::Once { "1x" } else { "repeats" };
            return format!("{tone}, {repeat}");
        }
        match self {
            Self::Feedback { output: RewardOutput::Binaural, binaural, .. } => binaural.label().into(),
            _ => "Standard".into(),
        }
    }
}

impl EngineSettings {
    fn text(&self) -> String {
        if self.hold_s > 0.0 {
            format!("{} · {} s", self.measure.label(), self.hold_s)
        } else {
            format!("{} · at once", self.measure.label())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{LayerKind, LayerPatch, Measure};
    use super::*;

    fn with(kind: LayerKind, p: &LayerPatch) -> LayerConfig {
        p.apply(&LayerConfig::default_of(kind)).unwrap()
    }

    #[test]
    fn sentences_read_like_the_brief() {
        let p = LayerPatch { engine_hold_s: Some(8.0), ..Default::default() };
        let chime = with(LayerKind::Feedback, &p);
        assert_eq!(chime.sentence(), "Chime when alpha is high for 8 s");
        let chips = chime.chips();
        assert_eq!(
            (chips.sound.as_str(), chips.sound_settings.as_str(), chips.engine.as_deref()),
            ("Chime", "Soft, 1x", Some("Alpha · 8 s"))
        );
        let rain = with(LayerKind::Background, &LayerPatch { sound: Some(Background::Rain), ..Default::default() });
        assert_eq!((rain.sentence().as_str(), rain.chips().engine), ("Rain sounds", None));
        let p = LayerPatch { engine_measure: Some(Measure::Beta), engine_hold_s: Some(2.5), ..Default::default() };
        assert_eq!(with(LayerKind::Guardrail, &p).sentence(), "Soft bowl when beta is too high for 2.5 s");
    }

    #[test]
    fn music_shows_its_folder_and_filter() {
        let p = LayerPatch { output: Some(RewardOutput::Music), music_folder: Some("/m/calm/".into()), ..Default::default() };
        let m = with(LayerKind::Feedback, &p);
        assert_eq!((m.chips().sound.as_str(), m.chips().sound_settings.as_str()), ("calm", "low-pass 200–8000 Hz"));
        assert_eq!(m.sentence(), "Music opens up when alpha is high");
        let bare = with(LayerKind::Background, &LayerPatch { sound: Some(Background::Music), ..Default::default() });
        assert_eq!((bare.sentence().as_str(), bare.chips().sound.as_str()), ("Music (no folder)", "Music (no folder)"));
    }

    #[test]
    fn band_stability_rewards_low_variability() {
        let p = nf_feedback::protocol("bandStability").unwrap();
        assert_eq!(LayerConfig::default_for(LayerKind::Feedback, &p).sentence(), "Chime when alpha variability is low");
    }
}
