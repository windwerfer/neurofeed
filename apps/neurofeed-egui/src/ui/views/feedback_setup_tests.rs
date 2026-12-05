#![allow(clippy::unwrap_used, clippy::panic)]
//! The session setup screen, driven with synthetic input: every click goes
//! through the real view and its commands through a real `Session`.

use super::*;
use crate::ui::views::{layer_dialog, volume_dialog};
use egui::{Event, Pos2, Rect, Vec2};
use serde_json::{json, Value};

/// (text, where it was painted).
type Texts = Vec<(String, Rect)>;

struct Drive {
    ctx: egui::Context,
    session: Session,
    size: Vec2,
    frames: u32,
    sent: Vec<Command>,
    _lang: std::sync::MutexGuard<'static, ()>,
}

impl Drive {
    fn new(width: f32) -> Self {
        let _lang = crate::i18n::lang_lock();
        let mut session = Session::new();
        session.call("protocol.set", json!({ "id": "openMonitor" })).unwrap();
        Self { ctx: egui::Context::default(), session, size: Vec2::new(width, 900.0), frames: 0, sent: Vec::new(), _lang }
    }

    fn call(&mut self, id: &str, params: Value) -> Value {
        self.session.call(id, params).unwrap_or_else(|e| panic!("{id}: {e}"))
    }

    /// Id of the first layer of `kind`.
    fn layer(&self, kind: LayerKind) -> u32 {
        self.session.state().layers.primary(kind).unwrap().id
    }

    /// Advanced mode on (Engine chip and dialog, "Show all details").
    fn advanced(&mut self) {
        self.call("settings.set", json!({ "advanced_setup": true }));
    }

    fn set(&mut self, kind: LayerKind, settings: Value) {
        let id = self.layer(kind);
        self.call("layers.set", json!({ "id": id, "settings": settings }));
    }

    fn frame(&mut self, events: Vec<Event>) -> Texts {
        self.frames += 1;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(f64::from(self.frames) / 20.0),
            events,
            ..Default::default()
        };
        let mut out = Vec::new();
        let session = &self.session;
        let mut o = self.ctx.run_ui(input, |u| {
            egui::CentralPanel::default().show(u, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| setup(ui, session, &mut out));
            });
        });
        o.textures_delta.clear();
        for c in out {
            self.session.execute(c.clone()).unwrap();
            self.sent.push(c);
        }
        o.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.galley.rect.translate(t.pos.to_vec2()))),
                _ => None,
            })
            .collect()
    }

    /// Settled texts (new areas need a sizing pass; animations need time).
    fn texts(&mut self) -> Texts {
        for _ in 0..8 {
            self.frame(vec![]);
        }
        self.frame(vec![])
    }

    /// Click the last painted (topmost) `text`.
    fn click(&mut self, text: &str) {
        let t = self.texts();
        let pos = t.iter().rev().find(|(x, _)| x == text).unwrap_or_else(|| panic!("no `{text}` in {t:?}")).1.center();
        self.click_at(pos);
    }

    fn click_at(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![button(true)]);
        self.frame(vec![button(false)]);
        self.frame(vec![Event::PointerGone]);
    }

    fn assert_on_screen(&self, t: &Texts) {
        let w = self.size.x;
        assert!(t.iter().all(|(_, r)| r.left() >= -0.5 && r.right() <= w + 0.5), "off-screen text at {w}: {t:?}");
    }
}

fn count(t: &Texts, s: &str) -> usize {
    t.iter().filter(|(x, _)| x == s).count()
}

fn has(t: &Texts, s: &str) -> bool {
    count(t, s) > 0
}

#[test]
fn grid_is_one_column_on_phones_and_more_on_wide_screens() {
    assert_eq!([columns(360.0), columns(559.0), columns(700.0), columns(1000.0), columns(1600.0)], [1, 1, 2, 3, 3]);
    assert!(tile_width(1000.0, 3) > 200.0 && tile_width(300.0, 1) >= 120.0);
}

#[test]
fn default_mode_shows_the_engine_read_only_and_no_show_all() {
    for w in [360.0, 1000.0] {
        let mut d = Drive::new(w);
        d.call("layers.add", json!({ "kind": "guardrail" }));
        let t = d.texts();
        assert!(!d.session.state().settings.advanced_setup && has(&t, "Advanced"), "the toggle is there and off");
        for line in ["Engine: Alpha up, all good channels", "Engine: Delta up, all good channels"] {
            assert_eq!(count(&t, line), 1, "{line} at {w}: {t:?}");
        }
        assert!(t.iter().all(|(x, _)| !x.starts_with("Engine: Alpha ·")), "no Engine chip: {t:?}");
        assert!(!has(&t, "Show all details"));
        let top = |n: &str| t.iter().find(|(x, _)| x == n).unwrap().1;
        assert!(top("Advanced").right() > w * 0.6 && top("Advanced").top() < top("Open Monitor").top(), "top right: {t:?}");
        assert!(has(&t, "Sound: Chime") && has(&t, "Sound settings: Soft, 1x"));
        d.assert_on_screen(&t);
    }
}

