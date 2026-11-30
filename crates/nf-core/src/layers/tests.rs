use super::config::folder_name;
use super::*;
use nf_audio::{BinauralPreset, GuardSound, RewardOutput};

fn kinds(s: &LayerStack) -> Vec<LayerKind> {
    s.layers().iter().map(|l| l.config.kind()).collect()
}

fn proto(id: &str) -> Protocol {
    nf_feedback::protocol(id).unwrap_or_else(|| panic!("no protocol {id}"))
}

fn guarded() -> Protocol {
    nf_feedback::builtin().into_iter().find(|p| p.guard.is_some() && !p.guard_only).unwrap()
}

#[test]
fn stack_stays_sorted_whatever_the_add_order() {
    let mut s = LayerStack::default();
    for k in [LayerKind::Guardrail, LayerKind::Feedback, LayerKind::Guardrail, LayerKind::Background, LayerKind::Feedback] {
        s.add(LayerConfig::default_of(k)).unwrap();
    }
    use LayerKind::{Background as B, Feedback as F, Guardrail as G};
    assert_eq!(kinds(&s), [B, F, F, G, G]);
    // insertion order inside a section is kept (ids ascend per kind)
    let fb: Vec<u32> = s.of_kind(F).map(|l| l.id).collect();
    assert!(fb[0] < fb[1]);
}

#[test]
fn add_remove_and_limits() {
    let mut s = LayerStack::default();
    let a = s.add(LayerConfig::default_of(LayerKind::Feedback)).unwrap();
    let b = s.add(LayerConfig::default_of(LayerKind::Feedback)).unwrap();
    assert_ne!(a, b);
    assert!(s.remove(a).is_ok());
    assert!(s.remove(a).is_err(), "already gone");
    let c = s.add(LayerConfig::default_of(LayerKind::Feedback)).unwrap();
    assert!(c > b, "ids are never reused");
    for _ in 0..MAX_PER_KIND {
        let _ = s.add(LayerConfig::default_of(LayerKind::Guardrail));
    }
    assert_eq!(s.count(LayerKind::Guardrail), MAX_PER_KIND);
    assert!(s.add(LayerConfig::default_of(LayerKind::Guardrail)).unwrap_err().contains("at most"));
}

#[test]
fn seeding_follows_the_protocol_lanes() {
    let a = AudioSettings::default();
    let plain = LayerStack::seed(&proto("alertOpen"), &a, true, None);
    assert_eq!(plain.count(LayerKind::Guardrail), 0, "no guard lane, no guardrail section");
    assert_eq!(plain.count(LayerKind::Feedback), 1);
    assert_eq!(plain.seeded_from, "alertOpen");
    let g = guarded();
    assert_eq!(LayerStack::seed(&g, &a, true, None).count(LayerKind::Guardrail), 1);
    assert_eq!(LayerStack::seed(&g, &a, false, None).count(LayerKind::Guardrail), 0, "guard switched off");
    let no_bg = AudioSettings { background: Background::None, ..a };
    assert_eq!(LayerStack::seed(&g, &no_bg, true, None).count(LayerKind::Background), 0);
    let sleep = nf_feedback::builtin().into_iter().find(|p| p.guard_only).unwrap();
    assert_eq!(LayerStack::seed(&sleep, &a, true, None).count(LayerKind::Feedback), 0, "guard-only has no reward lane");
}

#[test]
fn patches_check_kind_and_range() {
    let bg = LayerConfig::default_of(LayerKind::Background);
    let p = LayerPatch { output: Some(RewardOutput::Rain), ..Default::default() };
    assert!(p.apply(&bg).unwrap_err().contains("output"));
    let none = LayerPatch { sound: Some(Background::None), ..Default::default() };
    assert!(none.apply(&bg).is_err());
    let loud = LayerPatch { volume: Some(1.5), ..Default::default() };
    assert!(loud.apply(&bg).is_err());
    let ok = LayerPatch { sound: Some(Background::Rain), volume: Some(0.2), ..Default::default() };
    assert_eq!(ok.apply(&bg).unwrap(), LayerConfig::Background { sound: Background::Rain, volume: 0.2, music: MusicSettings::default() });
}

