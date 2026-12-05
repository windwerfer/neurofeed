//! Settings: validation, persistence and migration.

use super::*;

#[test]
fn subject_is_validated_before_anything_changes() {
    let mut s = UserSettings::default();
    let bad = SettingsPatch { appearance: Some(Appearance::Light), subject: Some("a/b".into()), ..Default::default() };
    assert!(apply(&mut s, &bad).is_err());
    assert_eq!((s.appearance, s.appearance_chosen), (Appearance::System, false));
    apply(&mut s, &SettingsPatch { subject: Some("  p-07 ".into()), ..Default::default() }).unwrap();
    assert_eq!(s.subject, "p-07");
    assert!(!s.appearance_chosen, "other settings do not count as an appearance choice");
}

#[test]
fn persisted_round_trips_and_tolerates_missing_fields() {
    let p: Persisted = serde_json::from_str(r#"{"user":{"subject":"x"}}"#).unwrap();
    assert_eq!((p.user.subject.as_str(), p.user.appearance), ("x", Appearance::System));
    let j = serde_json::to_string(&p).unwrap();
    assert_eq!(serde_json::from_str::<Persisted>(&j).unwrap(), p);
}

fn restored(doc: &str) -> crate::AppState {
    let mut st = crate::AppState::default();
    serde_json::from_str::<Persisted>(doc).unwrap().restore(&mut st);
    st
}

#[test]
fn show_all_details_needs_advanced_and_both_persist() {
    let mut st = crate::AppState::default();
    assert!(!st.settings.advanced_setup, "Advanced is off by default");
    apply(&mut st.settings, &SettingsPatch { show_all_details: Some(true), ..Default::default() }).unwrap();
    assert!(st.settings.show_all_details && !st.settings.all_details_shown(), "stored, not in effect");
    apply(&mut st.settings, &SettingsPatch { advanced_setup: Some(true), ..Default::default() }).unwrap();
    assert!(st.settings.all_details_shown());
    let back = restored(&serde_json::to_string(&Persisted::of(&st)).unwrap());
    assert!(back.settings.advanced_setup && back.settings.all_details_shown());
    assert!(!restored(r#"{"user":{"show_all_details":true}}"#).settings.advanced_setup, "older docs load as off");
}

#[test]
fn default_appearance_follows_the_os() {
    assert_eq!(UserSettings::default().appearance, Appearance::System);
    assert_eq!(crate::AppState::default().settings.appearance, Appearance::System);
}

#[test]
fn old_docs_with_the_dark_default_migrate_to_system() {
    // Saved by <= 0.64.2: `dark` was the default and always written.
    let st = restored(r#"{"user":{"appearance":"dark","subject":"p07"}}"#);
    assert_eq!((st.settings.appearance, st.settings.subject.as_str()), (Appearance::System, "p07"));
    assert_eq!(restored(r#"{"user":{"appearance":"light"}}"#).settings.appearance, Appearance::System);
}

#[test]
fn an_explicit_choice_overrides_and_persists() {
    for a in [Appearance::Dark, Appearance::Light, Appearance::System] {
        let mut st = crate::AppState::default();
        apply(&mut st.settings, &SettingsPatch { appearance: Some(a), ..Default::default() }).unwrap();
        assert!(st.settings.appearance_chosen);
        let doc = serde_json::to_string(&Persisted::of(&st)).unwrap();
        let back = restored(&doc);
        assert_eq!((back.settings.appearance, back.settings.appearance_chosen), (a, true), "{doc}");
    }
}
