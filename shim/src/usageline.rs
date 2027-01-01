//! Optional usage text for the wrapped Claude Code status line.
//!
//! The numbers in the line itself come only from the JSON of the current invocation. The
//! collector's small runout handoff is used only when it is fresh and describes the same reading.
//! Every problem is silent: the person's own status line must never be delayed or broken.

use crate::runtime;
use serde::Deserialize;
use serde_json::{value::RawValue, Value};
use std::collections::HashMap;
use std::path::Path;

pub const SETTING_FILE: &str = "statusline-setting.json";
pub const RUNOUT_FILE: &str = "usage-runout.json";
const MAX_SMALL_FILE: u64 = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatuslinePreference {
    v: u8,
    enabled: bool,
}
const FRESH_MS: u64 = 5 * 60_000;
const FUTURE_TOLERANCE_MS: u64 = 30_000;

#[derive(Clone, Copy)]
struct Reading {
    used_pct: f64,
    resets_at: u64,
}

/// Source epoch seconds to milliseconds. A value already in milliseconds (>= 1e11) is passed through.
fn epoch_to_ms(v: f64) -> Option<u64> {
    if !v.is_finite() || v < 0.0 {
        return None;
    }
    let ms = if v >= 1e11 { v } else { v * 1000.0 };
    if ms > 9.0e15 {
        return None;
    }
    Some(ms.round() as u64)
}

fn reading(v: Option<&Value>) -> Option<Reading> {
    let v = v?;
    let used_pct = v.get("used_percentage")?.as_f64()?;
    if !(0.0..=100.0).contains(&used_pct) {
        return None;
    }
    let resets_at = epoch_to_ms(v.get("resets_at")?.as_f64()?)?;
    Some(Reading { used_pct, resets_at })
}

/// Read only `rate_limits` through RawValue. Content fields are never materialized as strings here.
fn current_readings(input: &[u8]) -> (Option<Reading>, Option<Reading>) {
    let doc: HashMap<String, &RawValue> = match serde_json::from_slice(input) {
        Ok(doc) => doc,
        Err(_) => return (None, None),
    };
    let Some(raw) = doc.get("rate_limits") else { return (None, None) };
    let limits: Value = match serde_json::from_str(raw.get()) {
        Ok(limits) => limits,
        Err(_) => return (None, None),
    };
    (reading(limits.get("five_hour")), reading(limits.get("seven_day")))
}

fn setting_enabled(runtime_path: &Path) -> bool {
    let Some(dir) = runtime_path.parent() else { return false };
    let Some(bytes) = runtime::read_trusted(&dir.join(SETTING_FILE), MAX_SMALL_FILE) else { return false };
    // Exactly the closed shape Settings accepts: an extra or repeated key is damage and means off.
    let Ok(p) = serde_json::from_slice::<StatuslinePreference>(&bytes) else { return false };
    p.v == 1 && p.enabled
}

fn fresh_enough(t: u64, now: u64) -> bool {
    t <= now.saturating_add(FUTURE_TOLERANCE_MS) && now.saturating_sub(t) <= FRESH_MS
}

/// A runout is used only when its handoff is fresh, not from the future (more than 30 s) after a clock change, and
/// still describes the percentage and reset time of this very invocation.
fn matching_runout(state: &Value, key: &str, current: Reading, now: u64) -> Option<u64> {
    if state.get("v").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let written_at = state.get("written_at")?.as_u64()?;
    if !fresh_enough(written_at, now) {
        return None;
    }
    let entry = state.get("claude")?.get(key)?;
    let used_pct = entry.get("used_pct")?.as_f64()?;
    if (used_pct - current.used_pct).abs() > 0.000_001 {
        return None;
    }
    let resets_at = entry.get("resets_at")?.as_u64()?;
    if resets_at.abs_diff(current.resets_at) > 1500 {
        return None;
    }
    let observed_at = entry.get("observed_at")?.as_u64()?;
    if entry.get("stale").and_then(Value::as_bool) != Some(false) || !fresh_enough(observed_at, now) {
        return None;
    }
    let runout_at = entry.get("runout_at")?.as_u64()?;
    let rounded = runout_at.checked_add(150_000)? / 300_000 * 300_000;
    (runout_at > now && rounded < current.resets_at).then_some(rounded)
}

fn runout_state(runtime_path: &Path) -> Option<Value> {
    let dir = runtime_path.parent()?;
    serde_json::from_slice(&runtime::read_trusted(&dir.join(RUNOUT_FILE), MAX_SMALL_FILE)?).ok()
}

#[derive(Clone, Copy)]
struct LocalParts {
    hour: i32,
    minute: i32,
    weekday: usize,
    yearday: i32,
    year: i32,
}

impl LocalParts {
    fn from_tm(tm: &libc::tm) -> Self {
        Self {
            hour: tm.tm_hour,
            minute: tm.tm_min,
            weekday: tm.tm_wday.rem_euclid(7) as usize,
            yearday: tm.tm_yday,
            year: tm.tm_year,
        }
    }
}

#[cfg(unix)]
fn local_parts(ms: u64) -> Option<LocalParts> {
    let secs = i64::try_from(ms / 1000).ok()? as libc::time_t;
    // SAFETY: all-zero is a valid libc::tm bit pattern; localtime_r either fills it or fails.
    let mut out: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call, and out lives until it returns.
    let ptr = unsafe { libc::localtime_r(&secs, &mut out) };
    (!ptr.is_null()).then(|| LocalParts::from_tm(&out))
}