#[test]
fn first_layer_drives_the_engine_slots() {
    let g = guarded();
    let caps = Caps::of(&g);
    let mut audio = AudioSettings::default();
    let mut guard = false;
    let mut dir = None;
    let mut s = LayerStack::seed(&g, &audio, guard, None);
    let first = s.primary(LayerKind::Feedback).unwrap().id;
    s.configure(first, &LayerPatch { output: Some(RewardOutput::Rain), ..Default::default() }).unwrap();
    let second = s
        .add(LayerConfig::Feedback {
            output: RewardOutput::Binaural,
            binaural: BinauralPreset::DeepSleep,
            volume: 0.3,
            music: MusicSettings::default(),
            chime: ChimeSettings::default(),
            engine: EngineSettings::default(),
        })
        .unwrap();
    push(&s, &mut audio, &mut guard, &mut dir, caps);
    assert_eq!((audio.reward, audio.feedback), (RewardOutput::Rain, 1.0), "the second layer does not leak into the slot");
    s.remove(first).unwrap();
    push(&s, &mut audio, &mut guard, &mut dir, caps);
    assert_eq!((audio.reward, audio.binaural), (RewardOutput::Binaural, BinauralPreset::DeepSleep));
    s.remove(second).unwrap();
    push(&s, &mut audio, &mut guard, &mut dir, caps);
    assert_eq!(audio.reward, RewardOutput::None);
    s.add(LayerConfig::default_of(LayerKind::Guardrail)).unwrap();
    push(&s, &mut audio, &mut guard, &mut dir, caps);
    assert!(guard, "a guardrail layer switches the guard on");
}

#[test]
fn engine_changes_pull_into_the_stack_and_round_trip() {
    let g = guarded();
    let caps = Caps::of(&g);
    let mut audio = AudioSettings::default();
    let mut s = LayerStack::seed(&g, &audio, false, None);
    audio.background = Background::None;
    audio.guard = GuardSound::Alarm;
    pull(&mut s, &audio, true, None, &g);
    assert_eq!(s.count(LayerKind::Background), 0);
    assert_eq!(
        s.primary(LayerKind::Guardrail).map(|l| l.config.clone()),
        LayerPatch { guard_sound: Some(GuardSound::Alarm), ..Default::default() }
            .apply(&LayerConfig::default_for(LayerKind::Guardrail, &g))
            .ok()
    );
    let (mut a2, mut g2) = (audio, true);
    push(&s, &mut a2, &mut g2, &mut None, caps);
    assert_eq!((a2, g2), (audio, true), "push after pull changes nothing");
    pull(&mut s, &audio, false, None, &g);
    assert_eq!(s.count(LayerKind::Guardrail), 0);
}

#[test]
fn recents_are_newest_first_unique_and_bounded() {
    let mut r = Vec::new();
    for id in ["a", "b", "c", "a", "d", "e", "f", "g"] {
        touch_recent(&mut r, id);
    }
    assert_eq!(r, ["g", "f", "e", "d", "a", "c"]);
    assert_eq!(r.len(), RECENT_KEPT);
    touch_recent(&mut r, "c");
    assert_eq!(r[0], "c");
    assert_eq!(r.iter().filter(|x| *x == "c").count(), 1);
}

fn music_patch() -> LayerPatch {
    LayerPatch { output: Some(RewardOutput::Music), ..Default::default() }
}

#[test]
fn music_settings_default_patch_and_summary() {
    let fb = LayerConfig::default_of(LayerKind::Feedback);
    assert!(fb.music().is_none(), "no music settings unless the sound is Music");
    let p = LayerPatch {
        output: Some(RewardOutput::Music),
        music_folder: Some(" /home/u/Music/calm/ ".into()),
        music_min_hz: Some(300.0),
        music_max_hz: Some(4000.0),
        music_invert: Some(true),
        music_shuffle: Some(true),
        ..Default::default()
    };
    let cfg = p.apply(&fb).unwrap();
    let m = cfg.music().unwrap();
    assert_eq!(m.folder.as_deref(), Some("/home/u/Music/calm/"));
    assert!(m.invert && m.shuffle);
    assert_eq!(cfg.summary(), "calm • low-pass 300–4000 Hz (inverted)");
    let cleared = LayerPatch { music_folder: Some(String::new()), ..Default::default() }.apply(&cfg).unwrap();
    assert_eq!(cleared.music().unwrap().folder, None);
    assert_eq!(MusicSettings::default().summary(), "no folder • low-pass 200–8000 Hz");
    assert_eq!(folder_name("C:\\Music\\Jazz"), "Jazz");
}

