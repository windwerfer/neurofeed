//! Per-layer engine settings: what a Feedback or Guardrail layer measures and
//! when it sounds.
//!
//! **Stored only.** The feedback engine still scores the protocol; nothing
//! here reaches it yet. The defaults ([`EngineSettings::for_layer`]) describe
//! what the engine really does for the protocol, so an unedited layer never
//! claims something else.

use super::LayerKind;
use nf_feedback::{Feature, Protocol};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a layer watches. Only what the protocols can already score:
/// feedback layers use the reward features and the Band Stability score,
/// guardrails use the guard sources and the band ceilings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Measure {
    /// Alpha / theta.
    Atr,
    /// Theta / alpha.
    Tar,
    /// Beta / theta.
    Btr,
    Alpha,
    Theta,
    Beta,
    /// Guardrail only.
    Delta,
    /// How much alpha varies (Band Stability); feedback only.
    AlphaVariability,
    /// AI drowsiness score; guardrail only.
    Drowsiness,
}

impl Measure {
    const FEEDBACK: [Measure; 7] = [Self::Alpha, Self::Theta, Self::Beta, Self::Atr, Self::Tar, Self::Btr, Self::AlphaVariability];
    const GUARDRAIL: [Measure; 3] = [Self::Delta, Self::Beta, Self::Drowsiness];

    /// The measures a layer of `kind` can use, in menu order (none for Background).
    pub fn options(kind: LayerKind) -> &'static [Measure] {
        match kind {
            LayerKind::Background => &[],
            LayerKind::Feedback => &Self::FEEDBACK,
            LayerKind::Guardrail => &Self::GUARDRAIL,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Atr => "Alpha/theta",
            Self::Tar => "Theta/alpha",
            Self::Btr => "Beta/theta",
            Self::Alpha => "Alpha",
            Self::Theta => "Theta",
            Self::Beta => "Beta",
            Self::Delta => "Delta",
            Self::AlphaVariability => "Alpha variability",
            Self::Drowsiness => "Drowsiness",
        }
    }

    fn of_feature(f: Feature) -> Self {
        match f {
            Feature::Atr => Self::Atr,
            Feature::Tar => Self::Tar,
            Feature::Btr => Self::Btr,
            Feature::Alpha => Self::Alpha,
            Feature::Theta => Self::Theta,
            Feature::Beta => Self::Beta,
        }
    }
}

/// Side of the threshold on which the layer sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    #[default]
    Above,
    Below,
}

/// What the threshold is measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Baseline {
    /// Starts at the calibration and adapts during the session.
    #[default]
    Adaptive,
    /// Stays at the calibration.
    Calibration,
}

/// Engine settings of one Feedback / Guardrail layer (stored only).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct EngineSettings {
    pub measure: Measure,
    /// Channel names to use; empty = all good channels.
    pub channels: Vec<String>,
    pub trigger: Trigger,
    /// The session picks the threshold; `threshold_percentile` is kept but unused.
    pub threshold_auto: bool,
    /// Manual threshold, percentile of the baseline.
    pub threshold_percentile: u8,
    /// Time past the threshold before the layer sounds, s (0 = at once).
    pub hold_s: f64,
    /// Averaging of the measure, s (0 = off).
    pub smoothing_s: f64,
    pub baseline: Baseline,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            measure: Measure::Alpha,
            channels: Vec::new(),
            trigger: Trigger::Above,
            threshold_auto: true,
            threshold_percentile: nf_feedback::DEFAULT_PERCENTILE,
            hold_s: 0.0,
            smoothing_s: 0.0,
            baseline: Baseline::Adaptive,
        }
    }
}

impl EngineSettings {
    pub const PERCENTILE_MIN: u8 = 1;
    pub const PERCENTILE_MAX: u8 = 99;
    pub const HOLD_MAX_S: f64 = 60.0;
    pub const SMOOTHING_MAX_S: f64 = 30.0;
    pub const MAX_CHANNELS: usize = 64;
    /// Longest channel name, bytes.
    pub const MAX_CHANNEL_LEN: usize = 32;

    /// What the engine does today for a new layer of `kind` under `p`.
    pub fn for_layer(kind: LayerKind, p: &Protocol) -> Self {
        if kind == LayerKind::Guardrail {
            let measure = if p.guard_only { Measure::Drowsiness } else { Measure::Delta };
            return Self { measure, ..Self::guardrail() };
        }
        if p.stability.is_some() {
            let (measure, trigger) = (Measure::AlphaVariability, Trigger::Below);
            return Self { measure, trigger, baseline: Baseline::Calibration, ..Self::default() };
        }
        Self { measure: Measure::of_feature(p.feature), ..Self::default() }
    }

