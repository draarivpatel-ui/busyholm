//! The Claude status-line usage switch. Settings v1 is a shipped closed contract, so this one
//! independent preference lives in a tiny private file instead of forcing a settings schema migration.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "statusline-setting.json";
pub const RUNOUT_FILE_NAME: &str = "usage-runout.json";

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preference {
    v: u8,
    enabled: bool,
}

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

/// Missing, unreadable or malformed all mean off.
pub fn enabled(data_dir: &Path) -> bool {
    let Ok(Some(bytes)) = busyholm_installer::fsio::read_regular(&path(data_dir)) else { return false };
    if bytes.len() > 1024 {
        return false;
    }
    serde_json::from_slice::<Preference>(&bytes).is_ok_and(|p| p.v == 1 && p.enabled)
}

/// Write the whole preference atomically, owner only, or not at all.
pub fn set_enabled(data_dir: &Path, enabled: bool) -> Result<(), String> {
    let pref = Preference { v: 1, enabled };
    let bytes = serde_json::to_vec(&pref).map_err(|e| e.to_string())?;
    let path = path(data_dir);
    busyholm_installer::fsio::ensure_dir(data_dir).map_err(|e| e.to_string())?;
    busyholm_installer::fsio::write_atomic(&path, &bytes, 0o600).map_err(|e| e.to_string())?;
    if !enabled {
        // The switch is off already; a leftover file is not read any more and must not turn it on again on screen.
        let _ = busyholm_installer::fsio::remove_file(&data_dir.join(RUNOUT_FILE_NAME));
    }
    Ok(())
}