#[test]
fn music_patch_rejects_bad_ranges_and_foreign_kinds() {
    let fb = LayerConfig::default_of(LayerKind::Feedback);
    for (lo, hi) in [(100.0, 4000.0), (300.0, 9000.0), (3000.0, 3020.0), (f64::NAN, 4000.0), (5000.0, 400.0)] {
        let p = LayerPatch { music_min_hz: Some(lo), music_max_hz: Some(hi), ..Default::default() };
        assert!(p.apply(&fb).unwrap_err().contains("cutoff"), "{lo}..{hi}");
    }
    let long = LayerPatch { music_folder: Some("x".repeat(MusicSettings::MAX_FOLDER_LEN + 1)), ..Default::default() };
    assert!(long.apply(&fb).is_err());
    let guard = LayerConfig::default_of(LayerKind::Guardrail);
    let p = LayerPatch { music_shuffle: Some(true), ..Default::default() };
    assert!(p.apply(&guard).unwrap_err().contains("music_shuffle"));
    let bg = LayerPatch { sound: Some(Background::Music), music_invert: Some(true), ..Default::default() };
    assert!(bg.apply(&LayerConfig::default_of(LayerKind::Background)).unwrap().music().unwrap().invert, "background layers can be music");
}

#[test]
fn each_layer_keeps_its_own_music_settings() {
    let mut s = LayerStack::default();
    let a = s.add(LayerConfig::default_of(LayerKind::Feedback)).unwrap();
    let b = s.add(LayerConfig::default_of(LayerKind::Feedback)).unwrap();
    for (id, dir) in [(a, "/m/one"), (b, "/m/two")] {
        let p = LayerPatch { music_folder: Some(dir.into()), ..music_patch() };
        s.configure(id, &p).unwrap();
    }
    let folders: Vec<_> = s.layers().iter().map(|l| l.config.music().and_then(|m| m.folder.clone())).collect();
    assert_eq!(folders, [Some("/m/one".to_owned()), Some("/m/two".to_owned())]);
}

#[test]
fn layer_volume_slider_shows_only_when_the_group_has_several_layers() {
    let mut s = LayerStack::default();
    assert!(!s.shows_volume(LayerKind::Feedback), "no layer");
    let a = s.add(LayerConfig::default_of(LayerKind::Feedback)).unwrap();
    s.add(LayerConfig::default_of(LayerKind::Background)).unwrap();
    assert!(!s.shows_volume(LayerKind::Feedback), "one layer: the group slider is the control");
    let b = s.add(LayerConfig::default_of(LayerKind::Feedback)).unwrap();
    assert!(s.shows_volume(LayerKind::Feedback));
    assert!(!s.shows_volume(LayerKind::Background), "groups are independent");
    s.remove(b).unwrap();
    assert!(!s.shows_volume(LayerKind::Feedback));
    assert!(s.get(a).is_some());
}

#[test]
fn music_settings_map_onto_the_engine_slot_and_back() {
    let g = guarded();
    let caps = Caps::of(&g);
    let mut audio = AudioSettings::default();
    let (mut guard, mut dir) = (false, None);
    let mut s = LayerStack::seed(&g, &audio, guard, None);
    let id = s.primary(LayerKind::Feedback).unwrap().id;
    let p = LayerPatch {
        music_folder: Some("/m/x".into()),
        music_min_hz: Some(400.0),
        music_invert: Some(true),
        music_shuffle: Some(true),
        ..music_patch()
    };
    s.configure(id, &p).unwrap();
    push(&s, &mut audio, &mut guard, &mut dir, caps);
    assert_eq!((audio.reward, audio.music_min_hz, audio.music_invert), (RewardOutput::Music, 400.0, true));
    assert_eq!(dir.as_deref(), Some("/m/x"));
    audio.music_max_hz = 6000.0;
    pull(&mut s, &audio, guard, dir.as_deref(), &g);
    let m = s.get(id).unwrap().config.music().unwrap().clone();
    assert_eq!((m.max_hz, m.shuffle, m.folder.as_deref()), (6000.0, true, Some("/m/x")), "shuffle is layer-only and survives");
}

#[test]
fn group_volumes_are_not_overwritten_by_layer_volumes() {
    let g = guarded();
    let caps = Caps::of(&g);
    let mut audio = AudioSettings { feedback: 0.3, ..AudioSettings::default() };
    let (mut guard, mut dir) = (true, None);
    let mut s = LayerStack::seed(&g, &audio, guard, None);
    let id = s.primary(LayerKind::Feedback).unwrap().id;
    s.configure(id, &LayerPatch { volume: Some(0.5), ..Default::default() }).unwrap();
    push(&s, &mut audio, &mut guard, &mut dir, caps);
    assert_eq!(audio.feedback, 0.3);
    pull(&mut s, &audio, guard, None, &g);
    assert_eq!(s.get(id).unwrap().config.volume(), 0.5);
}
