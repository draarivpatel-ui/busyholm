//! Settings v2 store (SPEC 6.8, 6.9): `settings.json` in the app data folder. The core is the only
//! writer; every write is atomic (temp file, then rename) and validated against the contract.
//! Defaults follow the Settings v2 schema descriptions and SPEC Revision 1 (ambient is manual,
//! so `ambient.idle_minutes` is null; autostart is off).
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use busyholm_contracts::settings::*;
use busyholm_contracts::{Settings, Validate};

/// Written once after the first load that can migrate the audible bell. Settings v2 is closed, so
/// this one-time migration state cannot be a settings field.
const SOUND_BELL_MIGRATION: &str = ".sound-bell-migrated-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadNote {
    Created,
    Loaded,
    ReplacedCorrupt,
}

pub fn defaults() -> Settings {
    Settings {
        schema_version: Default::default(),
        strip: StripSettings {
            enabled: true,
            display: StripDisplay::Auto {},
            height: 112,
            layer_mode: LayerMode::OnTop,
            hover_fade: true,
            show_over_fullscreen: false,
            only_when_needed: false,
        },
        sky: SkySettings { mode: SkyMode::UsageAndClock, hemisphere: Hemisphere::North },
        sound: SoundSettings { bell: true, volume: 0.7, quiet_hours: None },
        notifications: NotificationSettings { needs_you: true, renotify: true, long_turn: true, errors: true },
        ambient: AmbientSettings { idle_minutes: None, shortcut: None },
        agents: AgentsSettings { species: BTreeMap::new() },
        privacy: PrivacySettings { project_names: false, history_backfill: false },
        other: OtherSettings { launch_at_login: false, reduced_motion: ReducedMotion::FollowOs },
        updates: UpdateSettings { check: false },
    }
}

pub struct SettingsStore {
    path: PathBuf,
    current: Settings,
}

/// Writes `bytes` to `path` atomically: a temp file in the same folder, fsync, then rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("no parent folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("create folder: {e}"))?;
    let tmp = dir.join(format!(".{}.tmp-{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("file"), std::process::id()));
    let r = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r.map_err(|e| format!("write {}: {e}", path.display()))
}

fn encode(s: &Settings) -> Result<Vec<u8>, String> {
    let mut v = serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?;
    v.push(b'\n');
    Ok(v)
}

/// Parse current settings, or migrate a complete Settings v1 file. v1 had no
/// `strip.only_when_needed`; the migrated value starts at the documented default false.
fn parse_settings(text: &str) -> Option<(Settings, bool)> {
    if let Ok(s) = busyholm_contracts::from_json::<Settings>(text) {
        return Some((s, false));
    }
    let mut value: serde_json::Value = serde_json::from_str(text).ok()?;
    if value.get("schema_version").and_then(|v| v.as_u64()) != Some(1) {
        return None;
    }
    {
        let strip = value.get_mut("strip")?.as_object_mut()?;
        if strip.contains_key("only_when_needed") {
            return None;
        }
        strip.insert("only_when_needed".to_owned(), serde_json::Value::Bool(false));
    }
    value["schema_version"] = serde_json::Value::from(2u64);
    busyholm_contracts::from_value(value).ok().map(|s| (s, true))
}

impl SettingsStore {
    pub fn load(dir: &Path) -> Result<(SettingsStore, LoadNote), String> {
        let path = dir.join("settings.json");
        let existed = path.is_file();
        let migrate = |s: &mut Settings| {
            // Until this feature existed every installed copy was silent, whatever the disabled
            // form showed. The first load of an existing file therefore turns the bell off once.
            // A fresh install keeps the documented default, and the marker keeps a later explicit
            // choice exactly as the user left it. A migration write is best effort: it must never
            // stop a settings file that was readable before the update.
            let marker = dir.join(SOUND_BELL_MIGRATION);
            let mut migration_written = true;
            if existed && !marker.exists() {
                let was_on = s.sound.bell;
                s.sound.bell = false;
                if was_on {
                    migration_written = encode(s).is_ok_and(|bytes| write_atomic(&path, &bytes).is_ok());
                }
            }
            // Do not mark a migration whose settings write failed: the next start must try again
            // rather than read the old bell=true file as if it were a deliberate choice.
            if !marker.exists() && migration_written {
                let _ = write_atomic(&marker, b"sound bell migration 1\n");
            }
        };
        match std::fs::read(&path) {
            Ok(bytes) => match std::str::from_utf8(&bytes).ok().and_then(|text| parse_settings(text)) {
                Some((mut s, migrated)) => {
                    migrate(&mut s);
                    if migrated {
                        if let Ok(bytes) = encode(&s) {
                            let _ = write_atomic(&path, &bytes);
                        }
                    }
                    Ok((SettingsStore { path, current: s }, LoadNote::Loaded))
                }
                None => {
                    // Keep the bad file for inspection; never delete user data.
                    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                    let aside = dir.join(format!("settings.json.corrupt-{ts}"));
                    std::fs::rename(&path, &aside).map_err(|e| format!("move corrupt settings aside: {e}"))?;
                    let mut s = defaults();
                    if existed {
                        s.sound.bell = false;
                    }
                    write_atomic(&path, &encode(&s)?)?;
                    let marker = dir.join(SOUND_BELL_MIGRATION);
                    if !marker.exists() {
                        let _ = write_atomic(&marker, b"sound bell migration 1\n");
                    }
                    Ok((SettingsStore { path, current: s }, LoadNote::ReplacedCorrupt))
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let s = defaults();
                write_atomic(&path, &encode(&s)?)?;
                let _ = write_atomic(&dir.join(SOUND_BELL_MIGRATION), b"sound bell migration 1\n");
                Ok((SettingsStore { path, current: s }, LoadNote::Created))
            }
            Err(e) => Err(format!("read {}: {e}", path.display())),
        }
    }

    pub fn get(&self) -> &Settings {
        &self.current
    }

    /// Apply only fields the page changed since it read `base`. A field such as
    /// strip.display is one choice, even when its value is itself an object.
    pub fn set_from_page(&mut self, base: &Settings, edited: Settings) -> Result<(), String> {
        if base == self.get() {
            return self.set(edited);
        }
        let base = serde_json::to_value(base).map_err(|e| e.to_string())?;
        let mut merged = serde_json::to_value(self.get()).map_err(|e| e.to_string())?;
        let page = serde_json::to_value(edited).map_err(|e| e.to_string())?;
        for (group, fields) in page.as_object().ok_or("invalid settings")? {
            // Settings v2 has one scalar (schema_version) and groups of fields.
            if let Some(fields) = fields.as_object() {
                for (key, value) in fields {
                    if *value != base[group][key] {
                        merged[group][key] = value.clone();
                    }
                }
            }
        }
        self.set(busyholm_contracts::from_value(merged).map_err(|e| e.to_string())?)
    }

    pub fn set(&mut self, s: Settings) -> Result<(), String> {
        s.validate().map_err(|e| e.to_string())?;
        write_atomic(&self.path, &encode(&s)?)?;
        self.current = s;
        if self.current.sound.bell {
            if let Some(dir) = self.path.parent() {
                let marker = dir.join(SOUND_BELL_MIGRATION);
                if !marker.exists() {
                    let _ = write_atomic(&marker, b"sound bell migration 1\n");
                }
            }
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn reset_in_memory(&mut self) -> Settings {
        self.current = defaults();
        self.current.clone()
    }
}
