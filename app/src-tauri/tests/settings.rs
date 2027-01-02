//! Settings v2 store: defaults on first run (SPEC 6.9 and Revision 1), atomic round trip, invalid
//! values refused, a corrupt file replaced but kept for inspection.
mod common;

use busyholm_app::settings::*;
use busyholm_contracts::settings::{LayerMode, StripDisplay};
use busyholm_contracts::Validate;

#[test]
fn first_run_writes_the_defaults() {
    let dir = common::temp_dir("settings-first");
    let (store, note) = SettingsStore::load(&dir).unwrap();
    assert_eq!(note, LoadNote::Created);
    assert!(dir.join("settings.json").exists());
    let s = store.get();
    assert!(s.validate().is_ok());
    assert_eq!(*s, defaults());
    assert!(s.strip.enabled);
    assert_eq!(s.strip.height, 112);
    assert_eq!(s.strip.layer_mode, LayerMode::OnTop);
    assert_eq!(s.strip.display, StripDisplay::Auto {});
    assert!(s.strip.hover_fade);
    assert!(!s.strip.show_over_fullscreen);
    assert!(!s.strip.only_when_needed, "the strip stays visible by default");
    assert_eq!(s.ambient.idle_minutes, None, "ambient is manual by default (Revision 1)");
    assert!(!s.other.launch_at_login, "autostart is off by default");
    let (again, note) = SettingsStore::load(&dir).unwrap();
    assert_eq!(note, LoadNote::Loaded);
    assert_eq!(again.get(), store.get());
}

#[test]
fn existing_settings_are_migrated_to_silent_once() {
    let dir = common::temp_dir("settings-sound-migration");
    let before = defaults();
    std::fs::write(dir.join("settings.json"), serde_json::to_vec_pretty(&before).unwrap()).unwrap();

    let (mut store, note) = SettingsStore::load(&dir).unwrap();
    assert_eq!(note, LoadNote::Loaded);
    assert!(!store.get().sound.bell, "an update from the silent build starts with the bell off");

    let mut on = store.get().clone();
    on.sound.bell = true;
    store.set(on.clone()).unwrap();
    let (again, _) = SettingsStore::load(&dir).unwrap();
    assert!(again.get().sound.bell, "a bell turned on after the migration stays on");
}


#[test]
fn turning_the_bell_on_recreates_the_migration_marker() {
    let dir = common::temp_dir("settings-sound-marker-choice");
    let before = defaults();
    std::fs::write(dir.join("settings.json"), serde_json::to_vec_pretty(&before).unwrap()).unwrap();
    let (mut store, _) = SettingsStore::load(&dir).unwrap();
    assert!(!store.get().sound.bell);
    let marker = dir.join(".sound-bell-migrated-v1");
    assert!(marker.exists());
    std::fs::remove_file(&marker).unwrap();

    let mut on = store.get().clone();
    on.sound.bell = true;
    store.set(on).unwrap();
    assert!(marker.exists(), "switching the bell on also preserves that explicit choice");
    let (again, _) = SettingsStore::load(&dir).unwrap();
    assert!(again.get().sound.bell, "the explicit on survives the next start even after the first marker was lost");
}

#[test]
fn settings_v1_files_are_migrated_and_rewritten() {
    let dir = common::temp_dir("settings-v1-migration");
    let mut v = serde_json::to_value(defaults()).unwrap();
    v["schema_version"] = serde_json::json!(1);
    v["strip"]["height"] = serde_json::json!(120);
    v["strip"].as_object_mut().unwrap().remove("only_when_needed");
    std::fs::write(dir.join("settings.json"), serde_json::to_vec_pretty(&v).unwrap()).unwrap();

    let (store, note) = SettingsStore::load(&dir).unwrap();
    assert_eq!(note, LoadNote::Loaded);
    assert_eq!(store.get().strip.height, 120, "the old values survive migration");
    assert!(!store.get().strip.only_when_needed, "the new choice starts at its documented default");
    let rewritten: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(rewritten["schema_version"], serde_json::json!(2));
    assert_eq!(rewritten["strip"]["only_when_needed"], serde_json::json!(false));
    assert_eq!(SettingsStore::load(&dir).unwrap().1, LoadNote::Loaded);
}

#[test]
fn set_round_trips_atomically() {
    let dir = common::temp_dir("settings-rt");
    let (mut store, _) = SettingsStore::load(&dir).unwrap();
    let mut s = store.get().clone();
    s.strip.layer_mode = LayerMode::BehindWindows;
    s.strip.height = 96;
    s.other.launch_at_login = true;
    store.set(s.clone()).unwrap();
    assert_eq!(store.get(), &s);
    let (reloaded, _) = SettingsStore::load(&dir).unwrap();
    assert_eq!(reloaded.get(), &s);
    let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n != "settings.json" && n != ".sound-bell-migrated-v1").collect();
    assert!(leftovers.is_empty(), "no temp files left: {leftovers:?}");
}

#[test]
fn invalid_settings_are_refused_and_the_file_is_untouched() {
    let dir = common::temp_dir("settings-bad");
    let (mut store, _) = SettingsStore::load(&dir).unwrap();
    let before = std::fs::read(dir.join("settings.json")).unwrap();
    let mut s = store.get().clone();
    s.strip.height = 250;
    assert!(store.set(s).is_err());
    assert_eq!(std::fs::read(dir.join("settings.json")).unwrap(), before);
    assert_eq!(store.get().strip.height, 112);
}

#[test]
fn a_corrupt_file_is_replaced_by_defaults_and_kept_aside() {
    let dir = common::temp_dir("settings-corrupt");
    std::fs::write(dir.join("settings.json"), b"{ not json").unwrap();
    let (store, note) = SettingsStore::load(&dir).unwrap();
    assert_eq!(note, LoadNote::ReplacedCorrupt);
    let mut silent_defaults = defaults();
    silent_defaults.sound.bell = false;
    assert_eq!(*store.get(), silent_defaults, "a corrupt existing file is still an update from the silent build");
    let kept = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().starts_with("settings.json.corrupt"));
    assert!(kept, "the corrupt file is kept for inspection");
}

#[test]
fn damaged_utf8_in_settings_is_kept_aside_and_does_not_block_startup() {
    let dir = common::temp_dir("settings-utf8");
    let broken = b"{\"strip\":\xff";
    std::fs::write(dir.join("settings.json"), broken).unwrap();
    let (store, note) = SettingsStore::load(&dir).unwrap();
    assert_eq!(note, LoadNote::ReplacedCorrupt);
    let mut silent_defaults = defaults();
    silent_defaults.sound.bell = false;
    assert_eq!(*store.get(), silent_defaults, "the same silent migration applies to damaged UTF-8");
    let aside = std::fs::read_dir(&dir).unwrap().flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("settings.json.corrupt-")).unwrap();
    assert_eq!(std::fs::read(aside.path()).unwrap(), broken);
    assert_eq!(SettingsStore::load(&dir).unwrap().1, LoadNote::Loaded);
}

#[test]
fn a_page_height_change_preserves_a_tray_toggle_across_restart() {
    let dir = common::temp_dir("settings-tray");
    let (mut store, _) = SettingsStore::load(&dir).unwrap();
    let base = store.get().clone();
    let mut page = base.clone();
    page.strip.height = 96;
    let mut tray = store.get().clone();
    tray.strip.enabled = false;
    store.set(tray).unwrap();
    store.set_from_page(&base, page).unwrap();
    let (again, _) = SettingsStore::load(&dir).unwrap();
    assert_eq!(again.get().strip.height, 96);
    assert!(!again.get().strip.enabled);
}