    /// Guardrail defaults: the band-math guard (delta, p75 of the calibration).
    pub fn guardrail() -> Self {
        Self {
            measure: Measure::Delta,
            threshold_percentile: nf_feedback::GUARD_PERCENTILE,
            baseline: Baseline::Calibration,
            ..Self::default()
        }
    }

    /// Check every field for a layer of `kind`.
    pub fn validate(&self, kind: LayerKind) -> Result<(), String> {
        let options = Measure::options(kind);
        if !options.contains(&self.measure) {
            let names: Vec<_> = options.iter().map(|m| m.label()).collect();
            let kind = kind.label().to_lowercase();
            return Err(format!("{} cannot be measured by a {kind} layer; use one of: {}", self.measure.label(), names.join(", ")));
        }
        let (lo, hi) = (Self::PERCENTILE_MIN, Self::PERCENTILE_MAX);
        if !(lo..=hi).contains(&self.threshold_percentile) {
            return Err(format!("engine_threshold_percentile must be in [{lo}, {hi}]"));
        }
        if !(0.0..=Self::HOLD_MAX_S).contains(&self.hold_s) {
            return Err(format!("engine_hold_s must be in [0, {}]", Self::HOLD_MAX_S));
        }
        if !(0.0..=Self::SMOOTHING_MAX_S).contains(&self.smoothing_s) {
            return Err(format!("engine_smoothing_s must be in [0, {}]", Self::SMOOTHING_MAX_S));
        }
        self.validate_channels()
    }

    fn validate_channels(&self) -> Result<(), String> {
        if self.channels.len() > Self::MAX_CHANNELS {
            return Err(format!("at most {} engine_channels", Self::MAX_CHANNELS));
        }
        for (i, c) in self.channels.iter().enumerate() {
            if c.is_empty() || c.len() > Self::MAX_CHANNEL_LEN {
                return Err(format!("engine_channels: names must have 1 to {} bytes", Self::MAX_CHANNEL_LEN));
            }
            if self.channels.iter().take(i).any(|x| x == c) {
                return Err(format!("engine_channels: `{c}` is given twice"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_describe_what_each_protocol_really_scores() {
        let of = |id: &str, k| EngineSettings::for_layer(k, &nf_feedback::protocol(id).unwrap());
        let reward = |id: &str| (of(id, LayerKind::Feedback).measure, of(id, LayerKind::Feedback).trigger);
        assert_eq!(reward("restAwake"), (Measure::Atr, Trigger::Above));
        assert_eq!(reward("openMonitor"), (Measure::Alpha, Trigger::Above));
        assert_eq!(reward("alertOpen"), (Measure::Btr, Trigger::Above));
        assert_eq!(reward("bandStability"), (Measure::AlphaVariability, Trigger::Below), "it rewards steadiness");
        assert_eq!(of("restAwake", LayerKind::Guardrail).measure, Measure::Delta);
        assert_eq!(of("sleepGuard", LayerKind::Guardrail).measure, Measure::Drowsiness, "no band-math fallback");
        let e = of("restAwake", LayerKind::Feedback);
        assert!(e.threshold_auto && e.hold_s == 0.0 && e.smoothing_s == 0.0 && e.channels.is_empty());
    }

    #[test]
    fn every_default_is_valid_for_its_kind() {
        for p in nf_feedback::builtin() {
            for k in [LayerKind::Feedback, LayerKind::Guardrail] {
                assert_eq!(EngineSettings::for_layer(k, &p).validate(k), Ok(()), "{} {k:?}", p.id);
            }
        }
    }

    #[test]
    fn hostile_values_are_refused() {
        let ok = EngineSettings::default();
        let bad = [
            EngineSettings { measure: Measure::Delta, ..ok.clone() },
            EngineSettings { threshold_percentile: 0, ..ok.clone() },
            EngineSettings { threshold_percentile: 100, ..ok.clone() },
            EngineSettings { hold_s: f64::NAN, ..ok.clone() },
            EngineSettings { hold_s: 60.5, ..ok.clone() },
            EngineSettings { smoothing_s: -1.0, ..ok.clone() },
            EngineSettings { smoothing_s: f64::INFINITY, ..ok.clone() },
            EngineSettings { channels: vec![String::new()], ..ok.clone() },
            EngineSettings { channels: vec!["x".repeat(33)], ..ok.clone() },
            EngineSettings { channels: vec!["AF7".into(), "AF7".into()], ..ok.clone() },
            EngineSettings { channels: (0..65).map(|i| format!("c{i}")).collect(), ..ok.clone() },
        ];
        for b in bad {
            assert!(b.validate(LayerKind::Feedback).is_err(), "{b:?}");
        }
        assert!(ok.validate(LayerKind::Background).is_err(), "a background layer has no engine");
    }
}