#[test]
fn the_advanced_toggle_sends_one_command_and_brings_the_engine_chip() {
    let mut d = Drive::new(360.0);
    d.click("Advanced");
    assert!(d.session.state().settings.advanced_setup);
    assert_eq!(d.sent.len(), 1, "{:?}", d.sent);
    let t = d.texts();
    assert!(has(&t, "Engine: Alpha · at once") && has(&t, "Show all details"), "{t:?}");
    assert!(!has(&t, "Engine: Alpha up, all good channels"), "the chip replaces the line");
    d.click("Advanced");
    assert!(!d.session.state().settings.advanced_setup);
}

#[test]
fn compact_cards_show_a_sentence_and_chips_and_fit_phones() {
    for w in [360.0, 559.0, 1000.0] {
        let mut d = Drive::new(w);
        d.advanced();
        d.set(LayerKind::Background, json!({ "sound": "rain" }));
        d.set(LayerKind::Feedback, json!({ "engine_hold_s": 8 }));
        d.call("layers.add", json!({ "kind": "guardrail" }));
        let t = d.texts();
        for text in ["Rain sounds", "Chime when alpha is high for 8 s", "Soft bowl when delta is too high"] {
            assert_eq!(count(&t, text), 1, "{text} at {w}: {t:?}");
        }
        for chip in ["Sound: Rain", "Sound settings: Standard", "Sound: Chime", "Sound settings: Soft, 1x", "Engine: Alpha · 8 s"] {
            assert_eq!(count(&t, chip), 1, "{chip} at {w}: {t:?}");
        }
        assert_eq!(t.iter().filter(|(x, _)| x.starts_with("Engine: ")).count(), 2, "no engine chip on the background card");
        assert!(!has(&t, "Hold time") && !has(&t, "Tone"), "details are behind the chips: {t:?}");
        assert!(has(&t, "🔊"), "the speaker button stays");
        d.assert_on_screen(&t);
    }
}

#[test]
fn chips_wrap_and_long_values_are_shortened() {
    let mut d = Drive::new(360.0);
    let folder = format!("/m/{}", "long folder name ".repeat(8));
    d.set(LayerKind::Feedback, json!({ "output": "music", "music_folder": folder, "music_invert": true, "music_shuffle": true }));
    let t = d.texts();
    d.assert_on_screen(&t);
    let row = |p: &str| t.iter().rev().find(|(x, _)| x.starts_with(p)).unwrap().1.top();
    assert!(row("Sound settings: low-pass") > row("Sound: long folder"), "wrapped onto another row: {t:?}");
    assert!(t.iter().any(|(x, _)| x.starts_with("Sound: long folder") && x.ends_with('…')));
}

#[test]
fn each_chip_opens_only_its_part() {
    for w in [360.0, 1000.0] {
        let parts = [("Sound: Chime", "Binaural swell"), ("Sound settings: Soft, 1x", "Tone"), ("Engine: Alpha · at once", "Hold time")];
        for (chip, shown) in parts {
            let mut d = Drive::new(w);
            d.advanced();
            d.click(chip);
            let t = d.texts();
            for (_, marker) in parts {
                assert_eq!(has(&t, marker), marker == shown, "{marker} after {chip} at {w}: {t:?}");
            }
            d.assert_on_screen(&t);
            d.click("Done");
            assert!(!has(&d.texts(), shown), "Done closes {chip} at {w}");
            assert!(d.sent.is_empty(), "opening and closing sends nothing: {:?}", d.sent);
        }
    }
}

#[test]
fn dialog_is_a_bottom_sheet_below_560_and_centered_above() {
    for (w, sheet) in [(360.0, true), (559.0, true), (560.0, false), (1000.0, false)] {
        let mut d = Drive::new(w);
        d.click("Sound settings: Soft, 1x");
        let t = d.texts();
        let gap = d.size.y - t.iter().rev().find(|(x, _)| x == "Done").unwrap().1.bottom();
        assert_eq!(gap < 60.0, sheet, "Done is {gap} px above the bottom at {w}");
    }
}

#[test]
fn sound_dialog_picks_the_sound_and_shows_the_folder_only_for_music() {
    let mut d = Drive::new(1000.0);
    d.click("Sound: Chime");
    assert!(!has(&d.texts(), "No music folder chosen."));
    d.click("Music");
    let t = d.texts();
    assert!(has(&t, "No music folder chosen.") && !has(&t, "Invert mapping"), "folder here, filter in Sound settings: {t:?}");
    d.click("Done");
    d.click("Sound settings: low-pass 200–8000 Hz");
    let t = d.texts();
    for n in ["Invert mapping", "Shuffle track order", "Cutoff range (low-pass)", "200 Hz", "8000 Hz"] {
        assert!(has(&t, n), "{n}: {t:?}");
    }
    assert!(!has(&t, "No music folder chosen.") && !has(&t, "Tone"));
    d.click("Invert mapping");
    let id = d.layer(LayerKind::Feedback);
    assert!(d.session.state().layers.get(id).unwrap().config.music().unwrap().invert);
    assert_eq!(d.sent.len(), 2, "one action, one command: {:?}", d.sent);
}

