//! The tiny local handoff the status-line shim reads for Busyholm's own runout answer.
//!
//! It carries numbers, times and a stale mark only: never a path, a session id, text or cost. When more than one
//! Claude account or root has a window, that window is left out rather than risking the wrong one.

use crate::UsageRunout;
use busyholm_contracts::{common::{Provider, Window}, snapshot::SnapshotLimit};
use serde::Deserialize;
use serde_json::{Map, Value};

pub const FILE_NAME: &str = "usage-runout.json";
const SETTING_FILE_NAME: &str = "statusline-setting.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatuslinePreference {
    v: u8,
    enabled: bool,
}

/// Whether the app switch allows this handoff to be written. Anything missing or malformed means off.
/// This is exactly the closed shape Settings accepts: an extra or repeated key is damage, not a true switch.
pub fn enabled(data_dir: &std::path::Path) -> bool {
    let Ok(p) = crate::private_io::read_json::<StatuslinePreference>(&data_dir.join(SETTING_FILE_NAME), 4096) else { return false };
    p.v == 1 && p.enabled
}

fn entry(limit: &SnapshotLimit, runout: Option<&UsageRunout>) -> Value {
    let mut one = Map::new();
    one.insert("used_pct".into(), Value::from(limit.used_pct));
    one.insert("resets_at".into(), Value::from(limit.resets_at));
    one.insert("observed_at".into(), Value::from(limit.observed_at));
    one.insert("stale".into(), Value::from(limit.stale));
    if let Some(r) = runout {
        one.insert("runout_at".into(), Value::from(r.runout_at));
    }
    Value::Object(one)
}

fn add_window(out: &mut Map<String, Value>, limits: &[SnapshotLimit], runouts: &[UsageRunout], window: Window, key: &str) {
    let matching: Vec<_> = limits.iter().filter(|l| l.provider == Provider::Claude && l.window == window).collect();
    if matching.len() != 1 {
        return;
    }
    let limit = matching[0];
    let runout = runouts.iter().find(|r| {
        r.provider == Provider::Claude
            && r.window == window
            && r.account_id.as_deref() == limit.account_id.as_deref()
            && r.root_id.as_str() == limit.root_id.as_str()
    });
    out.insert(key.into(), entry(limit, runout));
}

/// Shape of `usage-runout.json`. `written_at` and `observed_at` prove freshness; callers use
/// `comparison_value` to decide whether the meaning changed.
pub fn value(limits: &[SnapshotLimit], runouts: &[UsageRunout], written_at: u64) -> Value {
    let mut claude = Map::new();
    add_window(&mut claude, limits, runouts, Window::FiveHour, "five_hour");
    add_window(&mut claude, limits, runouts, Window::Weekly, "seven_day");
    let mut out = Map::new();
    out.insert("v".into(), Value::from(1));
    out.insert("written_at".into(), Value::from(written_at));
    out.insert("claude".into(), Value::Object(claude));
    Value::Object(out)
}

/// The part worth rewriting for. `observed_at` changes with every status-line draw and small runout moves inside one shown
/// five-minute bucket do not change the answer, so those are levelled here; the file itself still
/// carries them and is rewritten at most once a minute while nothing else changes.
pub fn comparison_value(limits: &[SnapshotLimit], runouts: &[UsageRunout]) -> Value {
    let mut v = value(limits, runouts, 0);
    if let Some(claude) = v.get_mut("claude").and_then(Value::as_object_mut) {
        for entry in claude.values_mut() {
            if let Some(one) = entry.as_object_mut() {
                one.remove("observed_at");
                if let Some(runout) = one.get("runout_at").and_then(Value::as_u64) {
                    let rounded = runout.checked_add(150_000).map_or(runout, |n| n / 300_000 * 300_000);
                    one.insert("runout_at".into(), Value::from(rounded));
                }
            }
        }
    }
    v
}