#[cfg(windows)]
fn local_parts(ms: u64) -> Option<LocalParts> {
    let secs = i64::try_from(ms / 1000).ok()? as libc::time_t;
    // SAFETY: all-zero is a valid libc::tm bit pattern; localtime_s either fills it or returns an error.
    let mut out: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call, and out lives until it returns.
    let err = unsafe { libc::localtime_s(&mut out, &secs) };
    (err == 0).then(|| LocalParts::from_tm(&out))
}

fn locale_name_says_12h() -> bool {
    let locale = std::env::var("LC_ALL").ok().filter(|s| !s.is_empty())
        .or_else(|| std::env::var("LC_TIME").ok().filter(|s| !s.is_empty()))
        .or_else(|| std::env::var("LANG").ok().filter(|s| !s.is_empty()))
        .unwrap_or_default()
        .to_ascii_lowercase();
    locale.starts_with("en_us") || locale.starts_with("en-us")
}

#[cfg(unix)]
fn prefers_12h() -> bool {
    // Rust starts in the C locale; ask the C library for the process environment's LC_TIME rules.
    // If the named locale does not exist on this machine, use its name as the fallback.
    // SAFETY: the empty C string is static and setlocale/nl_langinfo are used only to read process locale data.
    let set = unsafe { libc::setlocale(libc::LC_TIME, c"".as_ptr()) };
    if !set.is_null() {
        // SAFETY: nl_langinfo returns null or a static NUL-terminated string owned by the C library.
        let fmt = unsafe { libc::nl_langinfo(libc::T_FMT) };
        if !fmt.is_null() {
            let fmt = unsafe { std::ffi::CStr::from_ptr(fmt) }.to_bytes();
            if fmt.windows(2).any(|w| w == b"%I" || w == b"%r" || w == b"%p") {
                return true;
            }
        }
    }
    // Some Unix locale databases keep en_US at 24-hour even though the locale's everyday clock is
    // 12-hour. The territory fallback is better than always following that fixed libc table.
    locale_name_says_12h()
}

#[cfg(not(unix))]
fn prefers_12h() -> bool {
    locale_name_says_12h()
}

fn clock_parts(parts: LocalParts, twelve_hour: bool) -> String {
    if twelve_hour {
        let ampm = if parts.hour < 12 { "AM" } else { "PM" };
        let h = match parts.hour % 12 {
            0 => 12,
            h => h,
        };
        format!("{}:{:02} {}", h, parts.minute, ampm)
    } else {
        format!("{:02}:{:02}", parts.hour, parts.minute)
    }
}

fn clock_time(ms: u64, twelve_hour: bool) -> Option<String> {
    local_parts(ms).map(|parts| clock_parts(parts, twelve_hour))
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// A runout on another local date needs its day. A nearby reset clock does not: the window itself
/// already tells the person it is near, so `5h ... to 1:10 AM` stays short even after midnight.
fn runout_time(ms: u64, now: u64, twelve_hour: bool) -> Option<String> {
    let parts = local_parts(ms)?;
    let time = clock_parts(parts, twelve_hour);
    let today = local_parts(now).is_some_and(|now| now.year == parts.year && now.yearday == parts.yearday);
    if today {
        Some(time)
    } else {
        Some(format!("{} {}", WEEKDAYS[parts.weekday], time))
    }
}

fn shown_pct(pct: f64) -> u32 {
    pct.round().clamp(0.0, 100.0) as u32
}

/// The short suffix, or None when the feature is off, Busyholm is not live, or the current input
/// has no complete current window. No allocation larger than the small status-line input occurs here.
pub fn suffix(input: &[u8], runtime_path: &Path, now: u64) -> Option<Vec<u8>> {
    if !setting_enabled(runtime_path) || runtime::load(runtime_path).is_none() {
        return None;
    }
    let (five_hour, seven_day) = current_readings(input);
    let five_hour = five_hour.filter(|r| r.resets_at > now);
    let seven_day = seven_day.filter(|r| r.resets_at > now);
    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    let state = runout_state(runtime_path);
    let twelve_hour = prefers_12h();
    let mut parts = Vec::new();
    if let Some(r) = five_hour {
        let runout = state.as_ref().and_then(|s| matching_runout(s, "five_hour", r, now));
        let text = match runout.and_then(|at| runout_time(at, now, twelve_hour)) {
            Some(at) => format!("5h {}% runs out about {at}", shown_pct(r.used_pct)),
            None => format!("5h {}% to {}", shown_pct(r.used_pct), clock_time(r.resets_at, twelve_hour)?),
        };
        parts.push(text);
    }
    if let Some(r) = seven_day {
        let runout = state.as_ref().and_then(|s| matching_runout(s, "seven_day", r, now));
        let text = match runout.and_then(|at| runout_time(at, now, twelve_hour)) {
            Some(at) => format!("week {}% runs out about {at}", shown_pct(r.used_pct)),
            None => format!("week {}%", shown_pct(r.used_pct)),
        };
        parts.push(text);
    }
    (!parts.is_empty()).then(|| parts.join(", ").into_bytes())
}

/// Milliseconds since the Unix epoch, or 0 before it.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}
