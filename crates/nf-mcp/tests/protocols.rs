#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
//! Protocol Builder via MCP: validate, save, select, edit, delete, persist,
//! and roll back with a failed batch.

use nf_core::Session;
use nf_mcp::{ClockMode, NfMcp};
use serde_json::{json, Value};

fn run(s: &NfMcp, id: &str, params: Value) -> Value {
    s.call("command_run", json!({ "id": id, "params": params })).unwrap_or_else(|e| panic!("{id}: {e}"))
}

fn err(s: &NfMcp, id: &str, params: Value) -> String {
    s.call("command_run", json!({ "id": id, "params": params })).unwrap_err().to_string()
}

fn draft() -> Value {
    json!({ "id": "calm-focus", "title": "Calm focus", "eyes": "open", "feature": "btr", "minutes": 15,
            "inhibit": [{ "band": "delta", "max": 0.4 }], "guard": true })
}

fn ids(s: &NfMcp) -> Vec<String> {
    run(s, "protocol.list", Value::Null).as_array().unwrap().iter().map(|p| p["protocol"]["id"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn build_select_edit_delete() {
    let s = NfMcp::new(Session::new(), ClockMode::Manual);
    let bad = run(&s, "protocol.validate", json!({ "draft": { "id": "x", "title": "", "eyes": "open", "feature": "atr", "minutes": 0 } }));
    assert_eq!(bad["ok"], false);
    let fields: Vec<&str> = bad["problems"].as_array().unwrap().iter().map(|p| p["field"].as_str().unwrap()).collect();
    assert_eq!(fields, ["id", "title", "minutes"]);
    assert!(err(&s, "protocol.delete", json!({ "id": "calm-focus", "confirm": true })).contains("no custom protocols"));

    let saved = run(&s, "protocol.save", json!({ "draft": draft() }));
    assert_eq!((saved["custom"].as_bool(), saved["inhibit"][0]["type"].as_str()), (Some(true), Some("deltaCeiling")));
    assert_eq!(ids(&s).last().unwrap(), "calm-focus");
    assert!(err(&s, "protocol.save", json!({ "draft": draft() })).contains("replace"));

    run(&s, "protocol.set", json!({ "id": "calm-focus" }));
    let st = run(&s, "feedback.status", Value::Null);
    assert_eq!(st["protocol"], "calm-focus");
    let mut d = draft();
    d["title"] = json!("Calmer focus");
    run(&s, "protocol.save", json!({ "draft": d, "replace": true }));
    assert_eq!(run(&s, "protocol.get", Value::Null)["title"], "Calmer focus");
    let back = run(&s, "protocol.draft", Value::Null);
    assert_eq!(back["draft"]["title"], "Calmer focus");
    assert_eq!(run(&s, "protocol.draft", json!({ "id": "bandStability" }))["notes"].as_array().unwrap().len(), 1);

    assert!(err(&s, "protocol.delete", json!({ "id": "calm-focus" })).contains("confirm"));
    run(&s, "protocol.delete", json!({ "id": "calm-focus", "confirm": true }));
    assert_eq!(run(&s, "protocol.get", Value::Null)["id"], "restAwake");
    assert!(!ids(&s).contains(&"calm-focus".to_owned()));
}

#[test]
fn custom_protocols_persist_and_roll_back() {
    let path = std::env::temp_dir().join(format!("nf-protocols-{}.sqlite", std::process::id()));
    let open = || NfMcp::new(Session::new().with_store(Box::new(nf_store::SqliteStore::open(&path).unwrap())), ClockMode::Manual);
    let s = open();
    run(&s, "protocol.save", json!({ "draft": draft() }));
    let mut other = draft();
    other["id"] = json!("second-one");
    let e = s
        .call(
            "command_batch",
            json!({ "steps": [
                { "id": "protocol.save", "params": { "draft": other } },
                { "id": "protocol.set", "params": { "id": "nope" } }
            ] }),
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains("rolled back"), "{e}");
    drop(s);
    let again = open();
    let list = ids(&again);
    assert!(list.contains(&"calm-focus".to_owned()) && !list.contains(&"second-one".to_owned()), "{list:?}");
    std::fs::remove_file(path).ok();
}

fn sections(s: &NfMcp) -> Vec<(String, Vec<u64>)> {
    run(s, "layers.list", Value::Null)["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (x["kind"].as_str().unwrap().to_owned(), x["layers"].as_array().unwrap().iter().map(|l| l["id"].as_u64().unwrap()).collect())
        })
        .collect()
}

#[test]
fn layers_seed_edit_and_follow_the_engine() {
    let s = NfMcp::new(Session::new(), ClockMode::Manual);
    run(&s, "protocol.set", json!({ "id": "alertOpen" }));
    let l = sections(&s);
    assert_eq!(l.iter().map(|(k, v)| (k.as_str(), v.len())).collect::<Vec<_>>(), [("background", 1), ("feedback", 1), ("guardrail", 0)]);
    // A second feedback layer and a guardrail: each lands in its section.
    let added =
        run(&s, "layers.add", json!({ "kind": "feedback", "settings": { "output": "binaural", "binaural": "deep_sleep", "volume": 0.4 } }));
    run(&s, "layers.add", json!({ "kind": "guardrail" }));
    assert_eq!(sections(&s).iter().map(|(_, v)| v.len()).collect::<Vec<_>>(), [1, 2, 1]);
    assert!(err(&s, "layers.add", json!({ "kind": "background", "settings": { "output": "rain" } })).contains("does not apply"));
    // The first layer is the engine's: audio.set and layers.set agree both ways.
    let first = sections(&s)[1].1[0];
    run(&s, "layers.set", json!({ "id": first, "settings": { "output": "rain" } }));
    assert_eq!(run(&s, "audio.status", Value::Null)["settings"]["reward"], "rain");
    run(&s, "audio.set", json!({ "background": "none" }));
    assert!(sections(&s)[0].1.is_empty());
    // Editing a layer never touches the protocol; reset re-seeds from it.
    run(&s, "layers.remove", json!({ "id": added["id"] }));
    run(&s, "layers.reset", Value::Null);
    assert_eq!(run(&s, "layers.list", Value::Null)["seeded_from"], "alertOpen");
    assert!(err(&s, "layers.remove", json!({ "id": 9999 })).contains("no layer"));
}

#[test]
fn recent_protocols_follow_started_sessions_and_persist() {
    let path = std::env::temp_dir().join(format!("nf-recent-{}.sqlite", std::process::id()));
    let open = || NfMcp::new(Session::new().with_store(Box::new(nf_store::SqliteStore::open(&path).unwrap())), ClockMode::Manual);
    let s = open();
    assert!(run(&s, "protocol.recent", Value::Null).as_array().unwrap().is_empty());
    run(&s, "device.connect", json!({ "id": "sim:muse_s" }));
    for id in ["openMonitor", "alertOpen", "openMonitor"] {
        run(&s, "protocol.set", json!({ "id": id }));
        run(&s, "feedback.start", Value::Null);
        run(&s, "feedback.stop", Value::Null);
    }
    run(&s, "protocol.set", json!({ "id": "restAwake" })); // chosen, never started
    let recent = |s: &NfMcp| -> Vec<String> {
        run(s, "protocol.recent", Value::Null).as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(recent(&s), ["openMonitor", "alertOpen"]);
    drop(s);
    assert_eq!(recent(&open()), ["openMonitor", "alertOpen"]);
    std::fs::remove_file(path).ok();
}

#[test]
fn layer_music_settings_and_volume_slider_rule_over_mcp() {
    let s = NfMcp::new(Session::new(), ClockMode::Manual);
    run(&s, "protocol.set", json!({ "id": "alertOpen" }));
    let first = sections(&s)[1].1[0];
    let set = json!({ "id": first, "settings": { "output": "music", "music_folder": "/m/calm", "music_min_hz": 300, "music_max_hz": 5000, "music_invert": true, "music_shuffle": true } });
    run(&s, "layers.set", set);
    // The first feedback layer drives the engine's music slot.
    let a = run(&s, "audio.status", Value::Null);
    assert_eq!(
        (a["music_dir"].as_str(), a["settings"]["music_min_hz"].as_f64(), a["settings"]["music_invert"].as_bool()),
        (Some("/m/calm"), Some(300.0), Some(true))
    );
    let l = run(&s, "layers.list", Value::Null);
    let summary = l["sections"][1]["layers"][0]["summary"].as_str().unwrap().to_owned();
    assert_eq!(summary, "calm • low-pass 300–5000 Hz (inverted)");
    assert!(err(&s, "layers.set", json!({ "id": first, "settings": { "music_min_hz": 10 } })).contains("cutoff"));
    // A guardrail layer has no music settings.
    let g = run(&s, "layers.add", json!({ "kind": "guardrail" }));
    assert!(err(&s, "layers.set", json!({ "id": g["id"], "settings": { "music_shuffle": true } })).contains("does not apply"));
    // The per-layer slider shows only when the group has several layers.
    let shown = |s: &NfMcp| {
        run(s, "volume.get", Value::Null)["layers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["slider_shown"].as_bool().unwrap())
            .collect::<Vec<_>>()
    };
    assert!(shown(&s).iter().all(|b| !b));
    run(&s, "layers.add", json!({ "kind": "feedback" }));
    assert_eq!(shown(&s).iter().filter(|b| **b).count(), 2, "both feedback layers");
}

#[test]
fn group_volumes_validate_apply_and_persist() {
    let path = std::env::temp_dir().join(format!("nf-volume-{}.sqlite", std::process::id()));
    let open = || NfMcp::new(Session::new().with_store(Box::new(nf_store::SqliteStore::open(&path).unwrap())), ClockMode::Manual);
    let s = open();
    let v = run(
        &s,
        "volume.set",
        json!({ "master": 0.4, "background": 0.1, "feedback": 0.2, "guardrail": 0.3, "intro": 0.5, "end_bell": 0.6 }),
    );
    assert_eq!((v["master"].as_f64(), v["end_bell"].as_f64()), (Some(0.4), Some(0.6)));
    // Same numbers the old audio.set path sees.
    assert_eq!(run(&s, "audio.status", Value::Null)["settings"]["feedback"], 0.2);
    assert!(err(&s, "volume.set", json!({ "master": 1.5, "feedback": 0.9 })).contains("[0, 1]"));
    assert_eq!(run(&s, "volume.get", Value::Null)["feedback"], 0.2, "a failed call changes nothing");
    drop(s);
    let s = open();
    let v = run(&s, "volume.get", Value::Null);
    assert_eq!((v["master"].as_f64(), v["intro"].as_f64(), v["guardrail"].as_f64()), (Some(0.4), Some(0.5), Some(0.3)));
    let v = run(&s, "volume.set", json!({ "reset": true }));
    assert_eq!(v["master"], 0.8);
    let _ = std::fs::remove_file(&path);
}

fn layer(s: &NfMcp, id: &Value) -> Value {
    run(s, "layers.list", Value::Null)["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|x| x["layers"].as_array().unwrap().clone())
        .find(|l| l["id"] == *id)
        .unwrap_or_else(|| panic!("no layer {id}"))
}

#[test]
fn every_engine_and_chime_field_is_settable_over_mcp() {
    let s = NfMcp::new(Session::new(), ClockMode::Manual);
    run(&s, "protocol.set", json!({ "id": "openMonitor" }));
    let id = json!(sections(&s)[1].1[0]);
    assert_eq!(layer(&s, &id)["sentence"], "Chime when alpha is high", "the default says what the protocol scores");
    let settings = json!({
        "chime_tone": "bright", "chime_repeat": "while_in_zone", "engine_measure": "theta", "engine_channels": [" AF7 ", "AF8"],
        "engine_trigger": "below", "engine_threshold_percentile": 70, "engine_hold_s": 8, "engine_smoothing_s": 2.5,
        "engine_baseline": "calibration"
    });
    run(&s, "layers.set", json!({ "id": id, "settings": settings }));
    let l = layer(&s, &id);
    assert_eq!(l["layer"]["chime"], json!({ "tone": "bright", "repeat": "while_in_zone" }));
    let engine = json!({
        "measure": "theta", "channels": ["AF7", "AF8"], "trigger": "below", "threshold_auto": false, "threshold_percentile": 70,
        "hold_s": 8.0, "smoothing_s": 2.5, "baseline": "calibration"
    });
    assert_eq!(l["layer"]["engine"], engine, "a manual percentile turns auto off");
    assert_eq!(l["sentence"], "Chime when theta is low for 8 s");
    assert_eq!(l["chips"], json!({ "sound": "Chime", "sound_settings": "Bright, repeats", "engine": "Theta · 8 s" }));
    run(&s, "layers.set", json!({ "id": id, "settings": { "engine_threshold_auto": true } }));
    let e = layer(&s, &id)["layer"]["engine"].clone();
    assert_eq!((&e["threshold_auto"], &e["threshold_percentile"]), (&json!(true), &json!(70)), "the manual value is kept for later");
    // Stored only: the session still scores the protocol.
    assert_eq!(run(&s, "protocol.get", Value::Null)["feature"], "band.alpha");

    let before = layer(&s, &id);
    for (bad, why) in [
        (json!({ "engine_measure": "delta" }), "cannot be measured"),
        (json!({ "engine_threshold_percentile": 100 }), "percentile"),
        (json!({ "engine_hold_s": 61, "engine_smoothing_s": 1 }), "hold"),
        (json!({ "engine_smoothing_s": -1 }), "smoothing"),
        (json!({ "engine_channels": ["AF7", "AF7"] }), "twice"),
    ] {
        assert!(err(&s, "layers.set", json!({ "id": id, "settings": bad })).contains(why), "{bad}");
    }
    assert_eq!(layer(&s, &id), before, "a failed call changes nothing");
    let bg = json!(sections(&s)[0].1[0]);
    for field in [json!({ "engine_hold_s": 1 }), json!({ "chime_tone": "soft" })] {
        assert!(err(&s, "layers.set", json!({ "id": bg, "settings": field })).contains("does not apply"));
    }
    assert!(layer(&s, &bg)["chips"]["engine"].is_null());
}

#[test]
fn edited_layers_are_remembered_per_protocol_until_reset() {
    let path = std::env::temp_dir().join(format!("nf-layers-{}.sqlite", std::process::id()));
    std::fs::remove_file(&path).ok();
    let open = || NfMcp::new(Session::new().with_store(Box::new(nf_store::SqliteStore::open(&path).unwrap())), ClockMode::Manual);
    let s = open();
    run(&s, "protocol.set", json!({ "id": "openMonitor" }));
    let id = json!(sections(&s)[1].1[0]);
    run(&s, "layers.set", json!({ "id": id, "settings": { "engine_hold_s": 8, "chime_tone": "bright" } }));
    let extra = run(&s, "layers.add", json!({ "kind": "feedback", "settings": { "output": "rain", "engine_measure": "theta" } }));
    // Choosing a length re-selects the protocol; it must not drop the edits.
    run(&s, "protocol.set", json!({ "id": "openMonitor", "minutes": 20 }));
    assert_eq!(layer(&s, &id)["layer"]["engine"]["hold_s"], 8.0);
    run(&s, "protocol.set", json!({ "id": "alertOpen" }));
    assert_eq!(sections(&s)[1].1.len(), 1, "another protocol has its own stack");
    // A rolled-back batch also rolls back what is remembered.
    let steps = json!([
        { "id": "layers.set", "params": { "id": 2, "settings": { "engine_hold_s": 30 } } },
        { "id": "protocol.set", "params": { "id": "nope" } }
    ]);
    assert!(s.call("command_batch", json!({ "steps": steps })).unwrap_err().to_string().contains("rolled back"));
    drop(s);

    let s = open();
    run(&s, "protocol.set", json!({ "id": "alertOpen" }));
    assert_eq!(layer(&s, &json!(2))["layer"]["engine"]["hold_s"], 0.0);
    run(&s, "protocol.set", json!({ "id": "openMonitor" }));
    let l = layer(&s, &id)["layer"].clone();
    assert_eq!((&l["engine"]["hold_s"], &l["chime"]["tone"]), (&json!(8.0), &json!("bright")));
    assert_eq!(layer(&s, &extra["id"])["layer"]["engine"]["measure"], "theta");
    // The first layer's sound is still the engine's.
    run(&s, "audio.set", json!({ "reward_output": "rain" }));
    run(&s, "protocol.set", json!({ "id": "openMonitor" }));
    assert_eq!(layer(&s, &id)["layer"]["output"], "rain");
    run(&s, "layers.reset", Value::Null);
    drop(s);

    let s = open();
    run(&s, "protocol.set", json!({ "id": "openMonitor" }));
    assert_eq!(sections(&s)[1].1.len(), 1, "reset forgets the edited stack");
    assert_eq!(layer(&s, &id)["layer"]["engine"]["hold_s"], 0.0);
    std::fs::remove_file(path).ok();
}

#[test]
fn show_all_details_and_advanced_setup_persist_and_are_off_by_default() {
    let path = std::env::temp_dir().join(format!("nf-details-{}.sqlite", std::process::id()));
    std::fs::remove_file(&path).ok();
    let open = || NfMcp::new(Session::new().with_store(Box::new(nf_store::SqliteStore::open(&path).unwrap())), ClockMode::Manual);
    let user = |s: &NfMcp| {
        let u = run(s, "settings.get", Value::Null)["user"].clone();
        (u["show_all_details"].clone(), u["advanced_setup"].clone())
    };
    let s = open();
    assert_eq!(user(&s), (json!(false), json!(false)));
    run(&s, "settings.set", json!({ "show_all_details": true, "advanced_setup": true }));
    drop(s);
    let s = open();
    assert_eq!(user(&s), (json!(true), json!(true)));
    run(&s, "settings.set", json!({ "advanced_setup": false }));
    drop(s);
    assert_eq!(user(&open()), (json!(true), json!(false)), "each is its own setting");
    std::fs::remove_file(path).ok();
}

#[test]
fn engine_and_protocol_stay_settable_with_advanced_off() {
    let s = NfMcp::new(Session::new(), ClockMode::Manual);
    run(&s, "settings.set", json!({ "advanced_setup": false, "show_all_details": true }));
    run(&s, "protocol.set", json!({ "id": "openMonitor" }));
    run(&s, "protocol.set", json!({ "id": "alertOpen" }));
    assert_eq!(run(&s, "protocol.get", Value::Null)["id"], "alertOpen");
    let id = json!(sections(&s)[1].1[0]);
    run(&s, "layers.set", json!({ "id": id, "settings": { "engine_measure": "theta", "engine_trigger": "below" } }));
    let l = layer(&s, &id);
    assert_eq!((&l["layer"]["engine"]["measure"], &l["chips"]["engine"]), (&json!("theta"), &json!("Theta · at once")));
    let added = run(&s, "layers.add", json!({ "kind": "guardrail", "settings": { "engine_measure": "delta" } }));
    assert_eq!(layer(&s, &added["id"])["layer"]["engine"]["measure"], "delta");
}

#[test]
fn a_wide_cutoff_from_audio_set_does_not_block_other_layer_settings() {
    let s = NfMcp::new(Session::new(), ClockMode::Manual);
    run(&s, "protocol.set", json!({ "id": "alertOpen" }));
    run(&s, "audio.set", json!({ "music_min_hz": 50 }));
    let id = sections(&s)[1].1[0];
    run(&s, "layers.set", json!({ "id": id, "settings": { "engine_hold_s": 3 } }));
    assert!(err(&s, "layers.set", json!({ "id": id, "settings": { "music_max_hz": 4000 } })).contains("cutoff"));
}