#[test]
fn engine_dialog_edits_the_layer_and_says_it_is_stored_only() {
    let mut d = Drive::new(360.0);
    d.advanced();
    d.call("device.connect", json!({ "id": "sim:muse_s" }));
    d.click("Engine: Alpha · at once");
    let t = d.texts();
    assert!(t.iter().any(|(x, _)| x.starts_with("Saved with this layer. Sessions still use")), "{t:?}");
    assert!(!has(&t, "Smoothing (0 = off)"), "Advanced starts closed");
    d.click("AF7");
    d.click("Below the threshold");
    d.click("Auto");
    d.click("Advanced");
    let t = d.texts();
    assert!(has(&t, "Smoothing (0 = off)") && has(&t, "Baseline"), "{t:?}");
    d.assert_on_screen(&t);
    let id = d.layer(LayerKind::Feedback);
    let e = d.session.state().layers.get(id).unwrap().config.engine().unwrap().clone();
    assert_eq!((e.channels, e.threshold_auto), (vec!["AF7".to_owned()], false));
    assert_eq!(e.trigger, nf_core::layers::Trigger::Below);
    assert_eq!(d.sent.len(), 3, "{:?}", d.sent);
}

#[test]
fn show_all_details_swaps_chips_for_the_same_parts_in_place() {
    for w in [360.0, 1000.0] {
        let mut d = Drive::new(w);
        d.size.y = 2400.0;
        d.click("Advanced");
        d.click("Show all details");
        assert!(d.session.state().settings.show_all_details, "the checkbox sends settings.set");
        let t = d.texts();
        for n in ["Binaural swell", "Tone", "Hold time", "Chime when alpha is high"] {
            assert_eq!(count(&t, n), 1, "{n} at {w}: {t:?}");
        }
        assert!(t.iter().all(|(x, _)| !x.starts_with("Sound: ") && !x.starts_with("Engine: ")), "no chips: {t:?}");
        d.assert_on_screen(&t);
    }
}

#[test]
fn show_all_details_has_no_effect_outside_advanced() {
    let mut d = Drive::new(1000.0);
    d.call("settings.set", json!({ "show_all_details": true }));
    let t = d.texts();
    assert!(has(&t, "Sound: Chime") && !has(&t, "Hold time") && !has(&t, "Show all details"), "{t:?}");
    d.click("Sound: Chime");
    assert!(has(&d.texts(), "Done"), "chip dialogs still open");
}

#[test]
fn dialog_closes_when_its_layer_goes_details_are_shown_or_advanced_is_off() {
    let mut d = Drive::new(1000.0);
    d.advanced();
    d.click("Engine: Alpha · at once");
    let id = d.layer(LayerKind::Feedback);
    d.call("layers.remove", json!({ "id": id }));
    assert!(!has(&d.texts(), "Done"));
    drop(d); // releases the language lock the next one takes
    let mut d = Drive::new(1000.0);
    d.advanced();
    layer_dialog::open(&d.ctx, d.layer(LayerKind::Feedback), crate::ui::views::layer_parts::Part::Sound);
    d.call("settings.set", json!({ "show_all_details": true }));
    assert!(!has(&d.texts(), "Done"));
    drop(d);
    let mut d = Drive::new(1000.0);
    d.advanced();
    d.click("Engine: Alpha · at once");
    d.call("settings.set", json!({ "advanced_setup": false }));
    assert!(!has(&d.texts(), "Hold time"), "no Engine dialog outside Advanced");
}

#[test]
fn own_volume_slider_only_when_the_group_has_several_layers_in_both_modes() {
    for all in [false, true] {
        let mut d = Drive::new(700.0);
        d.size.y = 3000.0;
        d.call("settings.set", json!({ "show_all_details": all, "advanced_setup": all }));
        assert_eq!(count(&d.texts(), "Volume"), 0, "all={all}");
        d.call("layers.add", json!({ "kind": "background" }));
        assert_eq!(count(&d.texts(), "Volume"), 2, "both background layers, all={all}");
    }
}

#[test]
fn volume_dialog_lists_one_slider_per_group_with_reset_and_done() {
    for w in [360.0, 1000.0] {
        let mut d = Drive::new(w);
        d.ctx.data_mut(|m| m.insert_temp(volume_dialog::open_id(), true));
        let t = d.texts();
        for n in ["Master", "Intro", "End bell", "Reset", "Done"] {
            assert_eq!(count(&t, n), 1, "{n} at {w}: {t:?}");
        }
        for n in ["Background", "Feedback", "Guardrail"] {
            assert!(has(&t, n), "{n} at {w}: {t:?}");
        }
        d.assert_on_screen(&t);
    }
}
