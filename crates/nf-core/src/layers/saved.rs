//! Edited layer stacks, remembered per protocol and saved with the settings.

use super::{Layer, LayerConfig, LayerStack, MusicSettings, MAX_LAYERS, MAX_PER_KIND};
use nf_audio::Background;
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;

/// Protocol id → its edited stack.
pub type SavedStacks = BTreeMap<String, LayerStack>;

/// Most protocols with a remembered stack.
pub const MAX_SAVED: usize = 64;

/// Remember `stack` for the protocol that seeded it. When full, another
/// protocol's stack makes room.
pub fn remember(saved: &mut SavedStacks, stack: &LayerStack) {
    if saved.len() >= MAX_SAVED && !saved.contains_key(&stack.seeded_from) {
        saved.pop_first();
    }
    saved.insert(stack.seeded_from.clone(), stack.clone());
}

/// Back to the template for `id`.
pub fn forget(saved: &mut SavedStacks, id: &str) {
    saved.remove(id);
}

/// Read saved stacks from a settings file that may be damaged or come from
/// another version: entries and layers that are not usable are dropped, so
/// they never cost the user the other settings.
pub fn lenient<'de, D: Deserializer<'de>>(d: D) -> Result<SavedStacks, D::Error> {
    let serde_json::Value::Object(map) = serde_json::Value::deserialize(d)? else {
        return Ok(SavedStacks::new());
    };
    Ok(map.into_iter().take(MAX_SAVED).filter_map(|(id, v)| stack_from(&id, &v).map(|s| (id, s))).collect())
}

fn stack_from(id: &str, v: &serde_json::Value) -> Option<LayerStack> {
    let mut out = LayerStack { seeded_from: id.to_owned(), ..LayerStack::default() };
    for raw in v.get("layers")?.as_array()? {
        let Ok(mut layer) = Layer::deserialize(raw) else { continue };
        let room = out.layers.len() < MAX_LAYERS && out.count(layer.config.kind()) < MAX_PER_KIND;
        if room && out.get(layer.id).is_none() && repair(&mut layer.config) {
            out.next_id = out.next_id.max(layer.id);
            out.layers.push(layer);
        }
    }
    out.layers.sort_by_key(|l| l.config.kind());
    Some(out)
}

/// Pull a saved layer back into range; false when it cannot be used.
fn repair(cfg: &mut LayerConfig) -> bool {
    let kind = cfg.kind();
    if matches!(cfg, LayerConfig::Background { sound: Background::None, .. }) {
        return false;
    }
    if let LayerConfig::Background { music, .. } | LayerConfig::Feedback { music, .. } = cfg {
        repair_music(music);
    }
    match cfg {
        LayerConfig::Background { volume, .. } | LayerConfig::Feedback { volume, .. } | LayerConfig::Guardrail { volume, .. } => {
            *volume = if volume.is_finite() { volume.clamp(0.0, 1.0) } else { 1.0 };
        }
    }
    cfg.engine().is_none_or(|e| e.validate(kind).is_ok())
}

/// `audio.set` allows a wider cutoff range than a layer does.
fn repair_music(m: &mut MusicSettings) {
    let (lo, hi) = (MusicSettings::CUTOFF_MIN_HZ, MusicSettings::CUTOFF_MAX_HZ);
    (m.min_hz, m.max_hz) = (m.min_hz.clamp(lo, hi), m.max_hz.clamp(lo, hi));
    let range_ok = m.min_hz + 50.0 <= m.max_hz;
    if !range_ok {
        (m.min_hz, m.max_hz) = (lo, hi);
    }
    if m.folder.as_ref().is_some_and(|f| f.len() > MusicSettings::MAX_FOLDER_LEN) {
        m.folder = None;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{LayerKind, LayerPatch};
    use super::*;
    use serde_json::json;

    fn read(v: &serde_json::Value) -> SavedStacks {
        lenient(v).unwrap()
    }

    fn stack(id: &str) -> LayerStack {
        let p = nf_feedback::protocol("restAwake").unwrap();
        LayerStack { seeded_from: id.into(), ..LayerStack::seed(&p, &nf_audio::AudioSettings::default(), true, None) }
    }

    #[test]
    fn saved_stacks_round_trip_with_every_setting() {
        let mut s = stack("restAwake");
        let id = s.primary(LayerKind::Feedback).unwrap().id;
        let patch = LayerPatch {
            engine_hold_s: Some(8.0),
            engine_channels: Some(vec!["AF7".into()]),
            chime_tone: Some(super::super::ChimeTone::Bright),
            ..Default::default()
        };
        s.configure(id, &patch).unwrap();
        s.add(LayerConfig::default_of(LayerKind::Feedback)).unwrap();
        let mut saved = SavedStacks::new();
        remember(&mut saved, &s);
        assert_eq!(read(&serde_json::to_value(&saved).unwrap()), saved);
        forget(&mut saved, "restAwake");
        assert!(saved.is_empty());
    }

    #[test]
    fn damaged_entries_are_dropped_and_the_rest_is_kept() {
        assert!(read(&json!("nonsense")).is_empty());
        let mut good = serde_json::to_value(stack("a")).unwrap();
        let n = good["layers"].as_array().unwrap().len();
        let layers = good["layers"].as_array_mut().unwrap();
        layers.push(layers[0].clone()); // duplicate id
        layers.push(json!({ "id": 90, "kind": "from_the_future" }));
        layers.push(json!({ "id": 91, "kind": "guardrail", "sound": "chime", "volume": 1.0, "engine": { "measure": "theta" } }));
        layers.insert(0, json!({ "id": 92, "kind": "guardrail", "sound": "chime", "volume": 7.0 }));
        let saved = read(&json!({ "a": good, "b": 3, "c": { "layers": "x" } }));
        assert_eq!(saved.keys().collect::<Vec<_>>(), ["a"]);
        let mut a = saved["a"].clone();
        assert_eq!(a.layers().len(), n + 1, "only layer 92 was added");
        assert!(a.layers().windows(2).all(|w| w[0].config.kind() <= w[1].config.kind()), "sorted again");
        assert_eq!(a.get(92).unwrap().config.volume(), 1.0, "clamped");
        assert!(a.add(LayerConfig::default_of(LayerKind::Feedback)).unwrap() > 92, "ids are not reused");
    }

    #[test]
    fn limits_hold_for_files_and_for_the_map() {
        let layers: Vec<_> = (1..50).map(|id| json!({ "id": id, "kind": "guardrail", "sound": "chime", "volume": 1.0 })).collect();
        assert_eq!(read(&json!({ "a": { "layers": layers } }))["a"].layers().len(), MAX_PER_KIND);
        let mut saved = SavedStacks::new();
        for i in 0..=MAX_SAVED {
            remember(&mut saved, &stack(&format!("p{i:03}")));
        }
        assert_eq!(saved.len(), MAX_SAVED);
        assert!(saved.contains_key(&format!("p{MAX_SAVED:03}")), "the newest is kept");
    }
}
